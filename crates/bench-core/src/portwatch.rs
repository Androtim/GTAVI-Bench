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
use crate::layers::Mapping;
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
        "2. In Windows Settings, System, Display, set the display resolution to {}x{}.\n3. Start the PortWatch run again.\n\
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
}
