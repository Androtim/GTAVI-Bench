// SPDX-License-Identifier: GPL-3.0-or-later
//! The Tauri commands the page calls (`window.__TAURI__.core.invoke(name, args)`).
//!
//! Each command is a thin adapter over [`Service`]; argument names are camelCase on the JS side
//! (Tauri converts `preset_id` to `presetId`). Errors arrive in JS as `{code, message}`.
//! Events: `run-progress` ([`RunProgress`]) and `run-finished` ([`RunResult`]).

use crate::dto::*;
use crate::platform;
use crate::service::{RunSink, Service};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

pub const EVENT_PROGRESS: &str = "run-progress";
pub const EVENT_FINISHED: &str = "run-finished";
/// The play-cache copy's progress ([`PlaySeedProgress`]), at most every [`PROGRESS_EVERY`].
pub const EVENT_PLAY_SEED: &str = "play-seed-progress";

/// Managed state: the service behind every command.
pub struct AppState {
    pub svc: Arc<dyn Service>,
}

impl AppState {
    pub fn new(svc: Arc<dyn Service>) -> Self {
        Self { svc }
    }
}

/// Forwards a run's events to every window, from its own thread: the runner only hands an event
/// over (a channel send, never blocked by the window), and progress reaches the page at most
/// every [`PROGRESS_EVERY`] (a new phase at once). Each emit is a script the window's main thread
/// runs, so the runner's 4-10 updates a second no longer queue work there (owner, 2026-12-04: "i
/// cant interact with the window and it doesnt even update").
pub struct EventSink {
    tx: std::sync::Mutex<std::sync::mpsc::Sender<SinkMsg>>,
}

/// Progress events closer together than this are merged (the newest wins).
pub const PROGRESS_EVERY: Duration = Duration::from_millis(250);

enum SinkMsg {
    Progress(Box<RunProgress>),
    Finished(Box<RunResult>),
}

impl EventSink {
    pub fn new<R: Runtime>(app: AppHandle<R>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<SinkMsg>();
        let spawned = std::thread::Builder::new().name("run-events".into()).spawn(move || {
            let mut c = Coalescer::default();
            loop {
                let msg = match c.wait_for() {
                    Some(d) => match rx.recv_timeout(d) {
                        Ok(m) => Some(m),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    },
                    None => match rx.recv() {
                        Ok(m) => Some(m),
                        Err(_) => break,
                    },
                };
                match msg {
                    Some(SinkMsg::Progress(p)) => {
                        if let Some(p) = c.offer(*p, Instant::now()) {
                            let _ = app.emit(EVENT_PROGRESS, &p);
                        }
                    }
                    Some(SinkMsg::Finished(r)) => {
                        // the end replaces any progress still held back
                        c.pending = None;
                        let _ = app.emit(EVENT_FINISHED, &*r);
                    }
                    None => {}
                }
                if let Some(p) = c.due(Instant::now()) {
                    let _ = app.emit(EVENT_PROGRESS, &p);
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("the run-events thread could not start: {e}");
        }
        Self { tx: std::sync::Mutex::new(tx) }
    }

    fn send(&self, m: SinkMsg) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(m);
        }
    }
}

impl RunSink for EventSink {
    fn progress(&self, p: &RunProgress) {
        self.send(SinkMsg::Progress(Box::new(p.clone())));
    }
    fn finished(&self, r: &RunResult) {
        self.send(SinkMsg::Finished(Box::new(r.clone())));
    }
}

/// Merges progress events: the first of a new phase (or run) goes out at once, later ones at most
/// every [`PROGRESS_EVERY`], the newest held back until then.
#[derive(Default)]
pub(crate) struct Coalescer {
    last_sent: Option<(Instant, RunPhase, String)>,
    pending: Option<RunProgress>,
}

impl Coalescer {
    /// An event arrives: Some = send it now; None = held back (see [`Self::due`]).
    pub(crate) fn offer(&mut self, p: RunProgress, now: Instant) -> Option<RunProgress> {
        let fresh = match &self.last_sent {
            None => true,
            Some((t, phase, run)) => *phase != p.phase || *run != p.run_id || now.duration_since(*t) >= PROGRESS_EVERY,
        };
        if fresh {
            self.pending = None;
            self.last_sent = Some((now, p.phase, p.run_id.clone()));
            Some(p)
        } else {
            self.pending = Some(p);
            None
        }
    }

    /// The held-back event once its time has come.
    pub(crate) fn due(&mut self, now: Instant) -> Option<RunProgress> {
        let t = self.last_sent.as_ref()?.0;
        if self.pending.is_some() && now.duration_since(t) >= PROGRESS_EVERY {
            let p = self.pending.take()?;
            self.last_sent = Some((now, p.phase, p.run_id.clone()));
            return Some(p);
        }
        None
    }

    /// How long to wait for the next event: until a held-back one is due, or for ever.
    fn wait_for(&self) -> Option<Duration> {
        let (t, ..) = self.last_sent.as_ref()?;
        self.pending.as_ref()?;
        Some(PROGRESS_EVERY.saturating_sub(t.elapsed()))
    }
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    let mut i = state.svc.app_info();
    i.elevated = bench_win::etw::elevated();
    i.elevated_start = crate::elevate::start_choices();
    i
}

/// Run service work on a blocking worker thread, never on the main (window) thread: Tauri runs
/// sync commands on the main thread, so a command that reads an exe, a folder or a config would
/// freeze the window while it works (owner, 2026-12-04).
async fn off_main<T, F>(svc: Arc<dyn Service>, f: F) -> ServiceResult<T>
where
    T: Send + 'static,
    F: FnOnce(&dyn Service) -> ServiceResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || f(svc.as_ref()))
        .await
        .map_err(|e| ServiceError::new("internal", format!("the background task failed: {e}")))?
}

/// The same for work that returns a plain message as its error.
async fn off_main_str<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("the background task failed: {e}"))?
}

fn clean_path(path: &str) -> PathBuf {
    PathBuf::from(path.trim().trim_matches('"'))
}

#[tauri::command]
pub async fn detect_layer(state: State<'_, AppState>, path: String) -> ServiceResult<LayerDetection> {
    off_main(state.svc.clone(), move |s| s.detect_layer(&clean_path(&path))).await
}

#[tauri::command]
pub async fn validate_game_folder(state: State<'_, AppState>, path: String) -> ServiceResult<GameFolderCheck> {
    off_main(state.svc.clone(), move |s| s.validate_game_folder(&clean_path(&path))).await
}

#[tauri::command]
pub async fn list_presets(state: State<'_, AppState>) -> ServiceResult<Vec<PresetInfo>> {
    off_main(state.svc.clone(), |s| s.list_presets()).await
}

#[tauri::command]
pub async fn create_custom_preset(state: State<'_, AppState>, name: String, from: String) -> ServiceResult<PresetInfo> {
    off_main(state.svc.clone(), move |s| s.create_custom_preset(&name, &from)).await
}

#[tauri::command]
pub async fn edit_custom_preset(state: State<'_, AppState>, name: String, changes: Overrides) -> ServiceResult<PresetInfo> {
    off_main(state.svc.clone(), move |s| s.edit_custom_preset(&name, &changes)).await
}

#[tauri::command]
pub async fn rename_custom_preset(state: State<'_, AppState>, name: String, new_name: String) -> ServiceResult<PresetInfo> {
    off_main(state.svc.clone(), move |s| s.rename_custom_preset(&name, &new_name)).await
}

#[tauri::command]
pub async fn delete_custom_preset(state: State<'_, AppState>, name: String) -> ServiceResult<()> {
    off_main(state.svc.clone(), move |s| s.delete_custom_preset(&name)).await
}

#[tauri::command]
pub async fn list_settings(state: State<'_, AppState>) -> ServiceResult<Vec<SettingSpec>> {
    off_main(state.svc.clone(), |s| s.list_settings()).await
}

#[tauri::command]
pub async fn effective_settings(state: State<'_, AppState>, preset_id: String, overrides: Overrides, layer: Option<String>)
    -> ServiceResult<EffectiveSettings> {
    off_main(state.svc.clone(), move |s| {
        let layer = layer.filter(|l| !l.trim().is_empty()).map(PathBuf::from);
        s.effective_settings(&preset_id, &overrides, layer.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn check_shader_cache(state: State<'_, AppState>, layer: String, game: String, preset_id: String, overrides: Overrides,
                                short_run: Option<bool>) -> ServiceResult<ShaderCacheCheck> {
    off_main(state.svc.clone(), move |s| s.check_shader_cache_for(Path::new(&layer), Path::new(&game), &preset_id, &overrides, short_run.unwrap_or(false))).await
}

/// The warnings a run would start with, before Run is pressed (Service::plan_warnings).
#[tauri::command]
pub async fn plan_warnings(state: State<'_, AppState>, layer: String, game: String, preset_id: String, overrides: Overrides,
                           short_run: Option<bool>) -> ServiceResult<Vec<PlanWarning>> {
    off_main(state.svc.clone(), move |s| s.plan_warnings_for(Path::new(&layer), Path::new(&game), &preset_id, &overrides, short_run.unwrap_or(false))).await
}

/// Shader cache folders not used for `[retention] cache_days` (docs/DESIGN.md, "Disk use"), for
/// the settings' "Old shader caches" list. Never removes anything.
#[tauri::command]
pub async fn old_caches(state: State<'_, AppState>, layer: Option<String>) -> ServiceResult<Vec<bench_core::retention::CacheFolder>> {
    off_main(state.svc.clone(), move |s| s.old_caches(layer.as_deref().map(clean_path).as_deref())).await
}

/// Remove one cache folder the list offered (its name inside the cache root); refused while a run goes.
#[tauri::command]
pub async fn remove_cache(state: State<'_, AppState>, name: String) -> ServiceResult<u64> {
    off_main(state.svc.clone(), move |s| s.remove_cache(&name)).await
}

/// What the slow checks (layer detection, the preset's settings, the shader cache) are reading
/// right now, for the page's "still checking … (reading …)" line: `{what, seconds}` or null.
/// Quick (a lock and a copy), so it runs on the calling thread.
#[tauri::command]
pub fn check_activity() -> Option<serde_json::Value> {
    crate::activity::current().map(|(what, s)| serde_json::json!({"what": what, "seconds": s}))
}

/// Copy the owner's play cache into the Bench cache (docs/DESIGN.md, "Seed from the play cache"),
/// with `play-seed-progress` events while it copies; returns what was done and the cache check after.
#[tauri::command]
pub async fn seed_play_cache<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>, layer: String, game: String, preset_id: String,
                                         overrides: Overrides) -> ServiceResult<PlaySeedResult> {
    off_main(state.svc.clone(), move |s| {
        let mut last: Option<Instant> = None;
        let mut progress = |done: u64, total: u64| {
            let now = Instant::now();
            if done >= total || !matches!(last, Some(t) if now.duration_since(t) < PROGRESS_EVERY) {
                last = Some(now);
                let _ = app.emit(EVENT_PLAY_SEED, PlaySeedProgress { done_bytes: done, total_bytes: total });
            }
        };
        s.seed_play_cache(&clean_path(&layer), &clean_path(&game), &preset_id, &overrides, &mut progress)
    })
    .await
}

/// Stop the play-cache copy `seed_play_cache` is making (the launcher's Stop during the copy).
/// Quick (sets a flag), so it runs on the calling thread: it never waits behind the copy.
#[tauri::command]
pub fn cancel_seed(state: State<'_, AppState>) -> ServiceResult<()> {
    state.svc.cancel_seed()
}

#[tauri::command]
pub async fn shots(state: State<'_, AppState>) -> ServiceResult<Vec<ShotInfo>> {
    off_main(state.svc.clone(), |s| s.shots()).await
}

#[tauri::command]
pub async fn shot_sets(state: State<'_, AppState>) -> ServiceResult<Vec<ShotSetInfo>> {
    off_main(state.svc.clone(), |s| s.shot_sets()).await
}

#[tauri::command]
pub async fn start_run<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>, req: RunRequest) -> ServiceResult<RunHandle> {
    off_main(state.svc.clone(), move |s| s.start_run(req, Arc::new(EventSink::new(app)))).await
}

#[tauri::command]
pub async fn cancel_run(state: State<'_, AppState>, run_id: String) -> ServiceResult<()> {
    off_main(state.svc.clone(), move |s| s.cancel_run(&run_id)).await
}

#[tauri::command]
pub async fn open_folder(state: State<'_, AppState>, path: String) -> ServiceResult<()> {
    off_main(state.svc.clone(), move |s| s.open_folder(Path::new(&path))).await
}

#[tauri::command]
pub async fn check_updates(state: State<'_, AppState>, channel: UpdateChannel, repo: String) -> ServiceResult<UpdateInfo> {
    off_main(state.svc.clone(), move |s| s.check_updates(channel, &repo)).await
}

#[tauri::command]
pub async fn install_update(state: State<'_, AppState>, channel: UpdateChannel, repo: String) -> ServiceResult<UpdateInstall> {
    let svc = state.svc.clone();
    tauri::async_runtime::spawn_blocking(move || svc.install_update(channel, &repo))
        .await
        .map_err(|e| ServiceError::new("update-failed", e.to_string()))?
}

/// After an installed update: start the (new) exe and close this one.
#[tauri::command]
pub fn restart_app<R: Runtime>(app: AppHandle<R>) -> ServiceResult<()> {
    let exe = std::env::current_exe().map_err(|e| ServiceError::new("io", e.to_string()))?;
    bench_win::updater::restart(&exe).map_err(|e| ServiceError::new("io", e.to_string()))?;
    app.exit(0);
    Ok(())
}

/// What "Run with elevated privileges" did: `started` (this instance is closing) or why not.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevateResult {
    pub started: bool,
    pub cancelled: bool,
    pub message: String,
}

/// "Run with elevated privileges": start this exe again elevated (Windows shows its UAC prompt;
/// the person answers it) with this instance's files and environment, and close this one once the
/// elevated one runs. The page saves the config (layer, preset, settings) before calling this.
/// Declined: nothing changes, and the launcher says frame times will be 5 s averages.
#[tauri::command]
pub async fn relaunch_elevated<R: Runtime>(app: AppHandle<R>, layer: Option<String>, preset: Option<String>, game: Option<String>) -> ServiceResult<ElevateResult> {
    let exe = std::env::current_exe().map_err(|e| ServiceError::new("io", e.to_string()))?;
    // the launcher's layer, preset and game travel on the command line, not only in the config
    let keep = |v: Option<String>| v.filter(|s| !s.is_empty());
    let params = crate::elevate::Handoff { layer: keep(layer), preset: keep(preset), game: keep(game), ..crate::elevate::Handoff::current() }.command_line();
    let outcome = tauri::async_runtime::spawn_blocking(move || crate::elevate::relaunch(&exe, &params))
        .await
        .map_err(|e| ServiceError::new("io", e.to_string()))?;
    Ok(match outcome {
        crate::elevate::Outcome::Started => {
            app.exit(0);
            ElevateResult { started: true, cancelled: false, message: "GTAVI-Bench is starting elevated".into() }
        }
        crate::elevate::Outcome::Cancelled => ElevateResult { started: false, cancelled: true, message: crate::elevate::CANCELLED.into() },
        crate::elevate::Outcome::Failed(why) => ElevateResult { started: false, cancelled: false, message: format!("{why}: frame times will be 5 s averages") },
    })
}

#[tauri::command]
pub async fn load_config(state: State<'_, AppState>) -> ServiceResult<UserConfig> {
    off_main(state.svc.clone(), |s| s.load_config()).await
}

#[tauri::command]
pub async fn save_config(state: State<'_, AppState>, cfg: UserConfig) -> ServiceResult<()> {
    off_main(state.svc.clone(), move |s| s.save_config(&cfg)).await
}

/// What the Browse buttons pick.
#[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PickKind {
    LayerFile,
    LayerFolder,
    Game,
    Output,
    Presentmon,
}

/// Open the native file/folder dialog (parented to the window). None when cancelled.
#[tauri::command]
pub async fn pick_path<R: Runtime>(window: tauri::Window<R>, kind: PickKind, start: Option<String>) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let mut d = window.dialog().file().set_parent(&window);
    if let Some(s) = start.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(s.trim());
        let dir = if p.is_file() { p.parent().map(Path::to_path_buf) } else { Some(p) };
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
        }
    }
    let picked = match kind {
        PickKind::LayerFile | PickKind::Presentmon => d.add_filter("Programs", &["exe"]).blocking_pick_file(),
        PickKind::LayerFolder | PickKind::Game | PickKind::Output => d.blocking_pick_folder(),
    };
    picked.and_then(|f| f.into_path().ok()).map(|p| p.to_string_lossy().into_owned())
}

/// The result image of a run (its PNG, or the image in its HTML) as a data URL for the results screen.
#[tauri::command]
pub async fn result_image(path: String) -> Result<String, String> {
    off_main_str(move || {
        let png = crate::resultfile::image_of(Path::new(&path), &format!("GTAVI-Bench {}", crate::real::VERSION))?;
        Ok(format!("data:image/png;base64,{}", bench_core::htmlreport::b64_encode(&png)))
    })
    .await
}

/// "Copy image": the run's result image on the clipboard (PNG and bitmap). Only on the user's click.
#[tauri::command]
pub async fn copy_result_image(path: String) -> Result<(), String> {
    off_main_str(move || {
        let png = crate::resultfile::image_of(Path::new(&path), &format!("GTAVI-Bench {}", crate::real::VERSION))?;
        bench_win::clipboard::copy_png(&png).map_err(|e| format!("the image could not be put on the clipboard: {e}"))
    })
    .await
}

/// "Save image…": the native save dialog, then the result image written there. None when cancelled.
#[tauri::command]
pub async fn save_result_image<R: Runtime>(window: tauri::Window<R>, path: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let src = PathBuf::from(&path);
    let png = {
        let src = src.clone();
        off_main_str(move || crate::resultfile::image_of(&src, &format!("GTAVI-Bench {}", crate::real::VERSION))).await?
    };
    let name = src.file_stem().map(|s| format!("{}.png", s.to_string_lossy())).unwrap_or_else(|| "GTAVI-Bench result.png".into());
    let mut d = window.dialog().file().set_parent(&window).add_filter("PNG image", &["png"]).set_file_name(&name);
    if let Some(dir) = src.parent().filter(|d| d.is_dir()) {
        d = d.set_directory(dir);
    }
    let Some(target) = d.blocking_save_file().and_then(|f| f.into_path().ok()) else { return Ok(None) };
    std::fs::write(&target, &png).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(Some(target.to_string_lossy().into_owned()))
}

/// "Open the HTML report": the run's .html in the default browser (only an existing .html file).
#[tauri::command]
pub async fn open_report(path: String) -> Result<(), String> {
    off_main_str(move || {
        let p = PathBuf::from(&path);
        let is_html = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("html"));
        if !is_html || !p.is_file() {
            return Err(format!("{} is not a run's HTML report.", p.display()));
        }
        std::process::Command::new("explorer.exe").arg(&p).spawn().map(|_| ()).map_err(|e| format!("the report could not be opened: {e}"))
    })
    .await
}

/// The port exe's identity for the launcher's "Port name" field: its sha-256 (the key the
/// user's name is stored under) and the name the tool would use without one, with its source.
#[tauri::command]
pub async fn layer_identity(exe: String, family: Option<String>) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || bench_win::layerid::identify(Path::new(&exe), family.as_deref(), None))
        .await
        .map_err(|e| e.to_string())
}

/// The end of a test: flash the taskbar button (never takes focus) and optionally beep.
#[tauri::command]
pub fn notify_done<R: Runtime>(app: AppHandle<R>, ok: bool, sound: bool) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    if sound {
        platform::beep(ok);
    }
}

/// The page has rendered: show the (initially hidden) window.
#[tauri::command]
pub fn ui_ready<R: Runtime>(window: tauri::WebviewWindow<R>) {
    let _ = window.show();
}

/// Register every command on a builder (the app and the headless tests share this list).
pub fn register<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.invoke_handler(tauri::generate_handler![
        app_info,
        detect_layer,
        validate_game_folder,
        list_presets,
        create_custom_preset,
        edit_custom_preset,
        rename_custom_preset,
        delete_custom_preset,
        list_settings,
        effective_settings,
        check_shader_cache,
        plan_warnings,
        check_activity,
        old_caches,
        remove_cache,
        seed_play_cache,
        cancel_seed,
        shots,
        shot_sets,
        start_run,
        cancel_run,
        open_folder,
        check_updates,
        install_update,
        restart_app,
        relaunch_elevated,
        load_config,
        save_config,
        pick_path,
        result_image,
        copy_result_image,
        save_result_image,
        layer_identity,
        open_report,
        notify_done,
        ui_ready,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(run: &str, phase: RunPhase, elapsed: f64) -> RunProgress {
        RunProgress { run_id: run.into(), phase, phase_label: String::new(), detail: None, shot_index: None, shot_count: 4, progress: None,
            ends_in_s: None, wait_left_s: None, elapsed_s: elapsed, frame_time_ms: None, private_commit_gib: None, working_set_gib: None,
            warnings: vec![], lines: vec![], warmup_fraction: None, overall_fraction: None, shot_fps: vec![], shot_fps_approx: vec![], shot_len_s: vec![], shot_progress: None }
    }

    #[test]
    fn progress_is_merged_to_one_event_per_interval_and_a_new_phase_goes_out_at_once() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut c = Coalescer::default();
        assert!(c.offer(ev("r", RunPhase::Loading, 0.0), at(0)).is_some(), "the first event goes out");
        assert!(c.offer(ev("r", RunPhase::Loading, 0.1), at(100)).is_none(), "held back");
        assert!(c.offer(ev("r", RunPhase::Loading, 0.2), at(200)).is_none(), "held back, replaces the one before");
        assert!(c.due(at(240)).is_none(), "not yet");
        assert_eq!(c.due(at(260)).map(|p| p.elapsed_s), Some(0.2), "the newest held-back event, once due");
        assert!(c.due(at(600)).is_none(), "nothing left");
        assert!(c.offer(ev("r", RunPhase::Loading, 0.3), at(300)).is_none());
        assert_eq!(c.offer(ev("r", RunPhase::Measuring, 0.31), at(310)).map(|p| p.phase), Some(RunPhase::Measuring), "a new phase at once");
        assert!(c.due(at(1000)).is_none(), "the older held-back event was dropped by the newer phase");
        assert!(c.offer(ev("other", RunPhase::Measuring, 0.0), at(320)).is_some(), "another run at once");
        assert!(c.wait_for().is_none(), "nothing held back: wait for the next event");
        assert!(c.offer(ev("other", RunPhase::Measuring, 0.1), at(330)).is_none());
        assert!(c.wait_for().is_some(), "something held back: wake when it is due");
    }
}
