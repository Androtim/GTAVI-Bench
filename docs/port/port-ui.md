# Port: the Tauri app (`app/`)

Worker port-ui, branch `port-ui`. The desktop app and the command line of GTAVI-Bench 0.2.0 in one
executable, `GTAVI-Bench.exe`, over a `Service` trait. Only a mock service exists in this branch; the
integrator swaps in the real one (bench-core + bench-win).

## Layout

| Path | What |
|---|---|
| `app/src-tauri/Cargo.toml` | crate `gtavi-bench-app` (lib `gtavi_bench_app`, bin `GTAVI-Bench`); Tauri 2, tauri-plugin-dialog, clap, serde, windows-sys |
| `app/src-tauri/tauri.conf.json` | `frontendDist: ../ui`, no windows in config (created in code), CSP, bundler off |
| `app/src-tauri/app.manifest` | PerMonitorV2 DPI awareness, common controls v6, UTF-8 code page |
| `app/src-tauri/capabilities/default.json` | `core:default` for the window `main` (events); the app's own commands need no permission |
| `app/src-tauri/src/dto.rs` | every type crossing the boundary (camelCase JSON, lower-case enum words) |
| `app/src-tauri/src/service.rs` | `trait Service`, `trait RunSink` |
| `app/src-tauri/src/mock.rs` | `MockService`: canned, realistic answers; simulated run; real JSON config persistence |
| `app/src-tauri/src/commands.rs` | the `#[tauri::command]`s, `EventSink`, `register()` |
| `app/src-tauri/src/cli.rs` | clap CLI, `cli::run(svc, args, out, err) -> exit code` |
| `app/src-tauri/src/platform.rs` | user folder, Documents (Known Folder API), AttachConsole, MessageBox, beep, WebView2 check |
| `app/src-tauri/src/lib.rs` | `default_service()`, `builder()`, `run_gui()`, `main_entry()` |
| `app/src-tauri/icons/` | `icon.ico`/`icon.png`, drawn by `make-icons.py` (standard library only) |
| `app/ui/` | the page: `index.html`, `app.css` (both from the Python launcher page, `gtavi_bench/ui/web/`), `logic.js` (pure view logic), `app.js` (DOM + IPC), `preview.js` (off-screen previews only) |
| `app/tests/logic.test.js` | Node test of `logic.js` (no packages) |
| `app/src-tauri/tests/commands.rs` | headless tests: IPC through Tauri's mock runtime, mock runs, CLI, embedded assets |

## Build and test

```
cd app/src-tauri
cargo build --release          # target/release/GTAVI-Bench.exe, about 8.1 MiB, nothing beside it
cargo test --release           # 6 tests, headless (tauri::test mock runtime: no window)
node --test ../tests/logic.test.js   # 7 tests
```

The release exe imports only Windows system DLLs (the WebView2 loader is built in; the VC runtime is
static). Assets in `app/ui` are embedded at compile time (`custom-protocol` feature, on by default).
Off-screen preview: open `app/ui/index.html?preview=<empty|cold|source|partial|settings|custom|create|details|run|result>`
in headless Edge (`--headless=new --screenshot`); `preview.js` answers the commands with canned data and
does nothing inside the app.

## Startup

`main.rs` is `windows_subsystem = "windows"`: a double-click opens the window with no console.
- With arguments: `AttachConsole(ATTACH_PARENT_PROCESS)`, then `cli::run` (exit code = process exit code).
- Without: `run_gui`. If `tauri::webview_version()` fails, a native message box gives the WebView2
  runtime link and the CLI alternative, exit 1. The window `main` ("GTAVI-Bench 0.2.0", 620x700,
  min 520x560) is created hidden; the page calls `ui_ready` once rendered (fallback: shown after 3 s).

## Commands (JS `invoke(name, args)`; args camelCase; errors reject with `{code, message}`)

| Command | Args | Returns |
|---|---|---|
| `app_info` | | `AppInfo {version, defaultOutputDir, configPath, service}` |
| `detect_layer` | `path` | `LayerDetection` |
| `validate_game_folder` | `path` | `GameFolderCheck {path, ok, exe, message}` |
| `list_presets` | | `PresetInfo[] {id, version, title, description, default, kind: base/custom/local, locked, settingsHash, basedOn?}` (base presets first) |
| `create_custom_preset` | `name, from` | `PresetInfo` (duplicates the base preset `from`; `bad-preset-name` when invalid or taken) |
| `edit_custom_preset` | `name, changes` | `PresetInfo` (new revision; `preset-locked` for a base preset) |
| `rename_custom_preset` | `name, newName` | `PresetInfo` |
| `delete_custom_preset` | `name` | `null` |
| `list_settings` | | `SettingSpec[] {key, label, help, kind: choice/integer, choices}` |
| `effective_settings` | `presetId, overrides, layer?` | `EffectiveSettings {presetId, presetVersion, kind, settingsHash, basedOn?, settings[{key,label,presetValue,value,overridden,supportedByLayer}], custom, summary}`; non-empty `overrides` are refused (`preset-locked`); for a custom preset `presetValue`/`overridden` compare with its base preset |
| `check_shader_cache` | `layer, game, presetId, overrides` | `ShaderCacheCheck {state: warm/cold/stale/unknown, message, notes}` |
| `shots` | | `ShotInfo[] {id, area, camera}` |
| `start_run` | `req: RunRequest` | `RunHandle {runId, runFolder}`; then events |
| `cancel_run`, `start_now` | `runId` | `null` |
| `open_folder` | `path` | `null` |
| `check_updates` | `channel: stable/prerelease, repo` | `UpdateInfo {status: disabled/current/available/error, current, latest, message, url}` |
| `load_config` / `save_config` | / `cfg: UserConfig` | `UserConfig` / `null` |
| `pick_path` | `kind: layer-file/layer-folder/game/output/presentmon, start?` | chosen path or `null` (native dialog, app-side) |
| `notify_done` | `ok, sound` | flashes the taskbar button (no focus change), optional beep (app-side) |
| `ui_ready` | | shows the window (app-side) |

Events: `run-progress` (`RunProgress {runId, phase, phaseLabel, detail, shotIndex (0-based), shotCount,
progress (0..1 of the measured timeline, null outside measuring), endsInS, waitLeftS, elapsedS,
frameTimeMs, privateCommitGib, workingSetGib, warnings, lines[{text, style}]}`: `lines` are the in-game overlay's labelled lines, shown as the run view's heading and details) and `run-finished` (`RunResult {runId,
status: completed/cancelled/failed, message, runFolder, reportPath, shots[{name, valid,
frameTimeMedianMs, frameTimeP95Ms, frameTimeP99Ms, fpsMean, flags}], privateCommitPeakGib,
workingSetPeakGib, flags}`). Phases: preflight, launching, loading, warmup, settling, measuring,
closing, reporting.

## The `Service` trait (what the integrator implements)

```rust
pub trait Service: Send + Sync + 'static {
    fn app_info(&self) -> AppInfo;
    fn detect_layer(&self, path: &Path) -> ServiceResult<LayerDetection>;
    fn validate_game_folder(&self, path: &Path) -> ServiceResult<GameFolderCheck>;
    fn list_presets(&self) -> ServiceResult<Vec<PresetInfo>>;
    fn list_settings(&self) -> ServiceResult<Vec<SettingSpec>>;
    fn effective_settings(&self, preset_id: &str, overrides: &Overrides, layer: Option<&Path>) -> ServiceResult<EffectiveSettings>;
    fn check_shader_cache(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides) -> ServiceResult<ShaderCacheCheck>;
    fn start_run(&self, req: RunRequest, sink: Arc<dyn RunSink>) -> ServiceResult<RunHandle>;
    fn shots(&self) -> ServiceResult<Vec<ShotInfo>>;
    fn cancel_run(&self, run_id: &str) -> ServiceResult<()>;
    fn start_now(&self, run_id: &str) -> ServiceResult<()>;
    fn open_folder(&self, path: &Path) -> ServiceResult<()>;
    fn check_updates(&self, channel: UpdateChannel, repo: &str) -> ServiceResult<UpdateInfo>;
    fn load_config(&self) -> ServiceResult<UserConfig>;
    fn save_config(&self, cfg: &UserConfig) -> ServiceResult<()>;
    // CLI-only
    fn selftest(&self) -> ServiceResult<SelftestResult>;
    fn validate_reports(&self, paths: &[&Path]) -> ServiceResult<Vec<ValidationResult>>;
    fn summarize(&self, report: &Path) -> ServiceResult<String>;
    fn compare(&self, a: &Path, b: &Path) -> ServiceResult<String>;
    fn report_from_run(&self, req: &ReportFromRunRequest) -> ServiceResult<BuiltReport>;
}
pub trait RunSink: Send + Sync { fn progress(&self, p: &RunProgress); fn finished(&self, r: &RunResult); }
```

Contract notes:
- `ServiceError {code, message}`: `message` is one sentence shown as is. Codes used: `bad-setting`,
  `unknown-preset`, `busy`, `no-such-run`, `cache-not-warm`, `unsupported-layer`, `bad-game-folder`,
  `io`, `bad-config`, `bad-report`, `not-implemented`.
- `detect_layer` never errors for empty/missing paths: it returns `kind: missing`, `unsupported`. The
  profile is read-only everywhere (no selector, no `profile` in `UserConfig` or `RunRequest`).
- `start_run` returns at once; `RunSink::finished` is called exactly once. It must refuse with
  `cache-not-warm` when the cache is not warm and `req.warmup == Ask` (the UI asks first; the CLI needs
  `--warmup` or `--no-warmup`). `WarmupMode`: `ask` / `warm` (warm-up pass, flag WARMUP_PASS) /
  `proceed` (flag SHADER_CACHE_NOT_WARM), the Python launcher's words.
- The real `start_run` must also honour `[run] allow_launch`, the owner app closing, gates and the
  readiness timeout (`req.advanced.readinessTimeoutS`); progress `privateCommitGib`/`workingSetGib` are
  the game process's own values (project memory-reporting rule).
- `UserConfig` is the launcher's remembered choices (mock: `%LOCALAPPDATA%\GTAVI-Bench\app\app-config.json`,
  `$GTAVI_BENCH_HOME` overrides). The Python tool keeps `config.toml` for the tool configuration
  (collectors, update repo, allow_launch); merge or map as the integrator sees fit.
- `open_folder` in the mock records the path and opens nothing.

## Wiring the real service

Replace `default_service()` in `src/lib.rs` (one line) with the real implementation; nothing else in
the app refers to the mock. `cli.rs` and `commands.rs` use only `dyn Service`.

## Stubbed / not done

- Everything in `MockService` (by design): detection by path wording, canned presets and settings
  (mirroring `presets/*.toml`), simulated run at 10x, `report-from-run` returns `not-implemented`,
  `validate` checks only the `schema` field, `summarize`/`compare` print placeholders.
- CLI subcommands beyond the seven requested (`sanitize`, `check-definitions`, `settings`, `layers`,
  `sysinfo`, `pretest`, `collectors`, `update`) and the hidden `--force-profile` are not wired.
- The game overlay window is not part of this crate.
- When the exe is started from a console, the shell prompt returns before the output appears (normal
  for a GUI-subsystem exe that attaches to the parent console); started without a console (e.g. from
  Explorer with arguments) the output is dropped (Python writes `logs\last-command.txt`; not ported).

## Integration (master)

`default_service()` now returns `real::RealService` (bench-core + bench-win); `MockService` stays for
the UI tests. Tool configuration: `config.toml` beside `app-config.json` in the user folder
(`%LOCALAPPDATA%\GTAVI-Bench\app`, `$GTAVI_BENCH_HOME`), same sections as the Python `config.example.toml`;
`[run] allow_launch` is false by default and `[run] close_apps` defaults to an empty list (nothing is closed;
set e.g. `close_apps = ["firefox.exe", "Spotify.exe"]` in `config.toml` to close those image names, normal close then forced). Extra CLI commands: `sysinfo`,
`layers`, `settings`, `check-definitions`; without a console the CLI output goes to
`last-command.txt` in the user folder. `tests/e2e_run.rs` runs `start_run` end to end against
bench-win's `fake_game` (play mode) with a 5 %-length path.
