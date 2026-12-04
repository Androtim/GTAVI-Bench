// SPDX-License-Identifier: GPL-3.0-or-later
//! The PortWatch preset's rules, platform independent: which GPU vendor a machine counts as, the
//! check that the game's output can be 3840x2160 before a run, the steps shown when it cannot, the
//! check of the captured frame after it, and the text stamped on the evidence picture.
//!
//! The preset (`presets/portwatch.toml`) asks for a 3840x2160 output and the upscaler on Quality
//! (DLSS Quality on NVIDIA, FSR Quality on AMD, XeSS Ultra Quality on Intel); the evidence is one
//! 3840x2160 picture of the game window in the world with the fps on it. The tool never changes
//! Windows' display settings: when the output cannot be 3840x2160 the run is refused and the
//! steps are written out for the user.

use crate::defs::Loaded;
use crate::layers::{Mapping, Profile};
use indexmap::IndexMap;
use serde_json::Value;

/// The base preset's id.
pub const PRESET_ID: &str = "portwatch";
/// The output the criteria ask for.
pub const REQUIRED: (u32, u32) = (3840, 2160);
/// Report flag: the captured game frame is not 3840x2160.
pub const FLAG_NOT_4K: &str = "PORTWATCH_OUTPUT_NOT_4K";
/// Report flag: no usable evidence picture or fps reading was produced.
pub const FLAG_NO_EVIDENCE: &str = "PORTWATCH_NO_EVIDENCE";
/// The evidence file in the run folder.
pub const EVIDENCE_FILE: &str = "portwatch-evidence.png";

/// The maker of the machine's main graphics card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
}

impl Vendor {
    /// The key of the preset's `[vendor.<key>]` table.
    pub fn key(self) -> &'static str {
        match self {
            Vendor::Nvidia => "nvidia",
            Vendor::Amd => "amd",
            Vendor::Intel => "intel",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Nvidia => "NVIDIA",
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
        }
    }
    /// `nvidia`, `amd` or `intel` (any case, spaces trimmed).
    pub fn from_key(s: &str) -> Option<Vendor> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvidia" => Some(Vendor::Nvidia),
            "amd" => Some(Vendor::Amd),
            "intel" => Some(Vendor::Intel),
            _ => None,
        }
    }
}

/// Report flag: the graphics card maker was set by the test override (`--gpu-vendor`, `[dev]
/// gpu_vendor`), not read from the machine. Severity invalid: the run did not test what it claims.
pub const FLAG_VENDOR_OVERRIDDEN: &str = "GPU_VENDOR_OVERRIDDEN";
/// The process variable the hidden `--gpu-vendor` command-line option sets.
pub const VENDOR_OVERRIDE_ENV: &str = "GTAVI_BENCH_GPU_VENDOR";

/// The graphics card maker a run uses: what the machine says and, for tests on one machine, an
/// override (the AMD and Intel paths on an NVIDIA box).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VendorFacts {
    /// From the machine's adapters.
    pub detected: Option<Vendor>,
    /// The one the run uses (the override when there is one).
    pub used: Option<Vendor>,
    /// Where the override came from (`--gpu-vendor`, `[dev] gpu_vendor`), None: no override.
    pub override_source: Option<String>,
    /// An override value that is not nvidia, amd or intel (the run is refused).
    pub override_error: Option<String>,
}

impl VendorFacts {
    /// `override_value`: (value, where it came from), the first of the override sources that is set.
    pub fn new(detected: Option<Vendor>, override_value: Option<(&str, &str)>) -> VendorFacts {
        match override_value.filter(|(v, _)| !v.trim().is_empty()) {
            None => VendorFacts { detected, used: detected, override_source: None, override_error: None },
            Some((v, from)) => match Vendor::from_key(v) {
                Some(o) => VendorFacts { detected, used: Some(o), override_source: Some(from.to_string()), override_error: None },
                None => VendorFacts { detected, used: None, override_source: Some(from.to_string()),
                    override_error: Some(format!("the test override {from} = \"{}\" is not nvidia, amd or intel; the run was not started", v.trim())) },
            },
        }
    }
    pub fn overridden(&self) -> bool {
        self.override_source.is_some()
    }
    /// What run.json records (`gpu_vendor`): detected, used, overridden and from where.
    pub fn record(&self) -> Value {
        serde_json::json!({"detected": self.detected.map(|v| v.key()), "used": self.used.map(|v| v.key()),
                           "overridden": self.overridden(), "override_source": self.override_source})
    }
    /// A plain-words line for the plan and the run's log, when overridden.
    pub fn override_line(&self) -> Option<String> {
        let from = self.override_source.as_ref()?;
        let det = self.detected.map(|v| v.name()).unwrap_or("unknown");
        Some(match self.used {
            Some(u) => format!("TEST OVERRIDE: the graphics card maker is taken as {} ({from}); this computer's main card is {det}. \
                               The report is flagged {FLAG_VENDOR_OVERRIDDEN} (invalid): such a run is a test of the tool, not a result.", u.name()),
            None => self.override_error.clone().unwrap_or_default(),
        })
    }
}

/// The upscaler runtime a `[launch.runtime]` flag stands for, in words (`FSR_UNAVAILABLE`: "AMD
/// FSR"); every other flag is DLSS's, as before.
pub fn runtime_name(flag: &str) -> &'static str {
    match flag {
        "FSR_UNAVAILABLE" => "AMD FSR",
        "XESS_UNAVAILABLE" => "Intel XeSS",
        _ => "DLSS",
    }
}

/// The text added to the evidence picture's stamp when the vendor was overridden; `record` is
/// [`VendorFacts::record`] (run.json `gpu_vendor`).
pub fn override_stamp(record: &Value) -> Option<String> {
    let name = |k: &str| Vendor::from_key(record[k].as_str().unwrap_or("")).map(|v| v.name());
    (record["overridden"] == Value::Bool(true)).then(|| format!("TEST: {} assumed on {} ({FLAG_VENDOR_OVERRIDDEN})",
        name("used").unwrap_or("?"), name("detected").unwrap_or("an unknown card")))
}

/// The upscalers the tool knows: abstract value, name in words.
pub const UPSCALERS: [(&str, &str); 3] = [("dlss", "DLSS"), ("fsr", "FSR"), ("xess", "XeSS")];

/// An upscaler's name in words ("FSR").
pub fn upscaler_name(u: &str) -> String {
    UPSCALERS.iter().find(|x| x.0 == u).map(|x| x.1.to_string()).unwrap_or_else(|| u.to_string())
}

/// A quality mode's name in words ("Ultra Quality").
pub fn mode_name(m: &str) -> String {
    match m {
        "dlaa" => "DLAA",
        "quality" => "Quality",
        "ultraquality" => "Ultra Quality",
        "balanced" => "Balanced",
        "performance" => "Performance",
        "ultraperformance" => "Ultra Performance",
        "native" => "Native",
        other => other,
    }.to_string()
}

/// What a layer profile's `[upscaling]` table says: the graphics card makers its source names as
/// supported, and per upscaler (dlss, fsr, xess) the quality modes the tool can ask it for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Upscaling {
    /// The profile has an `[upscaling]` table (generic and unknown layers have none).
    pub known: bool,
    /// nvidia / amd / intel; empty: not stated by the layer.
    pub vendors: Vec<String>,
    /// Upscaler -> modes, only upscalers with at least one mode (an empty list means "not offered").
    pub upscalers: IndexMap<String, Vec<String>>,
    /// Plain-words notes (versions, what is in the source but not driven by the tool).
    pub note: String,
}

/// The `[upscaling]` table of a profile.
pub fn upscaling(p: &Profile) -> Upscaling {
    let Some(t) = p.data.get("upscaling").filter(|t| t.is_object()) else { return Upscaling::default() };
    let strs = |v: Option<&Value>| -> Vec<String> { v.and_then(|a| a.as_array()).into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect() };
    let mut upscalers = IndexMap::new();
    for (u, _) in UPSCALERS {
        let modes = strs(t.get("upscalers").and_then(|m| m.get(u)));
        if !modes.is_empty() {
            upscalers.insert(u.to_string(), modes);
        }
    }
    Upscaling { known: true, vendors: strs(t.get("vendors")), upscalers, note: t.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string() }
}

fn words(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} and {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// The upscaling a profile offers, in words: "upscalers the tool can set: DLSS (DLAA, Quality, ...); graphics cards: NVIDIA".
pub fn upscaling_line(p: &Profile) -> String {
    let u = upscaling(p);
    if !u.known {
        return "upscalers: not known for this layer (the tool does not check them)".into();
    }
    let ups: Vec<String> = u.upscalers.iter().map(|(k, m)| format!("{} ({})", upscaler_name(k), m.iter().map(|x| mode_name(x)).collect::<Vec<_>>().join(", "))).collect();
    let vend: Vec<String> = u.vendors.iter().map(|v| Vendor::from_key(v).map(|x| x.name().to_string()).unwrap_or(v.clone())).collect();
    format!("upscalers the tool can set: {}; graphics cards: {}{}",
        if ups.is_empty() { "none (the game's own upscaling only)".into() } else { ups.join("; ") },
        if vend.is_empty() { "not stated by the layer".into() } else { vend.join(", ") },
        if u.note.is_empty() { String::new() } else { format!(" ({})", u.note.trim_end_matches('.')) })
}

/// Before a run whose preset picks the upscaler by graphics card maker (PortWatch): can this
/// layer apply the upscaler and the exact quality mode the row asks for, on this maker's card?
/// Ok(a note) or Err(why not, in plain words). The tool never substitutes another mode.
///
/// `mapping`: [`crate::layers::map_settings`] of the same settings (the upscaler must be set by a
/// switch, not left to the layer). A profile without an `[upscaling]` table (generic, unknown) is
/// not checked: its settings are flagged SETTINGS_UNCONTROLLED as before.
pub fn upscaler_check(p: &Profile, mapping: &Mapping, settings: &IndexMap<String, Value>, vendor: Vendor) -> Result<String, String> {
    let up = s(settings.get("upscaler")).to_string();
    let mode = s(settings.get("upscaler_mode")).to_string();
    if !UPSCALERS.iter().any(|x| x.0 == up) {
        return Ok(format!("upscaler: {} (nothing to check)", upscaler_label(settings)));
    }
    let want = format!("{} {}", upscaler_name(&up), mode_name(&mode));
    let u = upscaling(p);
    if !u.known {
        return Ok(format!("upscaler: {want} asked for; the tool does not know this layer's upscalers, so it cannot check that the layer applies it \
                           (settings it cannot set are flagged SETTINGS_UNCONTROLLED)"));
    }
    let layer = format!("This layer ({} profile)", p.id);
    let card = format!("this computer's main graphics card is {}", vendor.name());
    let vendors_named: Vec<String> = u.vendors.iter().filter_map(|v| Vendor::from_key(v).map(|x| x.name().to_string())).collect();
    let Some(modes) = u.upscalers.get(&up) else {
        let has: Vec<String> = u.upscalers.keys().map(|k| upscaler_name(k)).collect();
        let only_dlss = u.upscalers.len() == 1 && u.upscalers.contains_key("dlss");
        let head = if only_dlss && u.vendors == ["nvidia"] {
            format!("{layer}: DLSS only, needs an NVIDIA GPU")
        } else if has.is_empty() {
            format!("{layer} has no upscaler the tool can set (it uses the game's own upscaling)")
        } else {
            format!("{layer} has no {} upscaler (it has {})", upscaler_name(&up), words(&has))
        };
        return Err(format!("{head}. PortWatch asks for {want} because {card}. The run was not started.{}",
            if u.note.is_empty() { String::new() } else { format!(" Note: {}.", u.note.trim_end_matches('.')) }));
    };
    if !modes.iter().any(|m| m == &mode) {
        let has: Vec<String> = modes.iter().map(|m| mode_name(m)).collect();
        return Err(format!("{layer}: its {} has {}, not {}. PortWatch asks for {want} because {card}, and the tool never uses another mode \
                            instead. The run was not started.", upscaler_name(&up), words(&has), mode_name(&mode)));
    }
    if !u.vendors.is_empty() && !u.vendors.iter().any(|v| v == vendor.key()) {
        return Err(format!("{layer} is made for {} graphics cards (per its source), and {card}. The run was not started.", words(&vendors_named)));
    }
    if up == "dlss" && vendor != Vendor::Nvidia {
        return Err(format!("DLSS needs an NVIDIA graphics card, and {card}. The run was not started."));
    }
    // the profile says the layer has it: the settings must also reach the layer through a switch
    let refused: Vec<&String> = mapping.unsupported.iter().filter(|x| x.starts_with("upscaler")).collect();
    if !refused.is_empty() {
        return Err(format!("{layer} cannot apply {want} with these settings: {}. The run was not started.",
            refused.iter().map(|x| x.as_str()).collect::<Vec<_>>().join("; ")));
    }
    // a switch must carry it: on the upscaler itself or on its mode (FSR 4K forks pick FSR by the mode's switch)
    let how: Vec<String> = ["upscaler", "upscaler_mode"].iter().filter_map(|k| mapping.applied.get(*k)).filter(|a| a.as_str() != "none").cloned().collect();
    if how.is_empty() || mapping.uncontrolled.iter().any(|k| k == "upscaler" || k == "upscaler_mode") {
        return Err(format!("{layer} has {want} in its source, but the tool has no switch to set it for this layer yet. The run was not started."));
    }
    Ok(format!("upscaler: {want} on the {} card, set by {}", vendor.name(), how.join("; ")))
}

/// The vendor named by an adapter's description (`DriverDesc`).
pub fn vendor_of(model: &str) -> Option<Vendor> {
    let n = model.to_lowercase();
    if n.contains("nvidia") || n.contains("geforce") || n.contains("quadro") {
        Some(Vendor::Nvidia)
    } else if n.contains("radeon") || n.contains("amd") || n.contains("advanced micro devices") {
        Some(Vendor::Amd)
    } else if n.contains("intel") || n.contains("arc(tm)") || n.contains("arc a") || n.contains("arc b") {
        Some(Vendor::Intel)
    } else {
        None
    }
}

/// The main graphics card's vendor: of the adapters whose vendor is known, the one with the most
/// video memory (the first when memory is unknown or equal). Software adapters (Microsoft Basic
/// Render Driver) are ignored.
pub fn primary_vendor<'a>(gpus: impl IntoIterator<Item = (&'a str, Option<u64>)>) -> Option<Vendor> {
    let mut best: Option<(Vendor, u64)> = None;
    for (model, vram) in gpus {
        let Some(v) = vendor_of(model) else { continue };
        let mem = vram.unwrap_or(0);
        if best.map(|(_, m)| mem > m).unwrap_or(true) {
            best = Some((v, mem));
        }
    }
    best.map(|b| b.0)
}

/// True for the PortWatch base preset (the check and the evidence apply to it only).
pub fn is_portwatch(preset: &Loaded) -> bool {
    preset.id == PRESET_ID && preset.data.get("based_on").is_none()
}

/// Whether the layer is told the output resolution by a channel it applies (menu, set, env or
/// cli): the setting is mapped, not left at the layer's own default and not unsupported.
pub fn layer_sets_resolution(mapping: &Mapping) -> bool {
    let applied = mapping.applied.get("output_resolution").map(|a| a != "none").unwrap_or(false);
    let refused = mapping.unsupported.iter().any(|u| u.starts_with("output_resolution="));
    applied && !refused && !mapping.uncontrolled.iter().any(|k| k == "output_resolution")
}

/// What the pre-run output check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputCheck {
    /// The desktop is 3840x2160.
    Desktop4k,
    /// The desktop is not 3840x2160, but the layer is told to draw 3840x2160: the captured frame
    /// decides after the run. The text is a note for the run.
    LayerSets(String),
    /// The run must not start: the text says why and what to do.
    Block(String),
}

/// Check, before the run, that the game's output can be 3840x2160.
///
/// `desktop`: the primary display's mode (None: not read). `layer_sets`: [`layer_sets_resolution`].
pub fn output_check(desktop: (Option<u32>, Option<u32>), layer_sets: bool, vendor: Option<Vendor>) -> OutputCheck {
    if desktop == (Some(REQUIRED.0), Some(REQUIRED.1)) {
        return OutputCheck::Desktop4k;
    }
    let have = match desktop {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "an unknown size".to_string(),
    };
    if layer_sets {
        return OutputCheck::LayerSets(format!(
            "the Windows desktop is {have}; the layer is told to draw {}x{} and the captured frame is checked after the run ({FLAG_NOT_4K})",
            REQUIRED.0, REQUIRED.1));
    }
    OutputCheck::Block(block_message(&have, desktop, vendor))
}

fn block_message(have: &str, desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>) -> String {
    let mut m = format!(
        "PortWatch needs the game to draw a {}x{} output, and it cannot here: the Windows desktop is {have}, and this layer draws at the \
         desktop's size (its settings cannot set the resolution). The run was not started. GTAVI-Bench never changes Windows' display \
         settings, so please do this yourself:\n", REQUIRED.0, REQUIRED.1);
    m.push_str(&desktop_steps(desktop, vendor, "Start the PortWatch run again"));
    m
}

/// Before Run (the launcher's line under the preset, Run greyed out): the desktop is not 3840x2160
/// and the layer cannot set the resolution, with the same steps as the refusal.
pub fn desktop_needed_message(desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>) -> String {
    let have = match desktop {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "an unknown size".to_string(),
    };
    format!(
        "PortWatch needs a {}x{} desktop: the Windows desktop is {have}, and this layer draws at the desktop's size (its settings \
         cannot set the resolution). GTAVI-Bench never changes Windows' display settings; to run PortWatch:\n{}",
        REQUIRED.0, REQUIRED.1, desktop_steps(desktop, vendor, "Click Run"))
}

/// The numbered steps to a 3840x2160 desktop; `start` is step 3.
fn desktop_steps(desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>, start: &str) -> String {
    let mut m = String::new();
    let factor = match desktop {
        (Some(2560), Some(1440)) => " (2.25x DL on a 2560x1440 screen)",
        (Some(1920), Some(1080)) => " (4.00x on a 1920x1080 screen)",
        _ => " (2.25x DL on a 2560x1440 screen, 4.00x on a 1920x1080 screen)",
    };
    match vendor {
        Some(Vendor::Nvidia) => m.push_str(&format!(
            "1. In the NVIDIA Control Panel, Manage 3D settings, turn on DSR - Factors{factor}, then Apply.\n")),
        Some(Vendor::Amd) => m.push_str(
            "1. In AMD Software: Adrenalin Edition, Gaming, Display, turn on Virtual Super Resolution (VSR).\n"),
        Some(Vendor::Intel) => m.push_str(
            "1. Intel's graphics driver has no supersampling switch this tool can name: use a 3840x2160 display, or a driver or monitor \
             option that offers 3840x2160 on your screen.\n"),
        None => m.push_str(
            "1. Turn on your graphics driver's supersampling (NVIDIA DSR 2.25x DL on 1440p or 4.00x on 1080p, AMD Virtual Super Resolution) \
             or use a 3840x2160 display.\n"),
    }
    m.push_str(&format!(
        "2. In Windows Settings, System, Display, set the display resolution to {}x{}.\n3. {start}.\n\
         4. When it has finished, set Windows' display resolution back.", REQUIRED.0, REQUIRED.1));
    m
}

/// Message for a machine whose graphics card vendor could not be read.
pub fn vendor_unknown_message() -> String {
    "PortWatch picks the upscaler by the graphics card's maker (DLSS on NVIDIA, FSR on AMD, XeSS on Intel), and the tool could not tell \
     which one this computer has. The run was not started.".to_string()
}

/// After the run: is the captured game frame exactly 3840x2160?
pub fn frame_is_4k(width: u32, height: u32) -> bool {
    (width, height) == REQUIRED
}

fn s(v: Option<&Value>) -> &str {
    v.and_then(|x| x.as_str()).unwrap_or("")
}

/// The upscaler as the evidence names it: "DLSS Quality", "FSR Quality", "XeSS Ultra Quality".
pub fn upscaler_label(settings: &IndexMap<String, Value>) -> String {
    let up = match s(settings.get("upscaler")) {
        "dlss" => "DLSS",
        "fsr" => "FSR",
        "xess" => "XeSS",
        "title" => "the title's FidelityFX",
        "none" => return "no upscaler".into(),
        other => other,
    };
    let mode = match s(settings.get("upscaler_mode")) {
        "dlaa" => "DLAA",
        "quality" => "Quality",
        "ultraquality" => "Ultra Quality",
        "balanced" => "Balanced",
        "performance" => "Performance",
        "ultraperformance" => "Ultra Performance",
        "native" => "Native",
        other => other,
    };
    format!("{up} {mode}")
}

/// The text stamped in a corner of the evidence picture, e.g.
/// `GTAVI-Bench · 33.6 fps average · DLSS Quality · 3840×2160`.
pub fn stamp_text(fps_average: Option<f64>, settings: &IndexMap<String, Value>, width: u32, height: u32) -> String {
    let fps = match fps_average {
        Some(f) => format!("{f:.1} fps average"),
        None => "no fps reading".to_string(),
    };
    format!("GTAVI-Bench \u{b7} {fps} \u{b7} {} \u{b7} {width}\u{d7}{height}", upscaler_label(settings))
}

/// The fps the evidence carries: the average of the shot the picture was taken in when it is
/// valid, else the mean of the valid shots' averages. `shots`: (id, valid, mean fps).
pub fn evidence_fps(shot: Option<&str>, shots: &[(String, bool, f64)]) -> Option<f64> {
    if let Some((_, true, f)) = shots.iter().find(|(id, _, _)| Some(id.as_str()) == shot) {
        if *f > 0.0 {
            return Some(*f);
        }
    }
    let v: Vec<f64> = shots.iter().filter(|(_, ok, f)| *ok && *f > 0.0).map(|(_, _, f)| *f).collect();
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{defs, layers, presets};
    use serde_json::json;

    fn load() -> Loaded {
        defs::load_preset(PRESET_ID, &defs::Source::embedded()).unwrap()
    }

    #[test]
    fn the_preset_is_a_locked_base_preset_asking_for_4k_quality() {
        let p = load();
        assert_eq!(p.version, "1.0.0");
        assert!(presets::base_names().contains(&PRESET_ID.to_string()));
        assert!(presets::is_base(&p));
        assert!(is_portwatch(&p));
        assert!(defs::check_preset(&p.data).is_empty(), "{:?}", defs::check_preset(&p.data));
        let r = layers::resolve(&p, &IndexMap::new());
        let s = &r.settings;
        assert_eq!(s["output_resolution"], json!("3840x2160"));
        assert_eq!(s["console_profile"], json!("series-x"));
        assert_eq!(s["framegen"], json!("off"));
        assert_eq!(s["ray_tracing"], json!("off"));
        assert_eq!(s["frame_cap_fps"], json!(0));
        assert_eq!(s["window_mode"], json!("windowed"));
        assert_eq!(presets::preset_block(&p, &r)["kind"], "base");
    }

    #[test]
    fn the_upscaler_follows_the_vendor_with_the_modes_the_criteria_ask_for() {
        let p = load();
        let row = |v| {
            let r = layers::resolve_for(&p, &IndexMap::new(), Some(v));
            assert!(r.overrides.is_empty(), "vendor rows are the preset's own values, not overrides");
            (r.settings["upscaler"].clone(), r.settings["upscaler_mode"].clone(), r.settings["output_resolution"].clone())
        };
        assert_eq!(row("nvidia"), (json!("dlss"), json!("quality"), json!("3840x2160")));
        assert_eq!(row("amd"), (json!("fsr"), json!("quality"), json!("3840x2160")));
        assert_eq!(row("intel"), (json!("xess"), json!("ultraquality"), json!("3840x2160")));
        // no vendor: the [settings] row (NVIDIA)
        assert_eq!(layers::resolve(&p, &IndexMap::new()).settings["upscaler"], json!("dlss"));
        // the settings hash differs per vendor, so reports of different rows never compare as equal
        let h = |v| presets::settings_hash(&layers::resolve_for(&p, &IndexMap::new(), v).settings);
        assert_ne!(h(Some("nvidia")), h(Some("amd")));
        assert_ne!(h(Some("amd")), h(Some("intel")));
        assert_eq!(h(Some("nvidia")), h(None));
    }

    #[test]
    fn a_preset_without_vendor_tables_ignores_the_vendor() {
        let p = defs::load_preset("series-x-default", &defs::Source::embedded()).unwrap();
        let a = layers::resolve_for(&p, &IndexMap::new(), Some("amd")).settings;
        assert_eq!(a, layers::resolve(&p, &IndexMap::new()).settings);
    }

    #[test]
    fn bad_vendor_tables_are_refused() {
        let mut d = load().data;
        d["vendor"]["amd"]["upscaler"] = json!("magic");
        d["vendor"]["amd"]["framegen"] = json!("2x");
        d["vendor"]["matrox"] = json!({"upscaler": "dlss"});
        let problems = defs::check_preset(&d).join("; ");
        assert!(problems.contains("vendor.amd.upscaler='magic'"), "{problems}");
        assert!(problems.contains("vendor.amd.framegen: only upscaler and upscaler_mode may differ"), "{problems}");
        assert!(problems.contains("vendor.matrox"), "{problems}");
    }

    #[test]
    fn the_vendor_comes_from_the_adapter_names_and_the_biggest_card_wins() {
        assert_eq!(vendor_of("NVIDIA GeForce RTX 4080"), Some(Vendor::Nvidia));
        assert_eq!(vendor_of("AMD Radeon RX 7900 XTX"), Some(Vendor::Amd));
        assert_eq!(vendor_of("AMD Radeon(TM) Graphics"), Some(Vendor::Amd));
        assert_eq!(vendor_of("Intel(R) Arc(TM) A770 Graphics"), Some(Vendor::Intel));
        assert_eq!(vendor_of("Intel(R) UHD Graphics 770"), Some(Vendor::Intel));
        assert_eq!(vendor_of("Microsoft Basic Render Driver"), None);
        // a laptop with an integrated Intel part and an NVIDIA card: the card with more memory
        let laptop = [("Intel(R) UHD Graphics", Some(128)), ("NVIDIA GeForce RTX 3060 Laptop GPU", Some(6144))];
        assert_eq!(primary_vendor(laptop.iter().map(|(m, v)| (*m, *v))), Some(Vendor::Nvidia));
        let ties = [("AMD Radeon RX 6800", None), ("NVIDIA GeForce RTX 3060", None)];
        assert_eq!(primary_vendor(ties.iter().map(|(m, v)| (*m, *v))), Some(Vendor::Amd));
        assert_eq!(primary_vendor([("Microsoft Basic Render Driver", None)]), None);
    }

    #[test]
    fn output_check_passes_on_a_4k_desktop_or_a_layer_that_sets_the_resolution() {
        assert_eq!(output_check((Some(3840), Some(2160)), false, Some(Vendor::Nvidia)), OutputCheck::Desktop4k);
        assert_eq!(output_check((Some(3840), Some(2160)), true, None), OutputCheck::Desktop4k);
        match output_check((Some(2560), Some(1440)), true, Some(Vendor::Nvidia)) {
            OutputCheck::LayerSets(n) => assert!(n.contains("2560x1440") && n.contains(FLAG_NOT_4K), "{n}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn output_check_blocks_with_steps_for_the_vendor() {
        let block = |d, v| match output_check(d, false, v) {
            OutputCheck::Block(m) => m,
            o => panic!("{o:?}"),
        };
        let n = block((Some(2560), Some(1440)), Some(Vendor::Nvidia));
        assert!(n.contains("2560x1440") && n.contains("DSR") && n.contains("2.25x DL on a 2560x1440 screen)") && !n.contains("4.00x on a 1920"), "{n}");
        assert!(n.contains("3840x2160") && n.contains("never changes Windows") && n.contains("set Windows' display resolution back"), "{n}");
        let n = block((Some(1920), Some(1080)), Some(Vendor::Nvidia));
        assert!(n.contains("4.00x on a 1920x1080 screen)"), "{n}");
        let a = block((Some(2560), Some(1440)), Some(Vendor::Amd));
        assert!(a.contains("Virtual Super Resolution") && !a.contains("DSR"), "{a}");
        let i = block((Some(2560), Some(1440)), Some(Vendor::Intel));
        assert!(i.contains("Intel") && i.contains("3840x2160 display"), "{i}");
        assert!(block((None, None), None).contains("an unknown size"));
    }

    #[test]
    fn the_layer_sets_the_resolution_only_when_a_rule_applies_it() {
        let mut m = Mapping::default();
        assert!(!layer_sets_resolution(&m));
        m.applied.insert("output_resolution".into(), "menu:VICTORY_MENU_RES=4k".into());
        assert!(layer_sets_resolution(&m));
        m.unsupported.push("output_resolution=3840x2160: not offered by the x layer".into());
        assert!(!layer_sets_resolution(&m));
        let mut m = Mapping::default();
        m.applied.insert("output_resolution".into(), "none".into());
        assert!(!layer_sets_resolution(&m));
        let mut m = Mapping::default();
        m.applied.insert("output_resolution".into(), "set:X=1".into());
        m.uncontrolled.push("output_resolution".into());
        assert!(!layer_sets_resolution(&m));
    }

    #[test]
    fn the_frame_check_wants_exactly_3840x2160() {
        assert!(frame_is_4k(3840, 2160));
        assert!(!frame_is_4k(3840, 2159));
        assert!(!frame_is_4k(2560, 1440));
        assert!(!frame_is_4k(2160, 3840));
    }

    #[test]
    fn the_stamp_names_fps_upscaler_mode_and_size() {
        let p = load();
        let t = |v| stamp_text(Some(33.64), &layers::resolve_for(&p, &IndexMap::new(), Some(v)).settings, 3840, 2160);
        assert_eq!(t("nvidia"), "GTAVI-Bench \u{b7} 33.6 fps average \u{b7} DLSS Quality \u{b7} 3840\u{d7}2160");
        assert_eq!(t("amd"), "GTAVI-Bench \u{b7} 33.6 fps average \u{b7} FSR Quality \u{b7} 3840\u{d7}2160");
        assert_eq!(t("intel"), "GTAVI-Bench \u{b7} 33.6 fps average \u{b7} XeSS Ultra Quality \u{b7} 3840\u{d7}2160");
        let s = layers::resolve(&p, &IndexMap::new()).settings;
        assert_eq!(stamp_text(None, &s, 3840, 2160), "GTAVI-Bench \u{b7} no fps reading \u{b7} DLSS Quality \u{b7} 3840\u{d7}2160");
    }

    #[test]
    fn the_evidence_fps_is_the_shots_own_average_else_the_valid_mean() {
        let shots = vec![("a".to_string(), true, 40.0), ("b".to_string(), true, 30.0), ("c".to_string(), false, 5.0)];
        assert_eq!(evidence_fps(Some("b"), &shots), Some(30.0));
        assert_eq!(evidence_fps(Some("c"), &shots), Some(35.0), "an invalid shot's reading is not used");
        assert_eq!(evidence_fps(None, &shots), Some(35.0));
        assert_eq!(evidence_fps(Some("a"), &[("a".into(), false, 40.0)]), None);
        assert_eq!(evidence_fps(Some("a"), &[]), None);
    }

    // ------------------------------------------------------------ upscalers by graphics card maker

    fn check(id: &str, v: Vendor) -> (Result<String, String>, Mapping) {
        let src = defs::Source::embedded();
        let p = layers::get_profile(id, &src).unwrap();
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some(v.key())).settings;
        let m = layers::map_settings(&p, &s);
        (upscaler_check(&p, &m, &s, v), m)
    }
    fn ok(id: &str, v: Vendor) -> Mapping {
        let (r, m) = check(id, v);
        let note = r.unwrap_or_else(|e| panic!("{id} on {}: refused: {e}", v.name()));
        assert!(note.starts_with("upscaler: "), "{note}");
        assert!(m.unsupported.is_empty(), "{id} on {}: {:?}", v.name(), m.unsupported);
        m
    }
    fn refused(id: &str, v: Vendor) -> String {
        let e = check(id, v).0.expect_err(&format!("{id} on {} should be refused", v.name()));
        assert!(e.ends_with("The run was not started.") || e.contains("The run was not started."), "{e}");
        e
    }

    #[test]
    fn dlss_only_layers_run_on_nvidia_and_are_refused_on_amd_and_intel_with_the_reason() {
        for id in ["victory", "victory-menu", "darner", "sixmoon", "hitman-v7", "jaxe"] {
            ok(id, Vendor::Nvidia);
            for v in [Vendor::Amd, Vendor::Intel] {
                let e = refused(id, v);
                assert!(e.starts_with(&format!("This layer ({id} profile): DLSS only, needs an NVIDIA GPU.")), "{e}");
                assert!(e.contains(&format!("because this computer's main graphics card is {}", v.name())), "{e}");
            }
        }
        // our own layer: the experimental FSR 4 frame-generation path is named, and not used
        let e = refused("victory", Vendor::Amd);
        assert!(e.contains("PortWatch asks for FSR Quality") && e.contains("fsr4") && e.contains("does not use it"), "{e}");
        assert!(refused("victory", Vendor::Intel).contains("PortWatch asks for XeSS Ultra Quality"));
    }

    #[test]
    fn layers_that_run_on_every_card_but_only_have_dlss_are_refused_on_amd_and_intel() {
        for id in ["longroad", "leonida"] {
            ok(id, Vendor::Nvidia);
            let e = refused(id, Vendor::Amd);
            assert!(e.starts_with(&format!("This layer ({id} profile) has no FSR upscaler (it has DLSS)")), "{e}");
            assert!(refused(id, Vendor::Intel).contains("has no XeSS upscaler (it has DLSS)"));
        }
    }

    #[test]
    fn fsr_layers_run_portwatch_on_amd_with_fsr_quality() {
        // ReVIctory: FSR Quality through its 4K profile, DLSS off, AMD's files named by the runtime lookup
        let m = ok("revictory", Vendor::Amd);
        assert_eq!(m.channels["env"]["VICTORY_FSR_4K"], json!("quality"));
        assert_eq!(m.channels["env"]["VICTORY_DLSS"], json!("0"));
        assert_eq!(m.channels["env"]["VICTORY_OUTPUT"], json!("3840x2160"));
        assert!(check("revictory", Vendor::Amd).0.unwrap().contains("FSR Quality on the AMD card"));
        // the AMD FSR 4K forks and VIctory-xmem: the mode's switch picks FSR
        for id in ["victory-fsr4k", "victory-xmem"] {
            let m = ok(id, Vendor::Amd);
            assert_eq!(m.channels["env"]["VICTORY_FSR_4K"], json!("quality"), "{id}");
            assert_eq!(m.applied["upscaler"], "none", "{id}");
        }
        // ReVIctory on NVIDIA: PortWatch asks for DLSS, which the tool does not drive for it
        let e = refused("revictory", Vendor::Nvidia);
        assert!(e.contains("has no DLSS upscaler (it has FSR)") && e.contains("is in the source but not driven by the tool"), "{e}");
        // no FSR layer has XeSS
        for id in ["revictory", "victory-fsr4k", "victory-xmem"] {
            assert!(refused(id, Vendor::Intel).contains("has no XeSS upscaler (it has FSR)"), "{id}");
        }
        // VIctory-xmem is made for AMD only
        assert!(refused("victory-xmem", Vendor::Nvidia).contains("has no DLSS upscaler"));
    }

    #[test]
    fn jaxe_amd_runs_portwatch_on_amd_with_fsr_quality_and_the_nvidia_build_does_not() {
        // jaxe's AMD build: FSR through JAXE_FSR_4K with the PC upscaler on, frame generation off, windowed
        let m = ok("jaxe-amd", Vendor::Amd);
        assert_eq!(m.channels["env"]["JAXE_FSR_4K"], json!("quality"));
        assert_eq!(m.channels["env"]["JAXE_FSR_PC"], json!("1"));
        assert_eq!(m.channels["env"]["JAXE_FIDELITYFX_FRAMEGEN"], json!("0"));
        assert_eq!(m.channels["env"]["JAXE_WINDOW_MODE"], json!("windowed"));
        assert_eq!(m.channels["cli"]["--console"], json!("series-x"));
        assert!(m.channels["env"].get("JAXE_DLSS_QUALITY").is_none(), "{:?}", m.channels);
        assert!(m.uncontrolled.iter().any(|k| k == "frame_cap_fps"), "no frame-cap switch in this build: {:?}", m.uncontrolled);
        assert!(check("jaxe-amd", Vendor::Amd).0.unwrap().contains("FSR Quality on the AMD card"));
        // no DLSS and no XeSS in this build; the NVIDIA build stays DLSS only
        assert!(refused("jaxe-amd", Vendor::Nvidia).contains("has no DLSS upscaler"));
        assert!(refused("jaxe-amd", Vendor::Intel).contains("has no XeSS upscaler (it has FSR)"));
        assert!(refused("jaxe", Vendor::Amd).starts_with("This layer (jaxe profile): DLSS only, needs an NVIDIA GPU."));
    }

    #[test]
    fn xess_ultra_quality_runs_only_where_the_layer_has_that_exact_mode() {
        // VIctory-Intel-Arc has Ultra Quality
        let m = ok("victory-xess", Vendor::Intel);
        assert_eq!(m.channels["env"]["VICTORY_XESS"], json!("1"));
        assert_eq!(m.channels["env"]["VICTORY_XESS_QUALITY"], json!("ultra_quality"));
        // VIctory-INTEL has XeSS without Ultra Quality: refused, with the modes it has, never substituted
        let e = refused("victory-intel", Vendor::Intel);
        assert!(e.contains("its XeSS has Quality, Balanced and Performance, not Ultra Quality"), "{e}");
        assert!(e.contains("never uses another mode instead"), "{e}");
        // and DLSS on NVIDIA as its upstream (XeSS turned off)
        let m = ok("victory-intel", Vendor::Nvidia);
        assert_eq!(m.channels["menu"]["VICTORY_XESS"], json!("0"));
        // an Intel-only layer on another card
        assert!(refused("victory-xess", Vendor::Amd).contains("has no FSR upscaler (it has XeSS)"));
    }

    #[test]
    fn a_mode_or_card_the_layer_has_not_got_is_refused_by_name() {
        // made-up layer data: FSR without Quality, and FSR on AMD only
        let mut p = layers::get_profile("revictory", &defs::Source::embedded()).unwrap();
        p.data["upscaling"]["upscalers"]["fsr"] = json!(["balanced", "performance"]);
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some("amd")).settings;
        let e = upscaler_check(&p, &layers::map_settings(&p, &s), &s, Vendor::Amd).unwrap_err();
        assert!(e.contains("its FSR has Balanced and Performance, not Quality"), "{e}");
        let mut p = layers::get_profile("revictory", &defs::Source::embedded()).unwrap();
        p.data["upscaling"]["vendors"] = json!(["amd"]);
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some("amd")).settings;
        let m = layers::map_settings(&p, &s);
        assert!(upscaler_check(&p, &m, &s, Vendor::Amd).is_ok());
        let e = upscaler_check(&p, &m, &s, Vendor::Intel).unwrap_err();
        assert!(e.contains("is made for AMD graphics cards") && e.contains("main graphics card is Intel"), "{e}");
        // the profile says it has it, but its mapping rules refuse the setting (victory-env maps DLSS only)
        let mut p = layers::get_profile("victory-env", &defs::Source::embedded()).unwrap();
        p.data["upscaling"]["upscalers"]["fsr"] = json!(["quality"]);
        let m = layers::map_settings(&p, &s);
        let e = upscaler_check(&p, &m, &s, Vendor::Amd).unwrap_err();
        assert!(e.contains("cannot apply FSR Quality") && e.contains("upscaler=fsr: no mapping rule matched"), "{e}");
        // the profile says it has it, nothing refuses it, but no switch reaches the layer
        let mut m = m.clone();
        m.unsupported.retain(|x| !x.starts_with("upscaler"));
        m.applied.shift_remove("upscaler");
        m.applied.shift_remove("upscaler_mode");
        let e = upscaler_check(&p, &m, &s, Vendor::Amd).unwrap_err();
        assert!(e.contains("the tool has no switch to set it for this layer yet"), "{e}");
    }

    #[test]
    fn layers_without_an_upscaling_table_are_not_checked_and_other_rows_are_left_alone() {
        let src = defs::Source::embedded();
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some("amd")).settings;
        for id in ["generic", "unknown"] {
            let p = layers::get_profile(id, &src).unwrap();
            let note = upscaler_check(&p, &layers::map_settings(&p, &s), &s, Vendor::Amd).unwrap();
            assert!(note.contains("does not know this layer's upscalers"), "{id}: {note}");
            assert!(upscaling_line(&p).contains("not known"), "{id}");
        }
        // a preset row without dlss/fsr/xess (the game's own upscaling) has nothing to check
        let p = layers::get_profile("victory", &src).unwrap();
        let mut s = s.clone();
        s.insert("upscaler".into(), json!("title"));
        assert!(upscaler_check(&p, &layers::map_settings(&p, &s), &s, Vendor::Amd).unwrap().contains("nothing to check"));
    }

    #[test]
    fn every_layer_profile_records_its_upscalers_and_cards() {
        let src = defs::Source::embedded();
        for p in layers::distinct_profiles(&src).unwrap() {
            let u = upscaling(&p);
            if ["generic", "unknown"].contains(&p.id.as_str()) {
                assert!(!u.known, "{}", p.id);
                continue;
            }
            assert!(u.known, "{} has no [upscaling] table", p.id);
            for v in &u.vendors {
                assert!(Vendor::from_key(v).is_some(), "{}: vendor {v}", p.id);
            }
            for (up, modes) in &u.upscalers {
                for m in modes {
                    assert!(layers::SETTINGS.iter().any(|s| s.0 == "upscaler_mode" && s.1.map(|a| a.contains(&m.as_str())).unwrap_or(false)),
                            "{}: {up} mode {m} is not an upscaler_mode value", p.id);
                }
            }
        }
        let line = upscaling_line(&layers::get_profile("victory-xess", &src).unwrap());
        assert!(line.starts_with("upscalers the tool can set: XeSS (Ultra Quality, Quality, Balanced, Performance, Ultra Performance, Native); graphics cards: Intel"), "{line}");
        let line = upscaling_line(&layers::get_profile("victory", &src).unwrap());
        assert!(line.starts_with("upscalers the tool can set: DLSS (DLAA, Quality, Balanced, Performance, Ultra Performance); graphics cards: NVIDIA"), "{line}");
    }

    #[test]
    fn the_vendor_override_is_recorded_and_stamped_and_a_bad_value_is_an_error() {
        let f = VendorFacts::new(Some(Vendor::Nvidia), None);
        assert_eq!((f.used, f.overridden()), (Some(Vendor::Nvidia), false));
        assert_eq!(f.override_line(), None);
        assert_eq!(override_stamp(&f.record()), None);
        let f = VendorFacts::new(Some(Vendor::Nvidia), Some((" AMD ", "--gpu-vendor")));
        assert_eq!((f.detected, f.used, f.overridden()), (Some(Vendor::Nvidia), Some(Vendor::Amd), true));
        assert_eq!(f.record(), json!({"detected": "nvidia", "used": "amd", "overridden": true, "override_source": "--gpu-vendor"}));
        let l = f.override_line().unwrap();
        assert!(l.starts_with("TEST OVERRIDE: the graphics card maker is taken as AMD (--gpu-vendor); this computer's main card is NVIDIA."), "{l}");
        assert!(l.contains(FLAG_VENDOR_OVERRIDDEN) && l.contains("(invalid)"), "{l}");
        assert_eq!(override_stamp(&f.record()).unwrap(), "TEST: AMD assumed on NVIDIA (GPU_VENDOR_OVERRIDDEN)");
        // an empty value is no override; a bad one is refused, never guessed
        assert!(!VendorFacts::new(None, Some(("  ", "[dev] gpu_vendor"))).overridden());
        let f = VendorFacts::new(Some(Vendor::Intel), Some(("matrox", "[dev] gpu_vendor in config.toml")));
        assert_eq!(f.used, None);
        assert!(f.override_error.as_deref().unwrap().contains("\"matrox\" is not nvidia, amd or intel"), "{f:?}");
        assert_eq!(Vendor::from_key("Intel"), Some(Vendor::Intel));
        assert_eq!(Vendor::from_key("arc"), None);
    }

    #[test]
    fn runtime_flags_name_their_upscaler() {
        assert_eq!(runtime_name("FSR_UNAVAILABLE"), "AMD FSR");
        assert_eq!(runtime_name("XESS_UNAVAILABLE"), "Intel XeSS");
        assert_eq!(runtime_name("DLSS_UNAVAILABLE"), "DLSS");
        // the FSR and XeSS profiles name their own runtimes; DLSS profiles keep theirs
        let src = defs::Source::embedded();
        let rt = |id: &str| layers::get_profile(id, &src).unwrap().data["launch"]["runtime"].clone();
        assert_eq!((rt("revictory")["env"].as_str(), rt("revictory")["flag"].as_str()), (Some("VICTORY_FIDELITYFX_DIR"), Some("FSR_UNAVAILABLE")));
        assert_eq!((rt("victory-xess")["env"].as_str(), rt("victory-xess")["file"].as_str()), (Some("VICTORY_XESS_DIR"), Some("libxess.dll")));
        assert_eq!(rt("victory-xess")["flag"].as_str(), Some("XESS_UNAVAILABLE"));
        assert_eq!(rt("victory-fsr4k")["flag"].as_str(), Some("FSR_UNAVAILABLE"));
        assert_eq!(rt("victory-intel")["env"], rt("victory")["env"], "VIctory-INTEL keeps the DLSS runtime lookup");
    }
}
