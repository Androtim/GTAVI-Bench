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
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

pub const EVENT_PROGRESS: &str = "run-progress";
pub const EVENT_FINISHED: &str = "run-finished";

/// Managed state: the service behind every command.
pub struct AppState {
    pub svc: Arc<dyn Service>,
}

impl AppState {
    pub fn new(svc: Arc<dyn Service>) -> Self {
        Self { svc }
    }
}

/// Forwards a run's events to every window.
pub struct EventSink<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> RunSink for EventSink<R> {
    fn progress(&self, p: &RunProgress) {
        let _ = self.app.emit(EVENT_PROGRESS, p);
    }
    fn finished(&self, r: &RunResult) {
        let _ = self.app.emit(EVENT_FINISHED, r);
    }
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    state.svc.app_info()
}

#[tauri::command]
pub fn detect_layer(state: State<'_, AppState>, path: String) -> ServiceResult<LayerDetection> {
    state.svc.detect_layer(Path::new(path.trim().trim_matches('"')))
}

#[tauri::command]
pub fn validate_game_folder(state: State<'_, AppState>, path: String) -> ServiceResult<GameFolderCheck> {
    state.svc.validate_game_folder(Path::new(path.trim().trim_matches('"')))
}

#[tauri::command]
pub fn list_presets(state: State<'_, AppState>) -> ServiceResult<Vec<PresetInfo>> {
    state.svc.list_presets()
}

#[tauri::command]
pub fn create_custom_preset(state: State<'_, AppState>, name: String, from: String) -> ServiceResult<PresetInfo> {
    state.svc.create_custom_preset(&name, &from)
}

#[tauri::command]
pub fn edit_custom_preset(state: State<'_, AppState>, name: String, changes: Overrides) -> ServiceResult<PresetInfo> {
    state.svc.edit_custom_preset(&name, &changes)
}

#[tauri::command]
pub fn rename_custom_preset(state: State<'_, AppState>, name: String, new_name: String) -> ServiceResult<PresetInfo> {
    state.svc.rename_custom_preset(&name, &new_name)
}

#[tauri::command]
pub fn delete_custom_preset(state: State<'_, AppState>, name: String) -> ServiceResult<()> {
    state.svc.delete_custom_preset(&name)
}

#[tauri::command]
pub fn list_settings(state: State<'_, AppState>) -> ServiceResult<Vec<SettingSpec>> {
    state.svc.list_settings()
}

#[tauri::command]
pub fn effective_settings(state: State<'_, AppState>, preset_id: String, overrides: Overrides, layer: Option<String>)
    -> ServiceResult<EffectiveSettings> {
    state.svc.effective_settings(&preset_id, &overrides, layer.as_deref().filter(|l| !l.trim().is_empty()).map(Path::new))
}

#[tauri::command]
pub fn check_shader_cache(state: State<'_, AppState>, layer: String, game: String, preset_id: String, overrides: Overrides)
    -> ServiceResult<ShaderCacheCheck> {
    state.svc.check_shader_cache(Path::new(&layer), Path::new(&game), &preset_id, &overrides)
}

#[tauri::command]
pub fn shots(state: State<'_, AppState>) -> ServiceResult<Vec<ShotInfo>> {
    state.svc.shots()
}

#[tauri::command]
pub fn start_run<R: Runtime>(app: AppHandle<R>, state: State<'_, AppState>, req: RunRequest) -> ServiceResult<RunHandle> {
    state.svc.start_run(req, Arc::new(EventSink { app }))
}

#[tauri::command]
pub fn cancel_run(state: State<'_, AppState>, run_id: String) -> ServiceResult<()> {
    state.svc.cancel_run(&run_id)
}

#[tauri::command]
pub fn start_now(state: State<'_, AppState>, run_id: String) -> ServiceResult<()> {
    state.svc.start_now(&run_id)
}

#[tauri::command]
pub fn open_folder(state: State<'_, AppState>, path: String) -> ServiceResult<()> {
    state.svc.open_folder(Path::new(&path))
}

#[tauri::command]
pub fn check_updates(state: State<'_, AppState>, channel: UpdateChannel, repo: String) -> ServiceResult<UpdateInfo> {
    state.svc.check_updates(channel, &repo)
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

#[tauri::command]
pub fn load_config(state: State<'_, AppState>) -> ServiceResult<UserConfig> {
    state.svc.load_config()
}

#[tauri::command]
pub fn save_config(state: State<'_, AppState>, cfg: UserConfig) -> ServiceResult<()> {
    state.svc.save_config(&cfg)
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
pub fn result_image(path: String) -> Result<String, String> {
    let png = crate::resultfile::image_of(Path::new(&path), &format!("GTAVI-Bench {}", crate::real::VERSION))?;
    Ok(format!("data:image/png;base64,{}", bench_core::htmlreport::b64_encode(&png)))
}

/// "Copy image": the run's result image on the clipboard (PNG and bitmap). Only on the user's click.
#[tauri::command]
pub fn copy_result_image(path: String) -> Result<(), String> {
    let png = crate::resultfile::image_of(Path::new(&path), &format!("GTAVI-Bench {}", crate::real::VERSION))?;
    bench_win::clipboard::copy_png(&png).map_err(|e| format!("the image could not be put on the clipboard: {e}"))
}

/// "Save image…": the native save dialog, then the result image written there. None when cancelled.
#[tauri::command]
pub async fn save_result_image<R: Runtime>(window: tauri::Window<R>, path: String) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let src = PathBuf::from(&path);
    let png = crate::resultfile::image_of(&src, &format!("GTAVI-Bench {}", crate::real::VERSION))?;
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
pub fn open_report(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    let is_html = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("html"));
    if !is_html || !p.is_file() {
        return Err(format!("{} is not a run's HTML report.", p.display()));
    }
    std::process::Command::new("explorer.exe").arg(&p).spawn().map(|_| ()).map_err(|e| format!("the report could not be opened: {e}"))
}

/// The layer exe's identity for the launcher's "Layer name" field: its sha-256 (the key the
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
        shots,
        start_run,
        cancel_run,
        start_now,
        open_folder,
        check_updates,
        install_update,
        restart_app,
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
