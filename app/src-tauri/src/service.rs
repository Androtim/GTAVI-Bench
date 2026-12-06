// SPDX-License-Identifier: GPL-3.0-or-later
//! The boundary between the app (UI commands, CLI) and the benchmark implementation.
//!
//! The app only ever talks to `dyn Service`. [`crate::mock::MockService`] implements it with
//! realistic canned data; the integrator replaces it with an implementation over bench-core
//! (definitions, detection, settings, reports) and bench-win (processes, collectors, runs).
//! See `docs/port/port-ui.md`.

use crate::dto::*;
use std::path::Path;
use std::sync::Arc;

/// Receives a run's events, from any thread. The Tauri adapter forwards them as the events
/// `run-progress` and `run-finished`; the CLI prints them.
pub trait RunSink: Send + Sync {
    fn progress(&self, p: &RunProgress);
    /// Called exactly once per started run, last.
    fn finished(&self, r: &RunResult);
}

pub trait Service: Send + Sync + 'static {
    /// Version, default output folder, config location.
    fn app_info(&self) -> AppInfo;

    /// Identify a port from a folder or an executable (read-only file checks; never runs it).
    /// An empty or non-existent path is not an error: it returns `kind: Missing`, `Unsupported`.
    fn detect_layer(&self, path: &Path) -> ServiceResult<LayerDetection>;

    /// Does this folder (or executable) hold the game build the benchmark expects?
    fn validate_game_folder(&self, path: &Path) -> ServiceResult<GameFolderCheck>;

    /// Base presets (locked) first, then custom presets, then definitions-folder presets.
    fn list_presets(&self) -> ServiceResult<Vec<PresetInfo>>;

    /// Duplicate the base preset `from` as the custom preset `name` (unique, ignoring case).
    fn create_custom_preset(&self, _name: &str, _from: &str) -> ServiceResult<PresetInfo> {
        Err(ServiceError::new("not-implemented", "Custom presets need the real service."))
    }
    /// Change settings of a custom preset (`code: "preset-locked"` for a base preset).
    fn edit_custom_preset(&self, _name: &str, _changes: &Overrides) -> ServiceResult<PresetInfo> {
        Err(ServiceError::new("not-implemented", "Custom presets need the real service."))
    }
    fn rename_custom_preset(&self, _name: &str, _new_name: &str) -> ServiceResult<PresetInfo> {
        Err(ServiceError::new("not-implemented", "Custom presets need the real service."))
    }
    fn delete_custom_preset(&self, _name: &str) -> ServiceResult<()> {
        Err(ServiceError::new("not-implemented", "Custom presets need the real service."))
    }

    /// The settings `overrides` may change, in display order.
    fn list_settings(&self) -> ServiceResult<Vec<SettingSpec>>;

    /// The preset's settings in force. Presets are not changed per run: non-empty `overrides` are
    /// refused (`code: "preset-locked"`); change a custom preset instead.
    /// `layer` (optional) marks settings the detected port cannot apply.
    fn effective_settings(&self, preset_id: &str, overrides: &Overrides, layer: Option<&Path>)
        -> ServiceResult<EffectiveSettings>;

    /// Is the port's shader/pipeline cache warm for this port build and these settings?
    /// Never guessed upward: no evidence is `Unknown`.
    fn check_shader_cache(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides)
        -> ServiceResult<ShaderCacheCheck>;

    /// The same check for a short run (`short_run`, the launcher's "Short run" checkbox): a cache
    /// warmed by a short run's warm-up is warm for a short run and only partly warmed for a full one.
    fn check_shader_cache_for(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides, short_run: bool)
        -> ServiceResult<ShaderCacheCheck> {
        let _ = short_run;
        self.check_shader_cache(layer, game, preset_id, overrides)
    }

    /// The same check against the cache under `output` (the CLI's `--output`) instead of the
    /// saved results folder: a plan reads the folders the run would use (1.0.16).
    fn check_shader_cache_in(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides, short_run: bool, output: Option<&str>)
        -> ServiceResult<ShaderCacheCheck> {
        let _ = output;
        self.check_shader_cache_for(layer, game, preset_id, overrides, short_run)
    }

    /// Seed the Bench shader cache (cold, stale or partial) from the owner's play cache for this
    /// layer: the play cache is only read; the copy goes beside the Bench cache, then into place.
    /// `progress(done bytes, total bytes)` as it copies. Refused while a run is going.
    fn seed_play_cache(&self, _layer: &Path, _game: &Path, _preset_id: &str, _overrides: &Overrides, _progress: &mut dyn FnMut(u64, u64))
        -> ServiceResult<PlaySeedResult> {
        Err(ServiceError::new("not-implemented", "Copying the play cache needs the real service."))
    }

    /// Stop the play-cache copy [`Service::seed_play_cache`] is making (the launcher's Stop): it
    /// ends at its next file, removes its own folder and leaves the Bench cache as it was. Nothing
    /// to stop is not an error.
    fn cancel_seed(&self) -> ServiceResult<()> {
        Ok(())
    }

    /// Shader cache folders idle for `[retention] cache_days` (docs/DESIGN.md, "Disk use"), biggest
    /// first; the cache of `layer` (the launcher's current port) is never listed. Removes nothing.
    fn old_caches(&self, _layer: Option<&Path>) -> ServiceResult<Vec<bench_core::retention::CacheFolder>> {
        Ok(vec![])
    }

    /// Remove old runs' raw files and videos by `[retention]` (reports and pictures stay). The
    /// launcher calls it once at start, in the background; the runner after every run.
    fn sweep_old_runs(&self) {}

    /// Delete one folder the old-cache list offered (a plain name inside the cache root). Refused
    /// while a run goes. Returns the bytes freed.
    fn remove_cache(&self, _name: &str) -> ServiceResult<u64> {
        Err(ServiceError::new("not-implemented", "Removing a cache needs the real service."))
    }

    /// The exact start a run would make (nothing is started): command line, variables, folders,
    /// isolation, and what would stop the run (e.g. a camera that cannot be pinned).
    fn launch_preview(&self, _layer: &Path, _game: &Path, _preset_id: &str) -> ServiceResult<LaunchPreview> {
        Ok(LaunchPreview::default())
    }

    /// [`Service::launch_preview`] with the folders under `output` (the CLI's `--output`) instead of
    /// the saved results folder (1.0.16: the plan names the folders the run would use).
    fn launch_preview_in(&self, layer: &Path, game: &Path, preset_id: &str, output: Option<&str>) -> ServiceResult<LaunchPreview> {
        let _ = output;
        self.launch_preview(layer, game, preset_id)
    }

    /// `launch --port-env`: the port's own switches for one run, checked against this port's profile
    /// as the run checks them (upper-cased; `code: "bad-port-env"` with the reason when one is
    /// refused), so the plan says so before Run. The default takes them as they are.
    fn check_port_switches(&self, _layer: &Path, asked: &Overrides) -> ServiceResult<Overrides> {
        Ok(asked.clone())
    }

    /// Every warning a run of `preset_id` with this port and game would start with, worked out as
    /// the run works them out (nothing is started): the launcher shows them before Run and again
    /// on its confirm (owner, 2026-12-05: "why didn't it tell me before the run"). Empty when no
    /// run could start (the launcher says why elsewhere).
    fn plan_warnings(&self, _layer: &Path, _game: &Path, _preset_id: &str, _overrides: &Overrides) -> ServiceResult<Vec<PlanWarning>> {
        Ok(vec![])
    }

    /// The same warnings for a short run (`short_run`, the launcher's "Short run" checkbox): the
    /// shader cache is judged for the run's shot set, as `check_shader_cache_for` judges it, so the
    /// list never contradicts the cache banner. The default ignores it.
    fn plan_warnings_for(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides, short_run: bool)
        -> ServiceResult<Vec<PlanWarning>> {
        let _ = short_run;
        self.plan_warnings(layer, game, preset_id, overrides)
    }

    /// The same for the results folder `output` (CLI `launch --output`; None: the saved one), where
    /// the run would find its cache. The default ignores it.
    fn plan_warnings_in(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides, short_run: bool, output: Option<&str>)
        -> ServiceResult<Vec<PlanWarning>> {
        let _ = output;
        self.plan_warnings_for(layer, game, preset_id, overrides, short_run)
    }

    /// Start a run in the background and return at once. One run at a time
    /// (`code: "busy"` otherwise). Events go to `sink`; `finished` is always called.
    fn start_run(&self, req: RunRequest, sink: Arc<dyn RunSink>) -> ServiceResult<RunHandle>;

    /// The scenario's shots, in order (the run view lists them).
    fn shots(&self) -> ServiceResult<Vec<ShotInfo>>;

    /// The scenario path's named shot sets (the short run): the launcher's checkbox label, hint and
    /// shots, and the timed part's length against the full run's. Empty: the path has none.
    fn shot_sets(&self) -> ServiceResult<Vec<ShotSetInfo>> {
        Ok(vec![])
    }

    /// Ask the running run to stop (closes the game, keeps what was recorded). Unknown id: error.
    fn cancel_run(&self, run_id: &str) -> ServiceResult<()>;


    /// Show a folder in Explorer.
    fn open_folder(&self, path: &Path) -> ServiceResult<()>;

    /// Ask the release feed (`repo` = "owner/name"; empty: updates off, `Disabled`); never installs.
    fn check_updates(&self, channel: UpdateChannel, repo: &str) -> ServiceResult<UpdateInfo>;

    /// Download the newer release's exe, verify it against the release's SHA256SUMS, start it once
    /// headless (`--version`), then swap it for the running exe (the old one stays as `<exe>.old`
    /// until the next start). Any failure before the swap changes nothing.
    fn install_update(&self, _channel: UpdateChannel, _repo: &str) -> ServiceResult<UpdateInstall> {
        Err(ServiceError::new("not-implemented", "Installing updates needs the real service."))
    }

    /// Put the previous exe back (only before the new one's first start).
    fn rollback_update(&self) -> ServiceResult<String> {
        Err(ServiceError::new("not-implemented", "Rolling back needs the real service."))
    }

    fn load_config(&self) -> ServiceResult<UserConfig>;
    fn save_config(&self, cfg: &UserConfig) -> ServiceResult<()>;

    // ---- CLI-only operations (python -m gtavi_bench equivalents)

    /// Self-test (no game, no network).
    fn selftest(&self) -> ServiceResult<SelftestResult>;
    /// Check report files against the schema.
    fn validate_reports(&self, paths: &[&Path]) -> ServiceResult<Vec<ValidationResult>>;
    /// Markdown summary of one report.
    fn summarize(&self, report: &Path) -> ServiceResult<String>;
    /// Markdown per-segment comparison of two reports, with noise caveats.
    fn compare(&self, a: &Path, b: &Path) -> ServiceResult<String>;
    /// Build a report from a recorded run folder.
    fn report_from_run(&self, req: &ReportFromRunRequest) -> ServiceResult<BuiltReport>;

    /// System specs as the report records them (JSON text; no user or host names).
    fn sysinfo(&self) -> ServiceResult<String> {
        Err(ServiceError::new("not-implemented", "sysinfo needs the real service."))
    }
    /// The port profiles and their capabilities (text).
    fn layers_text(&self) -> ServiceResult<String> {
        Err(ServiceError::new("not-implemented", "ports needs the real service."))
    }
    /// The settings a preset maps to on a profile (text).
    fn settings_text(&self, _preset: &str, _profile: Option<&str>, _overrides: &Overrides) -> ServiceResult<String> {
        Err(ServiceError::new("not-implemented", "settings needs the real service."))
    }
    /// Check every definition file (presets, scenarios, paths, profiles): (ok, text).
    fn check_definitions(&self) -> ServiceResult<(bool, String)> {
        Err(ServiceError::new("not-implemented", "check-definitions needs the real service."))
    }
}
