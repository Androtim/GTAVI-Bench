// SPDX-License-Identifier: GPL-3.0-or-later
//! A [`Service`] with realistic canned data, for the UI before the real implementation is wired in.
//!
//! Nothing here launches anything, reads the game or writes results. It only reads the paths it is
//! given as text (detection is decided by the path's wording) and persists the user config as JSON.
//! Path wording the mock understands (for trying the UI):
//! - layer: `...victory...exe` or a folder -> Supported VIctory; `xmem` -> Partial; a folder with
//!   `src`/`source` in it -> "Source code, not a build" (nothing built in it); anything else -> Unsupported;
//!   `cold`/`stale` in the port path force that shader-cache state.
//! - game: a path mentioning `gtavi`, `game` or `game_scarlett_master.exe` is valid.

use crate::dto::*;
use crate::platform;
use crate::service::{RunSink, Service};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GAME_EXE: &str = "game_scarlett_master.exe";

/// The four shots of the standard scenario (paths/standard.json), with mock frame-time baselines.
pub const SHOTS: [(&str, &str, &str, f64); 4] = [
    ("indoor-static", "indoor", "static", 9.8),
    ("indoor-moving", "indoor", "moving", 11.4),
    ("outdoor-static", "outdoor", "static", 13.6),
    ("outdoor-moving", "outdoor", "moving", 16.9),
];
/// Seconds of the measured timeline (235 s from the first shot's start to the last's end).
pub const TIMELINE_S: f64 = 235.0;

pub struct MockService {
    config_dir: PathBuf,
    /// Real seconds per simulated second (0.1: a mock run lasts about 45 s).
    time_scale: f64,
    current: Arc<Mutex<Option<Arc<RunCtl>>>>,
    counter: AtomicU64,
    opened: Mutex<Vec<PathBuf>>,
}

impl MockService {
    /// Config in `%LOCALAPPDATA%\GTAVI-Bench\app` (or `$GTAVI_BENCH_HOME`), runs at 10x speed.
    pub fn new() -> Self {
        Self::with(platform::user_dir(), 0.1)
    }

    pub fn with(config_dir: PathBuf, time_scale: f64) -> Self {
        Self { config_dir, time_scale, current: Arc::new(Mutex::new(None)), counter: AtomicU64::new(0), opened: Mutex::new(vec![]) }
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("app-config.json")
    }

    /// Folders `open_folder` was asked to show (the mock never opens Explorer).
    pub fn opened_folders(&self) -> Vec<PathBuf> {
        self.opened.lock().unwrap().clone()
    }
}

impl Default for MockService {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------------ settings tables

struct SettingDef {
    key: &'static str,
    label: &'static str,
    help: &'static str,
    choices: &'static [&'static str],
}

const SETTINGS: [SettingDef; 9] = [
    SettingDef { key: "console_profile", label: "Console profile", help: "console profile the title runs as", choices: &["series-x", "series-s"] },
    SettingDef { key: "output_resolution", label: "Output resolution", help: "presented picture, WIDTHxHEIGHT", choices: &["1920x1080", "2560x1440", "3840x2160"] },
    SettingDef { key: "upscaler", label: "Upscaler", help: "dlss, the title's own path, none, or fsr / xess (a port must offer them)", choices: &["dlss", "title", "none", "fsr", "xess"] },
    SettingDef { key: "upscaler_mode", label: "Upscaler mode", help: "upscaler quality mode (ultraquality: XeSS)", choices: &["dlaa", "quality", "balanced", "performance", "ultraperformance", "native", "ultraquality"] },
    SettingDef { key: "framegen", label: "Framegen", help: "presented frames per rendered frame", choices: &["off", "2x", "3x", "4x", "5x", "6x"] },
    SettingDef { key: "framegen_type", label: "Framegen type", help: "framegen implementation", choices: &["auto", "dlss", "fsr", "fsr4"] },
    SettingDef { key: "ray_tracing", label: "Ray tracing", help: "the title's ray tracing: off, software BVH builder, or hardware", choices: &["off", "software", "hardware"] },
    SettingDef { key: "frame_cap_fps", label: "Frame cap (fps)", help: "frame-rate cap, 0 = uncapped", choices: &[] },
    SettingDef { key: "window_mode", label: "Window mode", help: "window mode", choices: &["windowed", "borderless"] },
];

struct PresetDef {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    default: bool,
    values: [&'static str; 9],
}

// the default first, as the real service lists it (owner, 2026-12-04: "portwatch should be the default preset")
const PRESETS: [PresetDef; 5] = [
    PresetDef { id: "portwatch", title: "PortWatch: 3840x2160 output, upscaler on Quality (DLSS / FSR Quality, XeSS Ultra Quality), no framegen",
        description: "The PortWatch criteria: 3840x2160 output, upscaler on Quality, evidence picture of the game window.",
        default: true, values: ["series-x", "3840x2160", "dlss", "quality", "off", "auto", "off", "0", "windowed"] },
    PresetDef { id: "series-x-default", title: "Series X profile, 2560x1440, DLSS quality, no framegen",
        description: "The check settings: Series X profile, 2560x1440 output, DLSS quality, framegen off, uncapped, windowed.",
        default: false, values: ["series-x", "2560x1440", "dlss", "quality", "off", "auto", "off", "0", "windowed"] },
    PresetDef { id: "series-x-4k-dlaa", title: "Series X profile, 3840x2160, DLAA (native-resolution anti-aliasing), no framegen",
        description: "Series X profile at 3840x2160 with DLAA: the heaviest preset.",
        default: false, values: ["series-x", "3840x2160", "dlss", "dlaa", "off", "auto", "off", "0", "windowed"] },
    PresetDef { id: "series-x-fg2x", title: "Series X profile, 2560x1440, DLSS quality, DLSS framegen 2x",
        description: "The default settings with DLSS framegen 2x.",
        default: false, values: ["series-x", "2560x1440", "dlss", "quality", "2x", "dlss", "off", "0", "windowed"] },
    PresetDef { id: "series-s", title: "Series S profile, 1920x1080 picture, 1280x720 scene with DLSS quality, no framegen",
        description: "Series S profile: 1920x1080 picture from a 1280x720 scene.",
        default: false, values: ["series-s", "1920x1080", "dlss", "quality", "off", "auto", "off", "0", "windowed"] },
];

fn preset(id: &str) -> ServiceResult<&'static PresetDef> {
    PRESETS.iter().find(|p| p.id == id).ok_or_else(|| ServiceError::new("unknown-preset", format!("There is no preset called \"{id}\".")))
}

fn check_value(key: &str, raw: &str) -> ServiceResult<String> {
    let def = SETTINGS.iter().find(|s| s.key == key).ok_or_else(|| {
        ServiceError::new("bad-setting", format!("Unknown setting \"{key}\"."))
    })?;
    let v = raw.trim().to_ascii_lowercase();
    if def.choices.is_empty() {
        return match v.parse::<u32>() {
            Ok(n) => Ok(n.to_string()),
            Err(_) => Err(ServiceError::new("bad-setting", format!("{} must be a whole number of 0 or more, not \"{raw}\".", def.label))),
        };
    }
    if def.choices.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(ServiceError::new("bad-setting", format!("{} cannot be \"{raw}\" (one of: {}).", def.label, def.choices.join(", "))))
    }
}

fn pretty(key: &str, v: &str) -> String {
    match (key, v) {
        ("console_profile", "series-x") => "Series X".into(),
        ("console_profile", "series-s") => "Series S".into(),
        ("upscaler", "dlss") => "DLSS".into(),
        ("upscaler", "title") => "the game's upscaler".into(),
        ("upscaler", "none") => "no upscaler".into(),
        ("framegen", "off") => "no framegen".into(),
        ("framegen", x) => format!("framegen {x}"),
        ("frame_cap_fps", "0") => "uncapped".into(),
        ("frame_cap_fps", x) => format!("capped at {x} fps"),
        ("ray_tracing", "off") => "no ray tracing".into(),
        ("ray_tracing", x) => format!("{x} ray tracing"),
        (_, x) => x.into(),
    }
}

// ------------------------------------------------------------------ detection helpers

fn lower(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

fn victory_caps(partial: bool) -> Vec<Capability> {
    let c = |n: &str, s, note: &str| Capability { name: n.into(), state: s, note: note.into() };
    vec![
        c("Launch with settings", CapabilityState::Works, "all nine benchmark settings are applied through --set and the settings file"),
        c("Key-file input (no focus)", CapabilityState::Works, "the title-screen press goes through the port's key file"),
        c("Frame log", if partial { CapabilityState::Missing } else { CapabilityState::Works },
          if partial { "no per-frame log: frame times come from PresentMon only; the report is flagged NO_FRAME_LOG" } else { "per-frame times and pipeline counts from the play log" }),
        c("Shader-cache warm-up marks", CapabilityState::Works, "cache state is read from the port's own warm-up marks"),
        c("Overlay", if partial { CapabilityState::Degraded } else { CapabilityState::Works },
          if partial { "the overlay draws but cannot be hidden during measurement" } else { "frame time and memory drawn on the game" }),
        c("Camera pinning", CapabilityState::Degraded, "needs a local camera map for this game build; runs are refused without one"),
    ]
}

/// Days since 1970-01-01 -> (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn stamp() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let (y, m, d) = civil(s.div_euclid(86_400));
    let t = s.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", t / 3600, t / 60 % 60, t % 60)
}

// ------------------------------------------------------------------ the service

impl Service for MockService {
    fn app_info(&self) -> AppInfo {
        AppInfo {
            version: VERSION.into(),
            default_output_dir: platform::documents_dir().join("GTAVI-Bench").to_string_lossy().into_owned(),
            config_path: self.config_path().to_string_lossy().into_owned(),
            service: "mock".into(),
            elevated: false,
            elevated_start: None,
        }
    }

    fn detect_layer(&self, path: &Path) -> ServiceResult<LayerDetection> {
        let text = lower(path);
        let shown = path.to_string_lossy().into_owned();
        let unsupported = |kind, reason: String, suggestion: Option<String>| LayerDetection {
            path: shown.clone(), kind, exe: None, profile_id: "unknown".into(), profile_title: "Not a known port".into(),
            family: "Unknown".into(), confidence: Confidence::Low, score: 0, profile_status: "unsupported".into(),
            support: Support { level: SupportLevel::Unsupported, reasons: vec![reason], suggestion, elevate: None }, capabilities: vec![],
            facts: vec![], evidence: vec![],
        };
        if text.trim().is_empty() {
            return Ok(unsupported(LayerKind::Missing, "No port picked.".into(), None));
        }
        let is_exe = text.ends_with(".exe");
        let folder = if is_exe { path.parent().map(Path::to_path_buf).unwrap_or_default() } else { path.to_path_buf() };
        if !is_exe && (text.contains("\\src") || text.contains("source")) {
            // the real detection picks a build under target/release itself; this is a tree with none
            let mut d = unsupported(LayerKind::Source, "This is source code, not a build: pick the built exe (usually target\\release\\victory.exe) or a release folder. To build it, see the port's README.".into(), None);
            d.profile_id = "victory".into();
            d.profile_title = "VIctory (play front-end, F1 settings menu)".into();
            d.family = "VIctory".into();
            d.confidence = Confidence::Medium;
            d.score = 5;
            d.profile_status = "ready".into();
            d.evidence = vec!["crates/victory-gpu/Cargo.toml".into(), "apps/victory/src/play.rs".into()];
            return Ok(d);
        }
        if !text.contains("victory") {
            return Ok(unsupported(if is_exe { LayerKind::Build } else { LayerKind::Missing },
                "Not a known port: no profile matches this executable.".into(), None));
        }
        let exe = if is_exe { shown.clone() } else { folder.join("victory.exe").to_string_lossy().into_owned() };
        let partial = text.contains("xmem");
        Ok(LayerDetection {
            path: shown,
            kind: LayerKind::Build,
            exe: Some(exe),
            profile_id: if partial { "victory-xmem".into() } else { "victory".into() },
            profile_title: if partial { "VIctory-xmem (unified-memory build)".into() } else { "VIctory (play front-end, F1 settings menu)".into() },
            family: "VIctory".into(),
            confidence: if partial { Confidence::Medium } else { Confidence::High },
            score: if partial { 6 } else { 9 },
            support: if partial {
                Support { level: SupportLevel::Partial, reasons: vec!["No frame log: frame times come from PresentMon only.".into()], suggestion: None, elevate: None }
            } else {
                Support { level: SupportLevel::Supported, reasons: vec![], suggestion: None, elevate: None }
            },
            profile_status: if partial { "partial".into() } else { "ready".into() },
            capabilities: victory_caps(partial),
            facts: vec!["Executable: victory.exe".into(), "Package version: 0.9.4".into()],
            evidence: vec!["victory.exe".into(), "VICTORY_KEYS_FILE in the executable".into(), "victory-settings.txt in the executable".into()],
        })
    }

    fn validate_game_folder(&self, path: &Path) -> ServiceResult<GameFolderCheck> {
        let text = lower(path);
        let shown = path.to_string_lossy().into_owned();
        if text.trim().is_empty() {
            return Ok(GameFolderCheck { path: shown, ok: false, exe: None, message: "No game folder picked.".into() });
        }
        if text.contains("gtavi") || text.contains("game") {
            let exe = if text.ends_with(".exe") { path.to_path_buf() } else { path.join(GAME_EXE) };
            return Ok(GameFolderCheck { path: shown, ok: true, exe: Some(exe.to_string_lossy().into_owned()),
                message: "game_scarlett_master.exe found (build 1.0.2.1).".into() });
        }
        Ok(GameFolderCheck { path: shown, ok: false, exe: None, message: format!("No {GAME_EXE} in this folder.") })
    }

    fn list_presets(&self) -> ServiceResult<Vec<PresetInfo>> {
        Ok(PRESETS.iter().map(|p| PresetInfo {
            id: p.id.into(), version: "1.0.0".into(), title: p.title.into(), description: p.description.into(), default: p.default,
            kind: "base".into(), locked: true, settings_hash: String::new(), based_on: None,
        }).collect())
    }

    fn list_settings(&self) -> ServiceResult<Vec<SettingSpec>> {
        Ok(SETTINGS.iter().map(|s| SettingSpec {
            key: s.key.into(), label: s.label.into(), help: s.help.into(),
            kind: if s.choices.is_empty() { SettingKind::Integer } else { SettingKind::Choice },
            choices: s.choices.iter().map(|c| c.to_string()).collect(),
        }).collect())
    }

    fn effective_settings(&self, preset_id: &str, overrides: &Overrides, layer: Option<&Path>) -> ServiceResult<EffectiveSettings> {
        let p = preset(preset_id)?;
        if !overrides.is_empty() {
            return Err(ServiceError::new("preset-locked", format!("The base preset \"{preset_id}\" is locked: its settings can't be changed.                 Create a custom preset from it and change that.")));
        }
        let mut checked = Overrides::new();
        for (k, v) in overrides {
            checked.insert(k.clone(), check_value(k, v)?);
        }
        let xmem = layer.map(|l| lower(l).contains("xmem")).unwrap_or(false);
        let settings: Vec<EffectiveSetting> = SETTINGS.iter().zip(p.values.iter()).map(|(s, pv)| {
            let value = checked.get(s.key).cloned().unwrap_or_else(|| pv.to_string());
            EffectiveSetting {
                key: s.key.into(), label: s.label.into(), preset_value: pv.to_string(), overridden: value != *pv, value,
                supported_by_layer: !(xmem && s.key == "framegen_type"),
            }
        }).collect();
        let changed: Vec<String> = settings.iter().filter(|s| s.overridden)
            .map(|s| format!("{} {} (preset {})", s.label, pretty(&s.key, &s.value), pretty(&s.key, &s.preset_value))).collect();
        let summary = if changed.is_empty() {
            let v = |k: &str| settings.iter().find(|s| s.key == k).map(|s| pretty(k, &s.value)).unwrap_or_default();
            format!("{}, {}, {} {}, {}", v("console_profile"), v("output_resolution"), v("upscaler"), v("upscaler_mode"), v("framegen"))
        } else {
            changed.join("; ")
        };
        // PortWatch, decided by the real checks (bench_core::portwatch::plan) on the NVIDIA row: a port
        // under "...1440p..." stands for a 2560x1440 desktop and a port that cannot set the resolution
        // (closest PortWatch: the "Not exact" badge and the warning, Run allowed); `xmem` is made for
        // AMD cards (no PortWatch match: the preset's own settings, marked closest, Run allowed); every
        // other port runs the exact PortWatch
        let pw = (p.id == "portwatch").then_some(layer).flatten().and_then(|l| {
            use bench_core::{defs, layers, portwatch};
            let (id, desktop) = if lower(l).contains("xmem") { ("victory-xmem", (Some(3840), Some(2160))) }
                else if lower(l).contains("1440p") { ("generic", (Some(2560), Some(1440))) } else { return None };
            let src = defs::Source::embedded();
            let prof = layers::get_profile(id, &src).ok()?;
            let pre = defs::load_preset("portwatch", &src).ok()?;
            let s = layers::resolve_for(&pre, &indexmap::IndexMap::new(), Some("nvidia")).settings;
            // no PortWatch match: the run goes ahead with the preset's own settings, marked closest
            // (owner, 2026-12-04: "Yes, warnings"), as the real service does
            Some(portwatch::plan(&prof, &s, portwatch::Vendor::Nvidia, desktop).unwrap_or_else(|why| portwatch::unmatched_plan(&s, &why)))
        });
        let run_blocker = None;
        let not_exact = pw.as_ref().filter(|p| !p.exact()).map(NotExact::of);
        Ok(EffectiveSettings { preset_id: p.id.into(), preset_version: "1.0.0".into(), custom: !changed.is_empty(), settings, summary,
            kind: "base".into(), settings_hash: String::new(), based_on: None, run_blocker, not_exact })
    }

    fn check_shader_cache(&self, layer: &Path, _game: &Path, preset_id: &str, overrides: &Overrides) -> ServiceResult<ShaderCacheCheck> {
        let text = lower(layer);
        let eff = self.effective_settings(preset_id, overrides, Some(layer))?;
        let (state, message, notes) = if text.contains("cold") {
            (CacheState::Cold, "The shader cache is cold: the first minutes will stutter while pipelines are made.", vec!["no cache folder for this port build"])
        } else if text.contains("stale") {
            (CacheState::Stale, "The shader cache was made by another port build.", vec!["harness stamp names a different executable"])
        } else if text.contains("xmem") {
            (CacheState::Unknown, "The shader cache state is unknown: this port leaves no warm-up marks.", vec![])
        } else if eff.custom {
            (CacheState::Stale, "The shader cache was warmed with other settings: pipelines for these settings may be missing.", vec!["warmed with other settings"])
        } else {
            (CacheState::Warm, "The shader cache is warm for this port build and these settings.", vec![])
        };
        Ok(ShaderCacheCheck { state, message: message.into(), notes: notes.into_iter().map(String::from).collect(), play: None, from_play: false, seed: None })
    }

    /// The warnings before Run, in the real service's order and words: a refusal for a "...nomap..."
    /// port (no camera map: the camera can't be pinned), the closest PortWatch of a "...1440p..."
    /// port, no title press for a "...locked..." port (an Arbor-mix locked build), and a cache that
    /// is not warm.
    fn plan_warnings(&self, layer: &Path, game: &Path, preset_id: &str, overrides: &Overrides) -> ServiceResult<Vec<PlanWarning>> {
        if lower(layer).contains("nomap") {
            let text = crate::runner::camera_refusal("No camera map for this game build");
            return Ok(vec![PlanWarning { code: crate::runner::CAMERA_NOT_PINNED.into(), text, blocks: true }]);
        }
        let eff = self.effective_settings(preset_id, overrides, Some(layer))?;
        let mut w = vec![];
        if let Some(ne) = eff.not_exact {
            w.push(PlanWarning { code: "PORTWATCH_CLOSEST".into(), text: ne.warning, blocks: false });
        }
        if lower(layer).contains("locked") {
            // 1.0.15: a locked Arbor-mix build takes the key file through a lower-case variable
            w.push(PlanWarning { code: crate::runner::KEY_FILE_UNCONFIRMED.into(), text: crate::runner::key_file_unconfirmed_text(), blocks: false });
        }
        if self.check_shader_cache(layer, game, preset_id, overrides)?.state != CacheState::Warm {
            w.push(PlanWarning { code: "CACHE_NOT_WARM".into(), text: "Shaders aren't warmed for this port: they compile while the test measures, so it \
                stutters and the frame times and score will be off. Warm shaders and run warms them first (not measured).".into(), blocks: false });
        }
        Ok(w)
    }

    fn start_run(&self, req: RunRequest, sink: Arc<dyn RunSink>) -> ServiceResult<RunHandle> {
        let det = self.detect_layer(Path::new(&req.layer_path))?;
        if det.support.level == SupportLevel::Unsupported {
            return Err(ServiceError::new("unsupported-layer", det.support.reasons.first().cloned().unwrap_or_default()));
        }
        if !self.validate_game_folder(Path::new(&req.game_path))?.ok {
            return Err(ServiceError::new("bad-game-folder", "The game folder does not hold the game."));
        }
        let eff = self.effective_settings(&req.preset_id, &req.overrides, Some(Path::new(&req.layer_path)))?;
        let cache = self.check_shader_cache(Path::new(&req.layer_path), Path::new(&req.game_path), &req.preset_id, &req.overrides)?;
        // as runner::warmup_decision: Run never warms by itself (owner, 2026-12-04); warming only for
        // "Warm up shaders" and "Warm shaders and run"; a cache that is not warm with no choice is refused
        let warm_only = req.warmup == WarmupMode::Only;
        let wtm = req.warmup == WarmupMode::WarmThenMeasure;
        let warm_up = warm_only || wtm;
        if cache.state != CacheState::Warm && matches!(req.warmup, WarmupMode::Ask | WarmupMode::Warm) {
            return Err(ServiceError::new("cache-not-warm", "The shaders aren't warmed for this port: choose Warm shaders and run, or Run anyway."));
        }
        let mut slot = self.current.lock().unwrap();
        if slot.is_some() {
            return Err(ServiceError::new("busy", "A run is already going."));
        }
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        let run_id = format!("{}-{n}", stamp());
        let out = if req.output_dir.trim().is_empty() { self.app_info().default_output_dir } else { req.output_dir.clone() };
        let run_folder = Path::new(&out).join(format!("{run_id}-standard")).to_string_lossy().into_owned();
        let ctl = Arc::new(RunCtl { id: run_id.clone(), cancel: AtomicBool::new(false) });
        *slot = Some(ctl.clone());
        drop(slot);

        let flags: Vec<String> = [
            (eff.custom, "CUSTOM_SETTINGS"),
            (cache.state != CacheState::Warm && !warm_up, "SHADER_CACHE_NOT_WARM"),
            (warm_up && !wtm, "WARMUP_PASS"),
            (wtm, "WARM_THEN_MEASURE"),
            (!req.overlay, "NO_OVERLAY"),
            (!req.video, "VIDEO_MISSING"),
        ].iter().filter(|(on, _)| *on).map(|(_, f)| f.to_string()).collect();
        let scale = self.time_scale;
        let me = RunThread { run_id: run_id.clone(), run_folder: run_folder.clone(), ctl, sink, warm_up, warm_only, flags, scale,
            ready_timeout_s: f64::from(req.advanced.readiness_timeout_s) };
        let slot_owner = self.current.clone();
        std::thread::spawn(move || {
            me.run();
            *slot_owner.lock().unwrap() = None;
        });
        Ok(RunHandle { run_id, run_folder })
    }

    fn shots(&self) -> ServiceResult<Vec<ShotInfo>> {
        Ok(SHOTS.iter().map(|(id, area, camera, _)| ShotInfo { id: id.to_string(), area: area.to_string(), camera: camera.to_string() }).collect())
    }

    fn shot_sets(&self) -> ServiceResult<Vec<ShotSetInfo>> {
        // the shipped standard path's sets (the short run), as the real service gives them
        let src = bench_core::defs::Source::embedded();
        let path = bench_core::defs::load_path("standard", &src).map_err(|e| ServiceError::new("io", e.to_string()))?;
        let Some(sets) = bench_core::defs::load_shot_sets(&path, &src).map_err(|e| ServiceError::new("io", e.to_string()))? else { return Ok(vec![]) };
        let p = bench_core::defs::apply_shot_set(&path, &sets, bench_core::defs::SHORT_SET).map_err(|e| ServiceError::new("io", e.to_string()))?;
        Ok(vec![ShotSetInfo::of(&p.data, &path.data)])
    }

    fn cancel_run(&self, run_id: &str) -> ServiceResult<()> {
        self.with_run(run_id, |c| c.cancel.store(true, Ordering::SeqCst))
    }

    fn open_folder(&self, path: &Path) -> ServiceResult<()> {
        self.opened.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn install_update(&self, channel: UpdateChannel, repo: &str) -> ServiceResult<UpdateInstall> {
        let info = self.check_updates(channel, repo)?;
        Ok(match info.status {
            UpdateStatus::Available => UpdateInstall { message: format!("Updated {VERSION} -> {}. Restart GTAVI-Bench to use the new version.", info.latest.clone().unwrap_or_default()),
                restart_required: true, version: info.latest },
            _ => UpdateInstall { message: info.message, restart_required: false, version: None },
        })
    }

    fn check_updates(&self, channel: UpdateChannel, repo: &str) -> ServiceResult<UpdateInfo> {
        if repo.trim().is_empty() {
            return Ok(UpdateInfo { status: UpdateStatus::Disabled, current: VERSION.into(), latest: None,
                message: "Updates are off: set the update source in Settings, Advanced.".into(), url: None });
        }
        Ok(match channel {
            UpdateChannel::Stable => UpdateInfo { status: UpdateStatus::Current, current: VERSION.into(), latest: Some(VERSION.into()),
                message: format!("GTAVI-Bench {VERSION} is up to date."), url: None },
            UpdateChannel::Prerelease => UpdateInfo { status: UpdateStatus::Available, current: VERSION.into(), latest: Some("0.3.0-beta.1".into()),
                message: "GTAVI-Bench 0.3.0-beta.1 is available (you have 0.2.0).".into(), url: None },
        })
    }

    fn load_config(&self) -> ServiceResult<UserConfig> {
        let p = self.config_path();
        match std::fs::read_to_string(&p) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| ServiceError::new("bad-config", format!("{} could not be read: {e}", p.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UserConfig::default()),
            Err(e) => Err(ServiceError::new("io", format!("{} could not be read: {e}", p.display()))),
        }
    }

    fn save_config(&self, cfg: &UserConfig) -> ServiceResult<()> {
        let io = |e: std::io::Error| ServiceError::new("io", format!("The settings could not be saved: {e}"));
        std::fs::create_dir_all(&self.config_dir).map_err(io)?;
        let tmp = self.config_dir.join("app-config.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(cfg).expect("config serializes") + "\n").map_err(io)?;
        std::fs::rename(&tmp, self.config_path()).map_err(io)
    }

    fn selftest(&self) -> ServiceResult<SelftestResult> {
        let mut lines = vec![format!("GTAVI-Bench {VERSION} (mock service)")];
        let presets = self.list_presets()?;
        lines.push(format!("presets: {} ok", presets.len()));
        for p in &presets {
            self.effective_settings(&p.id, &Overrides::new(), None)?;
        }
        lines.push(format!("settings: {} ok", self.list_settings()?.len()));
        lines.push("detection, reports, collectors: not checked (mock)".into());
        Ok(SelftestResult { ok: true, lines })
    }

    fn validate_reports(&self, paths: &[&Path]) -> ServiceResult<Vec<ValidationResult>> {
        Ok(paths.iter().map(|p| {
            let errors = match std::fs::read_to_string(p) {
                Err(e) => vec![format!("cannot read: {e}")],
                Ok(t) => match serde_json::from_str::<serde_json::Value>(&t) {
                    Err(e) => vec![format!("not JSON: {e}")],
                    Ok(v) if v.get("schema").and_then(|s| s.as_str()).is_some_and(|s| s.starts_with("gtavi-bench/report/")) => vec![],
                    Ok(_) => vec!["$.schema: not a gtavi-bench report (mock check: schema field only)".into()],
                },
            };
            ValidationResult { path: p.to_string_lossy().into_owned(), errors }
        }).collect())
    }

    fn summarize(&self, report: &Path) -> ServiceResult<String> {
        let v = read_json(report)?;
        Ok(format!("# GTAVI-Bench report (mock summary)\n\n- file: {}\n- schema: {}\n\nThe real summary comes from bench-core.\n",
            report.display(), v.get("schema").and_then(|s| s.as_str()).unwrap_or("?")))
    }

    fn compare(&self, a: &Path, b: &Path) -> ServiceResult<String> {
        read_json(a)?;
        read_json(b)?;
        Ok(format!("# Comparison (mock)\n\n- A: {}\n- B: {}\n\nThe real per-segment deltas come from bench-core.\n", a.display(), b.display()))
    }

    fn report_from_run(&self, req: &ReportFromRunRequest) -> ServiceResult<BuiltReport> {
        Err(ServiceError::new("not-implemented", format!("report-from-run {} needs the real service (bench-core); the mock builds no reports.", req.run_dir)))
    }
}

impl MockService {
    fn with_run(&self, run_id: &str, f: impl FnOnce(&RunCtl)) -> ServiceResult<()> {
        match &*self.current.lock().unwrap() {
            Some(c) if c.id == run_id => {
                f(c);
                Ok(())
            }
            _ => Err(ServiceError::new("no-such-run", format!("No run {run_id} is going."))),
        }
    }
}

struct RunCtl {
    id: String,
    cancel: AtomicBool,
}

fn read_json(p: &Path) -> ServiceResult<serde_json::Value> {
    let t = std::fs::read_to_string(p).map_err(|e| ServiceError::new("io", format!("{} could not be read: {e}", p.display())))?;
    serde_json::from_str(&t).map_err(|e| ServiceError::new("bad-report", format!("{} is not JSON: {e}", p.display())))
}

// ------------------------------------------------------------------ the simulated run

struct RunThread {
    run_id: String,
    run_folder: String,
    ctl: Arc<RunCtl>,
    sink: Arc<dyn RunSink>,
    warm_up: bool,
    /// "Warm up shaders" / --warmup-only: the warm-up pass, then close; nothing measured, no report.
    warm_only: bool,
    flags: Vec<String>,
    scale: f64,
    ready_timeout_s: f64,
}

impl RunThread {
    fn run(self) {
        // (phase, label, detail, simulated seconds)
        let mut plan: Vec<(RunPhase, &str, &str, f64)> = vec![
            (RunPhase::Preflight, "Preparing", "checking other ports", 15.0),
            (RunPhase::Launching, "Starting the game", "waiting for the game window", 20.0),
            (RunPhase::Loading, "Loading into the world", "one A press on the title screen", 60.0),
        ];
        if self.warm_up {
            plan.push((RunPhase::Warmup, "Warming up shaders", "this pass makes no report", 90.0));
        }
        if self.warm_only {
            plan.push((RunPhase::Closing, "Closing the game", "", 15.0));
        } else {
            plan.extend([
                (RunPhase::Settling, "Waiting for the scene to settle", "no pipelines being made, frame time stable", 20.0),
                (RunPhase::Measuring, "Measuring", "", TIMELINE_S),
                (RunPhase::Closing, "Closing the game", "", 15.0),
                (RunPhase::Reporting, "Writing the report", "", 5.0),
            ]);
        }
        let tick = 1.0_f64;
        let mut t = 0.0_f64;
        let mut warnings: Vec<String> = vec![];
        let (mut peak_commit, mut peak_ws) = (0.0_f64, 0.0_f64);
        for (phase, label, detail, dur) in &plan {
            let mut s = 0.0;
            while s < *dur {
                if self.ctl.cancel.load(Ordering::SeqCst) {
                    self.sink.finished(&RunResult {
                        run_id: self.run_id.clone(), status: RunStatus::Cancelled, message: "The test was cancelled; the game was closed.".into(),
                        run_folder: Some(self.run_folder.clone()), report_path: None, shots: vec![],
                        private_commit_peak_gib: (peak_commit > 0.0).then_some(peak_commit),
                        working_set_peak_gib: (peak_ws > 0.0).then_some(peak_ws), flags: vec!["CANCELLED".into()], flag_details: vec![],
                        loading: vec![], loading_cache: None, result: None, not_exact: None,
                    });
                    return;
                }
                let in_game = matches!(phase, RunPhase::Loading | RunPhase::Warmup | RunPhase::Settling | RunPhase::Measuring);
                let measuring = *phase == RunPhase::Measuring;
                let i = ((s / (TIMELINE_S / 4.0)) as usize).min(3);
                let base = if measuring { SHOTS[i].3 } else { 22.0 };
                let growth = (t / 400.0).min(1.0);
                let (commit, ws) = (13.8 + 7.2 * growth, 8.9 + 3.6 * growth);
                if in_game {
                    peak_commit = peak_commit.max(commit);
                    peak_ws = peak_ws.max(ws);
                }
                if measuring && i == 3 && warnings.is_empty() && s > TIMELINE_S * 0.85 {
                    warnings.push("2 frames over 250 ms in the outdoor moving shot (streaming hitch).".into());
                }
                self.sink.progress(&RunProgress {
                    run_id: self.run_id.clone(), phase: *phase, phase_label: label.to_string(),
                    detail: (!detail.is_empty()).then(|| detail.to_string()),
                    shot_index: measuring.then_some(i as u32), shot_count: 4,
                    progress: measuring.then_some(s / TIMELINE_S),
                    ends_in_s: measuring.then_some(TIMELINE_S - s),
                    wait_left_s: (*phase == RunPhase::Settling).then_some(self.ready_timeout_s - s),
                    elapsed_s: t,
                    frame_time_ms: in_game.then(|| base + 0.9 * (t * 0.7).sin() + 0.4 * (t * 2.3).cos()),
                    private_commit_gib: in_game.then_some(commit),
                    working_set_gib: in_game.then_some(ws),
                    warnings: warnings.clone(),
                    lines: {
                        use bench_core::status as st;
                        let stage = match phase {
                            RunPhase::Preflight => st::Stage::Preparing,
                            RunPhase::Launching => st::Stage::Launching,
                            RunPhase::Loading => st::Stage::WaitingWorld,
                            RunPhase::Warmup | RunPhase::Settling => st::Stage::Settling,
                            RunPhase::Measuring => st::Stage::Measuring,
                            RunPhase::Closing => st::Stage::Closing,
                            RunPhase::Reporting => st::Stage::Reporting,
                        };
                        st::overlay_lines(&st::Status { stage, total_left_s: Some(if measuring { TIMELINE_S - s } else { TIMELINE_S + 60.0 }), total_estimated: !measuring,
                            wait_so_far_s: (!measuring).then_some(s), frame_ms: in_game.then_some(base), frame_basis: in_game.then(|| "last second".to_string()), warnings: warnings.clone(),
                            segment: measuring.then(|| st::Segment { shot: Some((i as u32 + 1, 4)), shot_name: SHOTS[i].0.to_string(), measured: true,
                                role: "measure".into(), left_s: 0.0, len_s: 0.0, ..Default::default() }),
                            camera: measuring.then(|| "pinned".to_string()), ..Default::default() })
                    },
                    warmup_fraction: None, overall_fraction: None,
                    // per-shot average fps: finals for the shots done, the live one for the current, none ahead
                    shot_fps: if measuring { (0..4).map(|j| (j <= i).then(|| 1000.0 / SHOTS[j].3 + 0.3 * (j as f64 - 1.5))).collect() } else { vec![] },
                    shot_fps_approx: vec![],
                    shot_len_s: vec![TIMELINE_S / 4.0; 4],
                    shot_progress: measuring.then(|| ((s - i as f64 * TIMELINE_S / 4.0) / (TIMELINE_S / 4.0)).clamp(0.0, 1.0)),
                });
                std::thread::sleep(Duration::from_secs_f64(tick * self.scale));
                s += tick;
                t += tick;
            }
        }
        if self.warm_only {
            self.sink.finished(&RunResult {
                run_id: self.run_id.clone(), status: RunStatus::Completed,
                message: "Shaders warmed - 9 min 24 s".into(),
                run_folder: Some(format!("{}-warmup", self.run_folder)), report_path: None, shots: vec![],
                private_commit_peak_gib: Some(peak_commit), working_set_peak_gib: Some(peak_ws), flags: self.flags.clone(), flag_details: vec![],
                loading: vec![], loading_cache: None, result: None, not_exact: None,
            });
            return;
        }
        let shots = SHOTS.iter().map(|(name, _, _, base)| ShotResult {
            name: name.to_string(),
            valid: true,
            frame_time_median_ms: Some(*base),
            frame_time_p95_ms: Some(base * 1.32),
            frame_time_p99_ms: Some(base * 1.71),
            fps_mean: Some(1000.0 / (base * 1.04)),
            flags: if *name == "outdoor-moving" { vec!["HITCHES".into()] } else { vec![] },
        }).collect();
        self.sink.finished(&RunResult {
            run_id: self.run_id.clone(), status: RunStatus::Completed,
            message: "Mock run: no game was started and no files were written.".into(),
            run_folder: Some(self.run_folder.clone()),
            report_path: Some(Path::new(&self.run_folder).join("report.json").to_string_lossy().into_owned()),
            shots, private_commit_peak_gib: Some(peak_commit), working_set_peak_gib: Some(peak_ws), flags: self.flags.clone(), flag_details: vec![],
            loading: vec![
                LoadingPhase { label: "Launch to game window".into(), seconds: Some(4.8), detail: "mock".into() },
                LoadingPhase { label: "Title press to first world frame (the world load)".into(), seconds: Some(35.4), detail: "mock".into() },
            ],
            loading_cache: Some("warm".into()), result: None, not_exact: None,
        });
    }
}
