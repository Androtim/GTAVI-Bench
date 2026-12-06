// SPDX-License-Identifier: GPL-3.0-or-later
//! The PortWatch preset's rules, platform independent: which GPU vendor a machine counts as, the
//! check that the game's output can be 3840x2160 before a run, the steps shown when it cannot, the
//! check of the port's internal resolution after it, and the text stamped on the evidence picture.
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
                               The report is flagged {FLAG_VENDOR_OVERRIDDEN} (a warning): such a run is a test of the tool, not a result.", u.name()),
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

/// What a port profile's `[upscaling]` table says: the graphics card makers its source names as
/// supported, and per upscaler (dlss, fsr, xess) the quality modes the tool can ask it for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Upscaling {
    /// The profile has an `[upscaling]` table (generic and unknown ports have none).
    pub known: bool,
    /// nvidia / amd / intel; empty: not stated by the port.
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
        return "upscalers: not known for this port (the tool does not check them)".into();
    }
    // 1.0.16: a build whose resolution and upscaler are compiled in (Arbor-mix's locked releases)
    // gets none from Bench: never "upscalers the tool can set"
    if fixed_by_build(p) {
        return format!("upscaler and resolution: the build's own; Bench sets none{}",
            if u.note.is_empty() { String::new() } else { format!(" ({})", u.note.trim_end_matches('.')) });
    }
    let ups: Vec<String> = u.upscalers.iter().map(|(k, m)| format!("{} ({})", upscaler_name(k), m.iter().map(|x| mode_name(x)).collect::<Vec<_>>().join(", "))).collect();
    let vend: Vec<String> = u.vendors.iter().map(|v| Vendor::from_key(v).map(|x| x.name().to_string()).unwrap_or(v.clone())).collect();
    format!("upscalers the tool can set: {}; graphics cards: {}{}",
        if ups.is_empty() { "none (the game's own upscaling only)".into() } else { ups.join("; ") },
        if vend.is_empty() { "not stated by the port".into() } else { vend.join(", ") },
        if u.note.is_empty() { String::new() } else { format!(" ({})", u.note.trim_end_matches('.')) })
}

/// Before a run whose preset picks the upscaler by graphics card maker (PortWatch): can this
/// layer apply the upscaler and the exact quality mode the row asks for, on this maker's card?
/// Ok(a note) or Err(why not, in plain words). The tool never substitutes another mode.
///
/// `mapping`: [`crate::layers::map_settings`] of the same settings (the upscaler must be set by a
/// switch, not left to the port). A profile without an `[upscaling]` table (generic, unknown) is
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
        return Ok(format!("upscaler: {want} asked for; the tool does not know this port's upscalers, so it cannot check that the port applies it \
                           (settings it cannot set are flagged SETTINGS_UNCONTROLLED)"));
    }
    let layer = format!("This port ({} profile)", p.id);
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
    // the profile says the port has it: the settings must also reach the port through a switch
    let refused: Vec<&String> = mapping.unsupported.iter().filter(|x| x.starts_with("upscaler")).collect();
    if !refused.is_empty() {
        return Err(format!("{layer} cannot apply {want} with these settings: {}. The run was not started.",
            refused.iter().map(|x| x.as_str()).collect::<Vec<_>>().join("; ")));
    }
    // a switch must carry it: on the upscaler itself or on its mode (FSR 4K forks pick FSR by the mode's switch)
    let how: Vec<String> = ["upscaler", "upscaler_mode"].iter().filter_map(|k| mapping.applied.get(*k)).filter(|a| a.as_str() != "none").cloned().collect();
    if how.is_empty() || mapping.uncontrolled.iter().any(|k| k == "upscaler" || k == "upscaler_mode") {
        return Err(format!("{layer} has {want} in its source, but the tool has no switch to set it for this port yet. The run was not started."));
    }
    Ok(format!("upscaler: {want} on the {} card, set by {}", vendor.name(), how.join("; ")))
}

// ---------------------------------------------------------------- closest PortWatch
//
// Owner, 2026-12-04: "allow those builds to run the closest possible setting to portwatch when the
// exact portwatch isn't available ... serve a warning and mention which setting doesn't match".
// When a port cannot apply the PortWatch row exactly, the run uses the closest settings the port
// supports, decided setting by setting in a fixed order (docs/DESIGN.md, "Closest PortWatch"):
//
// 1. console profile, 2. output resolution, 3. upscaler and its mode, 4. frame generation,
// 5. frame generation type, 6. ray tracing, 7. frame cap, 8. window mode. Each step keeps what the
// earlier ones chose; a profile constraint counts against the step that completes it.
//
// - upscaler: the same upscaler at the nearest mode by render scale (Quality 0.667, ties to the
//   sharper mode); else another upscaler at its nearest mode, in the card maker's order (NVIDIA:
//   DLSS, FSR, XeSS; AMD: FSR, XeSS, DLSS; Intel: XeSS, FSR, DLSS; DLSS only on NVIDIA); else DLAA
//   or native AA; else the game's own upscaling, no upscaler, and last the port's own default.
// - output: 3840x2160 when the port sets it, draws it itself (`[upscaling] fixed_output`) or the
//   desktop is 3840x2160, whatever the desktop's size (owner, 2026-12-04: "look as long as internal
//   res is good then i'm good": what counts is the port's internal resolution, not the window);
//   else the desktop's resolution (the tool never changes Windows' display settings); else the
//   largest output the port can set. A port with its output and upscaler built in
//   (`[upscaling] fixed_by_build`) plans neither: its log's internal resolution decides after the run.
// - every other setting: the asked value; else (console profile only) the other profile; else the
//   port's own default (the tool leaves it unset).
//
// Every difference is listed ({setting, asked, used, why}); the run is flagged PORTWATCH_CLOSEST
// and is never ranked or labelled as an exact PortWatch result. A port made for other graphics
// cards, an unknown card and a port that still cannot apply the closest settings stay refused.

/// Report flag: the run used the closest settings, not the exact PortWatch (severity warn).
pub const FLAG_CLOSEST: &str = "PORTWATCH_CLOSEST";
/// The evidence file of a closest run: named so it cannot pass for an exact PortWatch picture.
pub const EVIDENCE_FILE_CLOSEST: &str = "portwatch-closest-evidence.png";
/// The badge next to the preset's name when the settings are not exactly PortWatch.
pub const NOT_EXACT: &str = "Not exact";
/// The preset's name for a closest run.
pub const CLOSEST_LABEL: &str = "PortWatch (closest)";

/// One setting that differs from the PortWatch criteria, in words.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Mismatch {
    /// The abstract setting ("upscaler" covers upscaler and upscaler_mode).
    pub setting: String,
    pub asked: String,
    pub used: String,
    /// The detailed, technical reason: for the report and its HTML details, not the launcher.
    pub why: String,
    /// The same in plain words, a few of them ("this port has no DLSS"): what the launcher shows.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plain: String,
}

impl Mismatch {
    /// "DLSS Quality → FSR Quality", "output 3840x2160 → 2560x1440 (desktop)".
    pub fn short(&self) -> String {
        format!("{}{} \u{2192} {}", setting_prefix(&self.setting), self.asked, self.used)
    }
    /// One line for the launcher: "DLSS Quality → FSR Quality (this port has no DLSS)".
    pub fn line(&self) -> String {
        if self.plain.is_empty() { self.short() } else { format!("{} ({})", self.short(), self.plain) }
    }
    /// The same in plain words, what is used first (owner, 2026-12-05: no arrows, dashes or the
    /// same words twice): "output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)",
    /// "the port's own upscaling instead of DLSS Quality (this port can't set it)". The used
    /// value's "(desktop)" is left to the plain reason; a reason that already says "instead of"
    /// is the whole line.
    pub fn words(&self) -> String {
        if self.plain.contains(" instead of ") {
            return self.plain.clone();
        }
        // "(desktop)" and "(the port's log)" only repeat the reason in brackets after them
        let used = [" (desktop)", " (the port's log)"].iter().find_map(|n| self.used.strip_suffix(n)).filter(|_| !self.plain.is_empty())
            .unwrap_or(self.used.as_str());
        let reason = if self.plain.is_empty() { String::new() } else { format!(" ({})", self.plain.replace(&self.asked, "it")) };
        format!("{}{used} instead of {}{reason}", setting_prefix(&self.setting), self.asked)
    }
}

/// The mismatches in plain words, one sentence: "a; b" ([`Mismatch::words`]).
pub fn words_line(ms: &[Mismatch]) -> String {
    ms.iter().map(|m| m.words()).collect::<Vec<_>>().join("; ")
}

fn setting_prefix(k: &str) -> &'static str {
    match k {
        "output_resolution" => "output ",
        "internal_resolution" => "internal ",
        "console_profile" => "console profile ",
        "framegen" => "frame generation ",
        "framegen_type" => "frame generation type ",
        "ray_tracing" => "ray tracing ",
        "frame_cap_fps" => "frame cap ",
        "window_mode" => "window ",
        "port_switches" => "port switches ",
        _ => "",
    }
}

/// What a PortWatch run applies: the settings, and how they differ from the criteria (none: the
/// exact PortWatch).
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub settings: IndexMap<String, Value>,
    pub mismatches: Vec<Mismatch>,
    /// For the run's events and the plan: what the checks found.
    pub note: String,
    /// The desktop steps to the exact 3840x2160 output, when the output is the mismatch.
    pub desktop_steps: Option<String>,
    /// The one line that says how to run it exactly ("set your desktop to 3840x2160 (...), then run.").
    pub desktop_hint: Option<String>,
}

impl Plan {
    pub fn exact(&self) -> bool {
        self.mismatches.is_empty()
    }
    /// "exact" or "closest" (run.json and the report: `preset.match`).
    pub fn match_word(&self) -> &'static str {
        if self.exact() { "exact" } else { "closest" }
    }
    /// The mismatches in one short line: "DLSS Quality → FSR Quality; output 3840x2160 → 2560x1440 (desktop)".
    pub fn short_line(&self) -> String {
        short_line(&self.mismatches)
    }
    /// The launcher's warning under the preset, one sentence (None for the exact PortWatch):
    /// "Not exact PortWatch: output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440);
    /// the port's own upscaling instead of DLSS Quality (this port can't set it)." The run is
    /// allowed; the "Not exact" badge beside it says how it is marked.
    pub fn warning(&self) -> Option<String> {
        if self.exact() {
            return None;
        }
        Some(format!("Not exact PortWatch: {}.", words_line(&self.mismatches)))
    }
    /// What run.json records under `portwatch` (and the report under `run.preset`).
    pub fn record(&self) -> Value {
        serde_json::json!({"match": self.match_word(), "mismatches": self.mismatches, "settings_used": self.settings})
    }
}

/// The plan of a PortWatch run whose checks found no PortWatch settings for this port and card
/// (an unknown card, a port made for other cards, no usable closest setting): the run goes ahead
/// with the preset's own settings, marked closest, never exact (owner, 2026-12-04: "Yes,
/// warnings"). `why` is the check's reason.
pub fn unmatched_plan(settings: &IndexMap<String, Value>, why: &str) -> Plan {
    let why = why.replace(" The run was not started.", "");
    let m = Mismatch { setting: "portwatch".into(), asked: "PortWatch settings".into(), used: "the preset's own settings".into(),
                       why: why.clone(), plain: "no PortWatch match for this port and card".into() };
    Plan { settings: settings.clone(), mismatches: vec![m], note: format!("PortWatch not matched: {why}; the run uses the preset's own settings"),
           desktop_steps: None, desktop_hint: None }
}

/// The mismatches in one short line.
pub fn short_line(ms: &[Mismatch]) -> String {
    ms.iter().map(|m| m.short()).collect::<Vec<_>>().join("; ")
}

/// The mismatches a report records (`run.preset.mismatches`), for a closest run; None otherwise.
pub fn report_mismatches(rep: &Value) -> Option<Vec<Mismatch>> {
    let p = rep.pointer("/run/preset")?;
    if p.get("match").and_then(|v| v.as_str()) != Some("closest") {
        return None;
    }
    Some(serde_json::from_value(p.get("mismatches").cloned().unwrap_or(Value::Null)).unwrap_or_default())
}

/// What a PortWatch run that was planned exact turned out to differ in, from its own records
/// (mandy run 2026-12-04: planned exact, then DLSS_UNAVAILABLE): the upscaler when the settings
/// asked for a runtime the run did not find (`layer-runtime` event, found false, wanted), and the
/// internal resolution when the port's own log line (`seen`, [`render_seen_in`]) shows another
/// render size than the asked mode gives at 3840x2160 ([`render_check`]), or another mode.
///
/// The captured frame never decides (owner, 2026-12-04: "look as long as internal res is good then
/// i'm good"): it is the game window on the desktop, and every port family keeps its swap chain at
/// the title's 3840x2160 and lets Windows scale it into a smaller window (2026-12-04 runs on a
/// 2560x1440 desktop: "presenting to a window width=3840 height=2160", window 2474x1392). A setting
/// already among `planned` (the closest plan's) is not listed twice. `pw` is run.json `portwatch`.
/// Such a run is never an exact PortWatch result.
pub fn found_after_run(pw: &Value, events: &[Value], planned: &[Mismatch], seen: Option<&RenderSeen>) -> Vec<Mismatch> {
    let mut out: Vec<Mismatch> = vec![];
    let has = |out: &[Mismatch], k: &str| planned.iter().chain(out.iter()).any(|m| m.setting == k);
    let used = pw.get("settings_used");
    for e in events.iter().filter(|e| e.get("event").and_then(|v| v.as_str()) == Some("layer-runtime")) {
        if e["found"] != Value::Bool(false) || e["wanted"] != Value::Bool(true) || has(&out, "upscaler") {
            continue;
        }
        let flag = e["flag"].as_str().unwrap_or("DLSS_UNAVAILABLE");
        let asked = match used.and_then(|u| u.get("upscaler")) {
            Some(u) if !u.is_null() => upscaler_words(Some(u), used.and_then(|u| u.get("upscaler_mode"))),
            _ => runtime_name(flag).to_string(),
        };
        out.push(Mismatch { setting: "upscaler".into(), asked, used: "the port's own upscaling".into(),
            why: format!("{} is unavailable for this port build: {} ({flag})", runtime_name(flag), e["reason"].as_str().unwrap_or("its runtime was not found")),
            plain: format!("{} files are missing for this port", runtime_name(flag)) });
    }
    if let Some(seen) = seen {
        let mode = used.and_then(|u| u.get("upscaler_mode")).and_then(|v| v.as_str()).unwrap_or("");
        if let RenderCheck::Wrong { asked, why } = render_check(seen, mode) {
            if !has(&out, "internal_resolution") {
                let plain = format!("the port rendered at {} instead of {asked}", seen.render_words());
                out.push(Mismatch { setting: "internal_resolution".into(), asked, used: format!("{} (the port's log)", seen.render_words()), why, plain });
            }
        }
    }
    out
}

/// What the port's own log says it rendered: the upscaler's input (internal) size, its output
/// size and mode when the line has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderSeen {
    pub render: (u32, u32),
    pub output: Option<(u32, u32)>,
    /// As the port names it ("quality", "ultra performance", "DLAA").
    pub mode: Option<String>,
}

impl RenderSeen {
    pub fn render_words(&self) -> String {
        format!("{}x{}", self.render.0, self.render.1)
    }
}

/// The profile's `[portwatch] render_log`: regular expressions for the port's log line that names
/// its internal resolution, with the named groups `rw`, `rh` (render size) and optionally `ow`,
/// `oh` (output size) and `mode`. A pattern that does not compile is skipped.
pub fn render_patterns(p: &Profile) -> Vec<regex::Regex> {
    let v = p.data.get("portwatch").and_then(|t| t.get("render_log"));
    let list: Vec<&str> = match v {
        Some(Value::String(s)) => vec![s.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str()).collect(),
        _ => vec![],
    };
    list.into_iter().filter_map(|r| regex::Regex::new(r).ok()).collect()
}

/// The last line of `text` any pattern matches (the port's current sizes); terminal colour codes
/// are ignored.
pub fn render_from_text(patterns: &[regex::Regex], text: &str) -> Option<RenderSeen> {
    let n = |c: &regex::Captures, k: &str| c.name(k).and_then(|m| m.as_str().parse::<u32>().ok());
    let mut last = None;
    for line in text.lines() {
        if !line.contains('=') {
            continue;
        }
        let plain: std::borrow::Cow<str> = if line.contains('\x1b') { strip_ansi(line).into() } else { line.into() };
        for re in patterns {
            if let Some(c) = re.captures(&plain) {
                if let (Some(rw), Some(rh)) = (n(&c, "rw"), n(&c, "rh")) {
                    let output = match (n(&c, "ow"), n(&c, "oh")) { (Some(w), Some(h)) => Some((w, h)), _ => None };
                    last = Some(RenderSeen { render: (rw, rh), output, mode: c.name("mode").map(|m| m.as_str().to_string()) });
                    break;
                }
            }
        }
    }
    last
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(ch) = it.next() {
        if ch == '\x1b' && it.peek() == Some(&'[') {
            for c in it.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// The port's internal resolution from its logs in the run folder (play-log.log, then
/// stdout.txt), by the profile's `[portwatch] render_log`; None: no pattern, or no line found.
pub fn render_seen_in(p: &Profile, folder: &std::path::Path) -> Option<RenderSeen> {
    let patterns = render_patterns(p);
    if patterns.is_empty() {
        return None;
    }
    ["play-log.log", "stdout.txt"].iter().find_map(|f| {
        let bytes = std::fs::read(folder.join(f)).ok()?;
        render_from_text(&patterns, &String::from_utf8_lossy(&bytes))
    })
}

/// The internal resolution an upscaler mode gives at the 3840x2160 output (Quality: 2560x1440).
pub fn expected_render(mode: &str) -> Option<(u32, u32)> {
    let s = mode_scale(mode)?;
    Some(((REQUIRED.0 as f64 * s).round() as u32, (REQUIRED.1 as f64 * s).round() as u32))
}

/// A mode as a setting value: "ultra performance" and "Ultra_Performance" are "ultraperformance".
fn mode_key(m: &str) -> String {
    m.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

/// How a logged internal resolution compares with the asked mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderCheck {
    /// The render size the mode gives at 3840x2160 (within 2 pixels: rounding), and the same mode.
    Right,
    /// No mode the tool knows the ratio of (the port's default, DLAA is 1:1 and is known).
    Unknown,
    /// `asked`: the expected internal size in words.
    Wrong { asked: String, why: String },
}

/// Check a logged internal resolution against the asked mode (`upscaler_mode`).
pub fn render_check(seen: &RenderSeen, mode: &str) -> RenderCheck {
    let Some(want) = expected_render(mode) else { return RenderCheck::Unknown };
    let asked = format!("{}x{}", want.0, want.1);
    if let Some(m) = seen.mode.as_deref().map(mode_key).filter(|m| mode_scale(m).is_some()) {
        if m != mode_key(mode) {
            return RenderCheck::Wrong { asked, why: format!("the port's log shows the {} mode, not {}", mode_name(&m), mode_name(mode)) };
        }
    }
    let close = |a: u32, b: u32| a.abs_diff(b) <= 2;
    if close(seen.render.0, want.0) && close(seen.render.1, want.1) {
        return RenderCheck::Right;
    }
    let out = seen.output.map(|(w, h)| format!(" for a {w}x{h} output")).unwrap_or_default();
    RenderCheck::Wrong { asked: asked.clone(), why: format!("the port's log shows an internal resolution of {}{out}; {} at 3840x2160 is {asked}",
        seen.render_words(), mode_name(mode)) }
}

/// The run's resolutions in words: "internal 2560x1440 → output 3840x2160 (from the port's log),
/// shown in a 2458x1353 window"; without a log line "internal resolution not confirmed (no log
/// line)". `window`: the captured frame's size.
pub fn resolution_words(seen: Option<&RenderSeen>, window: Option<(u32, u32)>) -> String {
    let shown = window.map(|(w, h)| format!(", shown in a {w}x{h} window")).unwrap_or_default();
    match seen {
        Some(r) => {
            let out = r.output.map(|(w, h)| format!(" \u{2192} output {w}x{h}")).unwrap_or_default();
            format!("internal {}{out} (from the port's log){shown}", r.render_words())
        }
        None => format!("internal resolution not confirmed (no log line){shown}"),
    }
}

/// The result's warning for a run found not exact after it ran ([`found_after_run`]).
pub fn after_run_warning(ms: &[Mismatch]) -> String {
    format!("This run was not exact PortWatch: {}. Its result is marked not exact.", words_line(ms))
}

/// The badge's hover text: every mismatch on its own line.
pub fn badge_title(ms: &[Mismatch]) -> String {
    let mut t = "The settings don't exactly match PortWatch:".to_string();
    for m in ms {
        t.push_str(&format!("\n{}", m.words()));
    }
    t
}

/// Render scale of an upscaler mode (per axis).
fn mode_scale(m: &str) -> Option<f64> {
    Some(match m {
        "dlaa" | "native" => 1.0,
        "ultraquality" => 1.0 / 1.3,
        "quality" => 2.0 / 3.0,
        "balanced" => 0.58,
        "performance" => 0.5,
        "ultraperformance" => 1.0 / 3.0,
        _ => return None,
    })
}

/// A port's upscaling modes (not DLAA or native), nearest to `target`'s render scale first (a tie
/// goes to the sharper mode).
fn nearest_modes(modes: &[String], target: &str) -> Vec<String> {
    let t = mode_scale(target).unwrap_or(2.0 / 3.0);
    let mut v: Vec<(f64, f64, String)> = modes.iter().filter(|m| !matches!(m.as_str(), "dlaa" | "native"))
        .filter_map(|m| mode_scale(m).map(|s| ((s - t).abs(), -s, m.clone()))).collect();
    v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.partial_cmp(&b.1).unwrap()));
    v.into_iter().map(|x| x.2).collect()
}

/// The upscalers in the card maker's order of preference.
fn vendor_order(v: Vendor) -> [&'static str; 3] {
    match v {
        Vendor::Nvidia => ["dlss", "fsr", "xess"],
        Vendor::Amd => ["fsr", "xess", "dlss"],
        Vendor::Intel => ["xess", "fsr", "dlss"],
    }
}

/// The upscaler (and mode) as the warning names it; None (unset): the port's own.
fn upscaler_words(u: Option<&Value>, m: Option<&Value>) -> String {
    match u.and_then(|v| v.as_str()) {
        None => "the port's own upscaling".into(),
        Some("title") => "the game's own upscaling".into(),
        Some("none") => "no upscaler".into(),
        Some(up) => match m.and_then(|v| v.as_str()) {
            Some("dlaa") if up == "dlss" => "DLAA".into(),
            Some(mode) => format!("{} {}", upscaler_name(up), mode_name(mode)),
            None => upscaler_name(up),
        },
    }
}

fn value_words(k: &str, v: Option<&Value>) -> String {
    match v {
        None => "the port's own default".into(),
        Some(v) => {
            let s = crate::pyfmt::py_str(v);
            match (k, s.as_str()) {
                ("frame_cap_fps", "0") => "uncapped".into(),
                ("console_profile", "series-x") => "Series X".into(),
                ("console_profile", "series-s") => "Series S".into(),
                _ => s,
            }
        }
    }
}

/// The problems of `s` that a step deciding `group` must solve: profile constraints and refused
/// mapping values whose settings are all decided (`decided`, `group` included) and include one
/// of `group`'s.
fn step_problems(p: &Profile, s: &IndexMap<String, Value>, group: &[&str], decided: &[&str]) -> Vec<String> {
    let cons = crate::layers::constraint_violations(p, s);
    let mut out = vec![];
    let relevant = |keys: &[String]| keys.iter().any(|k| group.contains(&k.as_str())) && keys.iter().all(|k| decided.contains(&k.as_str()) || !s.contains_key(k));
    for (keys, msg) in &cons {
        if relevant(keys) {
            out.push(msg.clone());
        }
    }
    for u in crate::layers::map_settings(p, s).unsupported {
        if cons.iter().any(|(_, m)| *m == u) {
            continue;
        }
        let key = u.split('=').next().unwrap_or("").to_string();
        if relevant(&[key]) {
            out.push(u);
        }
    }
    out
}

/// The port draws a 3840x2160 output by itself with these settings (`[upscaling] fixed_output`,
/// optionally only when `fixed_output_when` matches).
pub fn fixed_4k(p: &Profile, s: &IndexMap<String, Value>) -> bool {
    let Some(t) = p.data.get("upscaling") else { return false };
    t.get("fixed_output").and_then(|v| v.as_str()) == Some("3840x2160") && crate::layers::settings_match(t.get("fixed_output_when"), s)
}

/// The port plays an output and upscaler built into it, which Bench cannot set and which do not
/// follow the desktop (`[upscaling] fixed_by_build`: Arbor-mix's locked releases). For PortWatch,
/// whether such a run is exact is decided after the run by the internal resolution in the port's
/// log ([`found_after_run`]), never by the desktop's size (owner, 2026-12-04: "look as long as
/// internal res is good then i'm good").
pub fn fixed_by_build(p: &Profile) -> bool {
    p.data.pointer("/upscaling/fixed_by_build").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// The run's warning for such a port on PortWatch, known before it starts.
pub fn fixed_by_build_warning() -> String {
    format!("PortWatch is decided after the run: this port plays its own built-in resolution and upscaler, which Bench can't set, so the run \
             counts as exact only if the port's log shows the {}x{} internal resolution of DLSS Quality at {}x{}.",
            REQUIRED.0 * 2 / 3, REQUIRED.1 * 2 / 3, REQUIRED.0, REQUIRED.1)
}

/// What the tool can tell before the launch beyond the profile (mandy run 2026-12-04).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlanFacts {
    /// The profile's `[launch.runtime]` was not found for this port build: (its flag, why). Settings
    /// that ask for it (`wanted_when`: DLSS on Leonida and VIctory) are not planned: the port would
    /// run without it (DLSS_UNAVAILABLE).
    pub runtime_missing: Option<(String, String)>,
}

impl PlanFacts {
    /// From [`crate::layers::find_runtime`] for the port's exe (None: the profile has no runtime).
    pub fn from_lookup(rt: Option<&crate::layers::RuntimeLookup>) -> PlanFacts {
        PlanFacts { runtime_missing: rt.filter(|r| r.dir.is_none()).map(|r| (r.flag.clone(), r.reason.clone().unwrap_or_default())) }
    }
}

/// [`plan_with`] without facts about the port build (no runtime known missing).
pub fn plan(p: &Profile, wanted: &IndexMap<String, Value>, vendor: Vendor, desktop: (Option<u32>, Option<u32>)) -> Result<Plan, String> {
    plan_with(p, wanted, vendor, desktop, &PlanFacts::default())
}

/// The settings a PortWatch run applies on this port and card: the exact row when the port can
/// apply it (the same checks as before: [`upscaler_check`], [`output_check`], no refused value,
/// and the runtime the settings need is there), else the closest settings with every difference
/// listed. Err only for what no setting can fix: a port made for other graphics cards, or one that
/// still refuses the closest settings.
///
/// The output is exact on a 3840x2160 desktop, for a port that draws 3840x2160 itself
/// (`fixed_output`), and for a port told 3840x2160, whatever the desktop's size: what counts is the
/// port's internal resolution (owner, 2026-12-04: "look as long as internal res is good then i'm
/// good"). Every port family keeps its swap chain at the title's 3840x2160 in a smaller window and
/// Windows scales the picture (2026-12-04 runs on a 2560x1440 desktop: "presenting to a window
/// width=3840 height=2160", DLSS render=[2560, 1440] output=[3840, 2160], window 2474x1392); the
/// internal resolution is read from the port's log after the run ([`found_after_run`]).
pub fn plan_with(p: &Profile, wanted: &IndexMap<String, Value>, vendor: Vendor, desktop: (Option<u32>, Option<u32>), facts: &PlanFacts) -> Result<Plan, String> {
    use crate::layers::map_settings;
    let mapping = map_settings(p, wanted);
    let up = upscaler_check(p, &mapping, wanted, vendor);
    let out = output_check(desktop, layer_sets_resolution(&mapping) || fixed_4k(p, wanted), Some(vendor));
    // settings that need a runtime this build does not have (DLSS without its files)
    let blocked = |s: &IndexMap<String, Value>| facts.runtime_missing.is_some() && crate::layers::runtime_wanted(p, s);
    let out4k = |s: &IndexMap<String, Value>| desktop == (Some(REQUIRED.0), Some(REQUIRED.1)) || fixed_4k(p, s)
        || layer_sets_resolution(&map_settings(p, s));
    let built_in = fixed_by_build(p);
    if let (Ok(upn), true, true, false, false) = (&up, out4k(wanted), mapping.unsupported.is_empty(), blocked(wanted), built_in) {
        let output = match out {
            OutputCheck::LayerSets(n) => n,
            _ if desktop == (Some(REQUIRED.0), Some(REQUIRED.1)) => format!("the Windows desktop is 3840x2160 ({} graphics card)", vendor.name()),
            _ => format!("the port draws a 3840x2160 output itself ({} graphics card)", vendor.name()),
        };
        return Ok(Plan { settings: wanted.clone(), mismatches: vec![], note: format!("PortWatch: {output}; {upn}"), desktop_steps: None, desktop_hint: None });
    }
    let u = upscaling(p);
    // a port made for other graphics cards: no setting changes that
    if u.known && !u.vendors.is_empty() && !u.vendors.iter().any(|v| v == vendor.key()) {
        if let Err(e) = &up {
            if e.contains("needs an NVIDIA GPU") || e.contains("is made for") {
                return Err(e.clone());
            }
        }
        let named: Vec<String> = u.vendors.iter().filter_map(|v| Vendor::from_key(v).map(|x| x.name().to_string())).collect();
        return Err(format!("This port ({} profile) is made for {} graphics cards (per its source), and this computer's main graphics card is {}. \
                            The run was not started.", p.id, words(&named), vendor.name()));
    }
    let groups: [&'static [&'static str]; 8] = [&["console_profile"], &["output_resolution"], &["upscaler", "upscaler_mode"], &["framegen"], &["framegen_type"],
                                &["ray_tracing"], &["frame_cap_fps"], &["window_mode"]];
    let desk4k = desktop == (Some(REQUIRED.0), Some(REQUIRED.1));
    let desk = match desktop {
        (Some(w), Some(h)) => Some(format!("{w}x{h}")),
        _ => None,
    };
    let mut cur = wanted.clone();
    let mut decided: Vec<&str> = vec![];
    let mut mismatches = vec![];
    let mut desktop_steps = None;
    let mut desktop_hint = None;
    for group in groups {
        if !group.iter().any(|k| wanted.contains_key(*k)) {
            continue;
        }
        decided.extend_from_slice(group);
        let key = group[0];
        // the build's own output and upscaler: nothing to plan, its log decides after the run
        if built_in && (key == "output_resolution" || key == "upscaler") {
            continue;
        }
        let supported = group.iter().any(|k| p.supports_setting(k));
        // a candidate: values for the group's keys (None: leave the key unset, the port's default)
        type Cand = Vec<(&'static str, Option<Value>)>;
        let with = |c: &Cand| {
            let mut s = cur.clone();
            for (k, v) in c {
                match v {
                    Some(v) => { s.insert(k.to_string(), v.clone()); }
                    None => { s.shift_remove(*k); }
                }
            }
            s
        };
        let asked_problems = step_problems(p, &cur, group, &decided);
        match key {
            "output_resolution" => {
                if out4k(&cur) && asked_problems.is_empty() {
                    continue;
                }
                let mut cands: Vec<(String, String)> = vec![];
                if let Some(d) = desk.as_ref().filter(|d| crate::layers::parse_value(key, &json_str(d)).is_ok()) {
                    cands.push((d.clone(), format!("{d} (desktop)")));
                }
                if supported {
                    for r in ["2560x1440", "1920x1080"] {
                        if !cands.iter().any(|c| c.0 == r) {
                            cands.push((r.to_string(), r.to_string()));
                        }
                    }
                }
                // a port told 3840x2160 is exact above, whatever the desktop: only a port that can't be
                // told comes here, or one whose other settings refuse it (then `asked_problems` says why)
                let why_desktop = format!("the Windows desktop is {}, and this port draws at the desktop's size (it can't set the resolution); \
                             GTAVI-Bench never changes Windows' display settings", desk.clone().unwrap_or_else(|| "an unknown size".into()));
                let why = if !asked_problems.is_empty() { asked_problems.join("; ") } else { why_desktop };
                let mut chosen = None;
                if !supported {
                    // the port can't set it: it draws at the desktop's size, whatever the value says
                    chosen = Some(cands.first().cloned().unwrap_or_else(|| (crate::pyfmt::py_str(&cur[key]),
                        format!("{} (desktop)", desk.clone().unwrap_or_else(|| "the desktop's size, unknown".into())))));
                } else {
                    for (v, words) in &cands {
                        let s = with(&vec![(key, Some(json_str(v)))]);
                        if step_problems(p, &s, group, &decided).is_empty() {
                            chosen = Some((v.clone(), if desk.as_deref() == Some(v.as_str()) { words.clone() } else { format!("{words} (the largest output the port can set)") }));
                            break;
                        }
                    }
                }
                match chosen {
                    Some((v, words)) => {
                        cur.insert(key.into(), json_str(&v));
                        let plain = if asked_problems.is_empty() {
                            format!("your desktop is {}", desk.clone().unwrap_or_else(|| "unknown".into()))
                        } else {
                            "this port can't set that output".to_string()
                        };
                        mismatches.push(Mismatch { setting: key.into(), asked: format!("{}x{}", REQUIRED.0, REQUIRED.1), used: words, why, plain });
                        if !desk4k {
                            desktop_steps = Some(desktop_steps_text(desktop, Some(vendor), "Click Run"));
                            desktop_hint = Some(desktop_hint_text(desktop, Some(vendor)));
                        }
                    }
                    None => return Err(format!("This port can't run PortWatch even with the closest settings: no output resolution it can set ({}). \
                                                The run was not started.", asked_problems.join("; "))),
                }
            }
            "upscaler" => {
                if !u.known {
                    continue; // generic and unknown ports: not checked, as before (SETTINGS_UNCONTROLLED)
                }
                let want_u = s(cur.get("upscaler")).to_string();
                let want_m = s(cur.get("upscaler_mode")).to_string();
                let accept = |c: &Cand| -> bool {
                    let st = with(c);
                    if !step_problems(p, &st, group, &decided).is_empty() || blocked(&st) {
                        return false;
                    }
                    let m = map_settings(p, &st);
                    let uncontrolled = m.uncontrolled.iter().any(|k| k == "upscaler" || k == "upscaler_mode");
                    match st.get("upscaler").and_then(|v| v.as_str()) {
                        None => true,
                        Some("title" | "none") => p.supports_setting("upscaler") && !uncontrolled,
                        Some(up) => {
                            let carried = ["upscaler", "upscaler_mode"].iter().filter_map(|k| m.applied.get(*k)).any(|a| a != "none");
                            (up != "dlss" || vendor == Vendor::Nvidia) && carried && !uncontrolled
                        }
                    }
                };
                let exact: Cand = vec![("upscaler", Some(json_str(&want_u))), ("upscaler_mode", Some(json_str(&want_m)))];
                let in_table = |up: &str, m: &str| u.upscalers.get(up).is_some_and(|ms| ms.iter().any(|x| x == m));
                if (!UPSCALERS.iter().any(|x| x.0 == want_u) || in_table(&want_u, &want_m)) && accept(&exact) {
                    continue;
                }
                let mut cands: Vec<Cand> = vec![];
                let mut order: Vec<&str> = vec![];
                if let Some(x) = UPSCALERS.iter().find(|x| x.0 == want_u) {
                    order.push(x.0);
                }
                for x in vendor_order(vendor) {
                    if !order.contains(&x) {
                        order.push(x);
                    }
                }
                let pair = |up: &str, m: &str| -> Cand { vec![("upscaler", Some(json_str(up))), ("upscaler_mode", Some(json_str(m)))] };
                for up in &order {
                    for m in nearest_modes(u.upscalers.get(*up).map(|v| v.as_slice()).unwrap_or(&[]), &want_m) {
                        cands.push(pair(up, &m));
                    }
                }
                for aa in ["dlaa", "native"] {
                    for up in &order {
                        if in_table(up, aa) {
                            cands.push(pair(up, aa));
                        }
                    }
                }
                cands.push(pair("title", &want_m));
                cands.push(pair("none", &want_m));
                cands.push(vec![("upscaler", None), ("upscaler_mode", None)]);
                let chosen = cands.into_iter().filter(|c| c.as_slice() != exact.as_slice()).find(|c| accept(c)).expect("the port's own default is always accepted");
                let runtime_hit = facts.runtime_missing.is_some() && blocked(&with(&exact));
                let why = match &facts.runtime_missing {
                    Some((flag, reason)) if runtime_hit => format!("{} is unavailable for this port build: {reason} ({flag})", runtime_name(flag)),
                    _ => upscaler_why(&u, &want_u, &want_m, vendor, &asked_problems),
                };
                let asked = upscaler_words(cur.get("upscaler"), cur.get("upscaler_mode"));
                cur = with(&chosen);
                let plain = match &facts.runtime_missing {
                    Some((flag, _)) if runtime_hit => format!("{} files are missing for this port", runtime_name(flag)),
                    _ => upscaler_plain(&u, &want_u, &want_m, vendor),
                };
                mismatches.push(Mismatch { setting: "upscaler".into(), asked, used: upscaler_words(cur.get("upscaler"), cur.get("upscaler_mode")), why, plain });
            }
            _ => {
                if !supported || asked_problems.is_empty() {
                    continue; // not settable: left to the port and flagged SETTINGS_UNCONTROLLED, as before
                }
                let mut cands: Vec<Cand> = vec![];
                if key == "console_profile" {
                    for v in ["series-x", "series-s"].iter().filter(|v| Some(**v) != cur.get(key).and_then(|x| x.as_str())) {
                        cands.push(vec![(key, Some(json_str(v)))]);
                    }
                }
                cands.push(vec![(key, None)]);
                let chosen = cands.into_iter().find(|c| step_problems(p, &with(c), group, &decided).is_empty()).unwrap_or_else(|| vec![(key, None)]);
                let asked = value_words(key, cur.get(key));
                cur = with(&chosen);
                let used = match cur.get(key) {
                    None if key == "framegen" => "the port's default (frame generation may be on)".to_string(),
                    v => value_words(key, v),
                };
                mismatches.push(Mismatch { setting: key.into(), asked, used, why: format!("the port can't set it ({})", asked_problems.join("; ")),
                                           plain: "this port can't set it".into() });
            }
        }
    }
    let left = map_settings(p, &cur).unsupported;
    if !left.is_empty() {
        return Err(format!("This port can't run PortWatch even with the closest settings: {}. The run was not started.", left.join("; ")));
    }
    let note = if mismatches.is_empty() && built_in {
        "PortWatch: the port plays its own built-in output and upscaler (Bench can set neither); its internal resolution is checked in its log after the run".to_string()
    } else if mismatches.is_empty() {
        "PortWatch: the port applies every setting".to_string()
    } else {
        format!("{CLOSEST_LABEL}: {}", short_line(&mismatches))
    };
    Ok(Plan { settings: cur, mismatches, note, desktop_steps, desktop_hint })
}

fn desktop_steps_text(desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>, start: &str) -> String {
    desktop_steps(desktop, vendor, start)
}

fn json_str(s: &str) -> Value {
    Value::String(s.to_string())
}

/// Why the asked upscaler and mode were not used, in words.
fn upscaler_why(u: &Upscaling, up: &str, mode: &str, vendor: Vendor, problems: &[String]) -> String {
    let (un, mn) = (upscaler_name(up), mode_name(mode));
    match u.upscalers.get(up) {
        None if UPSCALERS.iter().any(|x| x.0 == up) => format!("this port has no {un} the tool can set"),
        Some(ms) if !ms.iter().any(|m| m == mode) => format!("this port's {un} has {}, not {mn}", words(&ms.iter().map(|m| mode_name(m)).collect::<Vec<_>>())),
        _ if up == "dlss" && vendor != Vendor::Nvidia => format!("DLSS needs an NVIDIA graphics card, and this computer's main graphics card is {}", vendor.name()),
        _ if !problems.is_empty() => problems.join("; "),
        _ => format!("the tool has no switch to set {un} {mn} on this port"),
    }
}

/// The same reason in plain words, for the launcher.
fn upscaler_plain(u: &Upscaling, up: &str, mode: &str, vendor: Vendor) -> String {
    let (un, mn) = (upscaler_name(up), mode_name(mode));
    match u.upscalers.get(up) {
        None if UPSCALERS.iter().any(|x| x.0 == up) => format!("this port has no {un}"),
        Some(ms) if !ms.iter().any(|m| m == mode) => format!("this port's {un} has no {mn}"),
        _ if up == "dlss" && vendor != Vendor::Nvidia => "DLSS needs an NVIDIA card".to_string(),
        _ => format!("this port can't set {un} {mn}"),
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

/// Whether the port is told the output resolution by a channel it applies (menu, set, env or
/// cli): the setting is mapped, not left at the port's own default and not unsupported.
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
    /// The desktop is not 3840x2160, but the port is told to draw 3840x2160 (Windows scales it
    /// into a smaller window): its internal resolution is read from its log after the run. The
    /// text is a note for the run.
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
            "the Windows desktop is {have}; the port is told to draw {}x{} (shown scaled in a smaller window), and its internal resolution is checked in its log after the run",
            REQUIRED.0, REQUIRED.1));
    }
    OutputCheck::Block(block_message(&have, desktop, vendor))
}

fn block_message(have: &str, desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>) -> String {
    let mut m = format!(
        "PortWatch needs the game to draw a {}x{} output, and it cannot here: the Windows desktop is {have}, and this port draws at the \
         desktop's size (its settings cannot set the resolution). The run was not started. GTAVI-Bench never changes Windows' display \
         settings, so please do this yourself:\n", REQUIRED.0, REQUIRED.1);
    m.push_str(&desktop_steps(desktop, vendor, "Start the PortWatch run again"));
    m
}

/// Before Run (the launcher's line under the preset, Run greyed out): the desktop is not 3840x2160
/// and the port cannot set the resolution, with the same steps as the refusal.
pub fn desktop_needed_message(desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>) -> String {
    let have = match desktop {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "an unknown size".to_string(),
    };
    format!(
        "PortWatch needs a {}x{} desktop: the Windows desktop is {have}, and this port draws at the desktop's size (its settings \
         cannot set the resolution). GTAVI-Bench never changes Windows' display settings; to run PortWatch:\n{}",
        REQUIRED.0, REQUIRED.1, desktop_steps(desktop, vendor, "Click Run"))
}

/// The one line to the exact run: "set your desktop to 3840x2160 (NVIDIA DSR 2.25x, then Windows
/// display settings), then run."
fn desktop_hint_text(desktop: (Option<u32>, Option<u32>), vendor: Option<Vendor>) -> String {
    let how = match vendor {
        Some(Vendor::Nvidia) => match desktop {
            (Some(2560), Some(1440)) => "NVIDIA DSR 2.25x, then Windows display settings",
            (Some(1920), Some(1080)) => "NVIDIA DSR 4.00x, then Windows display settings",
            _ => "NVIDIA DSR, then Windows display settings",
        },
        Some(Vendor::Amd) => "AMD Virtual Super Resolution, then Windows display settings",
        _ => "a 3840x2160 screen or your graphics driver's supersampling, then Windows display settings",
    };
    format!("set your desktop to {}x{} ({how}), then run.", REQUIRED.0, REQUIRED.1)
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
        "" => return "the port's own upscaling".into(),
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
    fn settings_a_port_cannot_apply_are_skipped_and_the_rest_kept() {
        // owner, 2026-12-04, "Yes, warnings": a value no rule offers and a forbidden one are left to
        // the port's default; everything else is kept, and what is left maps without a refusal
        let p = layers::get_profile("victory-env", &defs::Source::embedded()).unwrap();
        let mut s = layers::resolve_for(&load(), &IndexMap::new(), Some("amd")).settings;
        s.insert("ray_tracing".into(), json!("hardware"));
        assert!(layers::map_settings(&p, &s).unsupported.len() >= 2, "{:?}", layers::map_settings(&p, &s).unsupported);
        let (kept, skipped) = layers::drop_unsupported(&p, &s);
        assert!(layers::map_settings(&p, &kept).unsupported.is_empty(), "{:?}", layers::map_settings(&p, &kept).unsupported);
        assert!(!kept.contains_key("ray_tracing") && !kept.contains_key("upscaler"), "{kept:?}");
        assert!(skipped.iter().any(|m| m.starts_with("upscaler=fsr")), "{skipped:?}");
        assert!(skipped.iter().any(|m| m.contains("hardware ray tracing is not exposed")), "{skipped:?}");
        assert!(kept.contains_key("output_resolution") && kept.contains_key("console_profile"), "the rest is kept: {kept:?}");
        // nothing to skip: unchanged
        let ok = layers::resolve_for(&load(), &IndexMap::new(), Some("nvidia")).settings;
        let p = layers::get_profile("victory", &defs::Source::embedded()).unwrap();
        assert_eq!(layers::drop_unsupported(&p, &ok), (ok.clone(), vec![]));
        // Series S at 2560x1440: the resolution is left to the port (its 1920x1080), never the console
        // profile dropped, which would leave the resolution and the upscaler with no rule to map them
        let mut s_1440 = ok.clone();
        s_1440.insert("console_profile".into(), json!("series-s"));
        s_1440.insert("output_resolution".into(), json!("2560x1440"));
        let (kept, skipped) = layers::drop_unsupported(&p, &s_1440);
        assert_eq!(skipped, vec!["the Series S profile's picture is 1920x1080".to_string()]);
        assert!(kept["output_resolution"] == json!("1920x1080") && kept["console_profile"] == json!("series-s"), "{kept:?}");
        assert!(layers::map_settings(&p, &kept).unsupported.is_empty(), "{:?}", layers::map_settings(&p, &kept).unsupported);
    }

    #[test]
    fn no_portwatch_match_runs_the_preset_settings_marked_closest() {
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some("nvidia")).settings;
        let plan = unmatched_plan(&s, "This port is made for AMD graphics cards. The run was not started.");
        assert!(!plan.exact() && plan.match_word() == "closest");
        assert_eq!(plan.settings, s);
        assert_eq!(plan.mismatches[0].why, "This port is made for AMD graphics cards.");
        assert!(plan.warning().unwrap().contains("the preset's own settings"), "{:?}", plan.warning());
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
            OutputCheck::LayerSets(n) => assert!(n.contains("2560x1440") && n.contains("internal resolution"), "{n}"),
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
        m.unsupported.push("output_resolution=3840x2160: not offered by the x port".into());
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
                assert!(e.starts_with(&format!("This port ({id} profile): DLSS only, needs an NVIDIA GPU.")), "{e}");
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
            assert!(e.starts_with(&format!("This port ({id} profile) has no FSR upscaler (it has DLSS)")), "{e}");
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
        assert!(refused("jaxe", Vendor::Amd).starts_with("This port (jaxe profile): DLSS only, needs an NVIDIA GPU."));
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
        // the profile says it has it, nothing refuses it, but no switch reaches the port
        let mut m = m.clone();
        m.unsupported.retain(|x| !x.starts_with("upscaler"));
        m.applied.shift_remove("upscaler");
        m.applied.shift_remove("upscaler_mode");
        let e = upscaler_check(&p, &m, &s, Vendor::Amd).unwrap_err();
        assert!(e.contains("the tool has no switch to set it for this port yet"), "{e}");
    }

    // ---- closest PortWatch (owner, 2026-12-04): the run goes on with the closest settings

    const K4: (Option<u32>, Option<u32>) = (Some(3840), Some(2160));
    const QHD: (Option<u32>, Option<u32>) = (Some(2560), Some(1440));

    fn wanted(v: Vendor) -> IndexMap<String, Value> {
        layers::resolve_for(&load(), &IndexMap::new(), Some(v.key())).settings
    }
    fn closest(p: &Profile, v: Vendor, desktop: (Option<u32>, Option<u32>)) -> Plan {
        let plan = plan(p, &wanted(v), v, desktop).unwrap_or_else(|e| panic!("{}: refused: {e}", p.id));
        assert!(!plan.exact(), "{}: exact: {plan:?}", p.id);
        // never silently: every mismatch is listed, in the warning too
        let w = plan.warning().unwrap();
        for m in &plan.mismatches {
            assert!(!m.plain.is_empty() && w.contains(&m.words()) && !w.contains(&m.why), "{w}");
        }
        // one sentence in plain words: no line breaks, dashes or arrows (owner, 2026-12-05)
        assert!(!w.contains('\n') && !w.contains("- ") && !w.contains('\u{2192}') && w.ends_with('.'), "{w}");
        plan
    }
    fn profile(id: &str) -> Profile {
        layers::get_profile(id, &defs::Source::embedded()).unwrap()
    }

    #[test]
    fn the_exact_portwatch_is_unchanged() {
        // our port on an NVIDIA card with a 4K desktop: DLSS Quality at 3840x2160, nothing listed
        let p = profile("victory");
        let plan = plan(&p, &wanted(Vendor::Nvidia), Vendor::Nvidia, K4).unwrap();
        assert!(plan.exact() && plan.mismatches.is_empty() && plan.warning().is_none(), "{plan:?}");
        assert_eq!(plan.settings, wanted(Vendor::Nvidia), "the preset's settings, untouched");
        assert_eq!(plan.match_word(), "exact");
        assert_eq!(plan.record()["match"], "exact");
        // a 4K desktop and a port that cannot set the resolution, and the FSR ports on AMD: exact too
        assert!(plan_ok(&profile("generic"), Vendor::Nvidia, K4).exact());
        for id in ["revictory", "victory-fsr4k"] {
            assert!(plan_ok(&profile(id), Vendor::Amd, K4).exact(), "{id}");
        }
        assert_eq!(report_mismatches(&json!({"run": {"preset": {"id": "portwatch"}}})), None);
    }
    fn plan_ok(p: &Profile, v: Vendor, d: (Option<u32>, Option<u32>)) -> Plan {
        plan(p, &wanted(v), v, d).unwrap_or_else(|e| panic!("{}: {e}", p.id))
    }

    #[test]
    fn an_fsr_only_port_on_an_nvidia_card_runs_fsr_quality() {
        // ReVIctory-like: FSR only. DLSS Quality -> FSR Quality (the same mode: render scale 0.667)
        let plan = closest(&profile("revictory"), Vendor::Nvidia, K4);
        assert_eq!(plan.mismatches.len(), 1, "{plan:?}");
        let m = &plan.mismatches[0];
        assert_eq!((m.setting.as_str(), m.asked.as_str(), m.used.as_str()), ("upscaler", "DLSS Quality", "FSR Quality"));
        assert_eq!((plan.settings["upscaler"].as_str(), plan.settings["upscaler_mode"].as_str()), (Some("fsr"), Some("quality")));
        assert_eq!(plan.settings["output_resolution"], "3840x2160");
        assert_eq!(plan.warning().unwrap(), "Not exact PortWatch: FSR Quality instead of DLSS Quality (this port has no DLSS).");
        assert_eq!(plan.record()["match"], "closest");
        assert_eq!(plan.record()["mismatches"][0]["used"], "FSR Quality");
        assert_eq!(plan.record()["settings_used"]["upscaler"], "fsr");
    }

    #[test]
    fn a_dlaa_only_port_runs_dlaa() {
        // made-up port data: DLSS with DLAA only (no Quality, no other upscaler)
        let mut p = profile("victory");
        p.data["upscaling"]["upscalers"] = json!({"dlss": ["dlaa"], "fsr": [], "xess": []});
        let plan = closest(&p, Vendor::Nvidia, K4);
        let m = &plan.mismatches[0];
        assert_eq!((m.setting.as_str(), m.asked.as_str(), m.used.as_str()), ("upscaler", "DLSS Quality", "DLAA"), "{plan:?}");
        assert_eq!((plan.settings["upscaler"].as_str(), plan.settings["upscaler_mode"].as_str()), (Some("dlss"), Some("dlaa")));
    }

    #[test]
    fn the_nearest_mode_by_render_scale() {
        let v = |m: &[&str]| m.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(nearest_modes(&v(&["dlaa", "balanced", "performance"]), "quality")[0], "balanced");
        assert_eq!(nearest_modes(&v(&["quality", "balanced"]), "ultraquality")[0], "quality");
        assert_eq!(nearest_modes(&v(&["dlaa", "performance"]), "quality"), v(&["performance"]), "DLAA is tried after every mode");
        // FSR without Quality on an AMD card: Balanced, the nearest mode
        let mut p = profile("revictory");
        p.data["upscaling"]["upscalers"]["fsr"] = json!(["balanced", "performance"]);
        let plan = closest(&p, Vendor::Amd, K4);
        assert_eq!(plan.mismatches[0].used, "FSR Balanced", "{plan:?}");
    }

    #[test]
    fn a_dlss_less_fork_falls_back_to_what_it_can_set() {
        // victory-env built without DLSS (its exe has no DLSS strings): the DLSS rules drop out
        let found = vec!["VICTORY_BVH_BUILDER".to_string()];
        let (p, _, _) = crate::detect::with_capability_evidence(&profile("victory-env"), Some(&found));
        let plan = closest(&p, Vendor::Nvidia, K4);
        let m = plan.mismatches.iter().find(|m| m.setting == "upscaler").expect("the upscaler differs");
        assert_eq!(m.asked, "DLSS Quality");
        assert!(!m.used.starts_with("DLSS"), "{plan:?}");
        assert_ne!(plan.settings.get("upscaler").and_then(|v| v.as_str()), Some("dlss"));
    }

    #[test]
    fn no_resolution_switch_and_a_2560x1440_desktop_runs_at_the_desktop_size() {
        let plan = closest(&profile("generic"), Vendor::Nvidia, QHD);
        let m = plan.mismatches.iter().find(|m| m.setting == "output_resolution").expect("the output differs");
        assert_eq!((m.asked.as_str(), m.used.as_str()), ("3840x2160", "2560x1440 (desktop)"));
        assert!(m.why.contains("2560x1440") && m.why.contains("never"), "{}", m.why);
        assert_eq!(plan.settings["output_resolution"], "2560x1440");
        let w = plan.warning().unwrap();
        assert_eq!(w, "Not exact PortWatch: output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440).");
        assert_eq!(plan.desktop_hint.as_deref(), Some("set your desktop to 3840x2160 (NVIDIA DSR 2.25x, then Windows display settings), then run."));
        assert!(plan.desktop_steps.as_deref().unwrap().contains("DSR"), "the long steps stay for the details");
        // a port that draws a fixed 3840x2160 output itself (victory-xmem's FSR 4K): exact on a smaller desktop
        assert!(fixed_4k(&profile("victory-xmem"), &wanted(Vendor::Amd)));
    }

    /// The owner's launcher line of 2026-12-05 ("Not exact PortWatch: - output 3840x2160 →
    /// 2560x1440 (desktop) (your desktop is 2560x1440) - DLSS Quality → ..."): one sentence, what
    /// is used first, no stray dashes, arrows or doubled words.
    #[test]
    fn the_not_exact_line_is_one_plain_sentence() {
        let ms = vec![
            Mismatch { setting: "output_resolution".into(), asked: "3840x2160".into(), used: "2560x1440 (desktop)".into(),
                       why: "the Windows desktop is 2560x1440, and this port draws at the desktop's size".into(), plain: "your desktop is 2560x1440".into() },
            Mismatch { setting: "upscaler".into(), asked: "DLSS Quality".into(), used: "the port's own upscaling".into(),
                       why: "the tool has no switch to set DLSS Quality on this port".into(), plain: "this port can't set DLSS Quality".into() },
        ];
        let plan = Plan { settings: IndexMap::new(), mismatches: ms.clone(), note: String::new(), desktop_steps: None, desktop_hint: None };
        assert_eq!(plan.warning().unwrap(), "Not exact PortWatch: output 2560x1440 instead of 3840x2160 (your desktop is 2560x1440); \
                                             the port's own upscaling instead of DLSS Quality (this port can't set it).");
        assert_eq!(badge_title(&ms), "The settings don't exactly match PortWatch:\noutput 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)\n\
                                      the port's own upscaling instead of DLSS Quality (this port can't set it)");
        // a reason that already says "instead of" is the whole line
        let internal = Mismatch { setting: "internal_resolution".into(), asked: "2560x1440".into(), used: "1707x960 (the port's log)".into(),
                                  why: "x".into(), plain: "the port rendered at 1707x960 instead of 2560x1440".into() };
        assert_eq!(internal.words(), "the port rendered at 1707x960 instead of 2560x1440");
        // no plain reason: what is used and what was asked
        let bare = Mismatch { setting: "upscaler".into(), asked: "DLSS Quality".into(), used: "FSR Quality".into(), why: "x".into(), plain: String::new() };
        assert_eq!(bare.words(), "FSR Quality instead of DLSS Quality");
    }

    /// Arbor-mix's locked releases (victory-locked) play their built-in output and upscaler: the
    /// desktop's size says nothing about them (owner rule "PortWatch exact = internal res"), so
    /// nothing is planned as a mismatch; the port's log decides after the run. The PortWatch build
    /// (DLSS Quality at 3840x2160: 2560x1440 inside) is exact; the FPS build (2560x1440 output) is not.
    #[test]
    fn a_locked_build_is_judged_by_its_internal_resolution_not_the_desktop() {
        let p = profile("victory-locked");
        assert!(fixed_by_build(&p) && !fixed_by_build(&profile("victory")));
        for d in [QHD, K4, (None, None)] {
            let plan = plan_ok(&p, Vendor::Nvidia, d);
            assert!(plan.exact() && plan.warning().is_none(), "{d:?}: {plan:?}");
            assert!(plan.note.contains("its internal resolution is checked in its log after the run"), "{}", plan.note);
            assert_eq!((plan.settings["upscaler"].as_str(), plan.settings["upscaler_mode"].as_str()), (Some("dlss"), Some("quality")));
        }
        assert!(fixed_by_build_warning().contains("2560x1440 internal resolution of DLSS Quality at 3840x2160"), "{}", fixed_by_build_warning());
        let pw = plan_ok(&p, Vendor::Nvidia, QHD).record();
        let line = |r: &str, o: &str| format!("2026-12-05T00:43:20.1Z  INFO victory_gpu::streamline: DLSS: upscaling recorded in place of the title's \
                                               FidelityFX render=[{r}] output=[{o}] mode=\"quality\" asked=\"quality\" preset=0");
        let seen = |l: &str| render_from_text(&render_patterns(&p), l).expect("the port's line");
        assert!(found_after_run(&pw, &[], &[], Some(&seen(&line("2560, 1440", "3840, 2160")))).is_empty(), "arbor-mix-pw: exact");
        let fps = found_after_run(&pw, &[], &[], Some(&seen(&line("1707, 960", "2560, 1440"))));
        assert_eq!(fps.iter().map(|m| m.setting.as_str()).collect::<Vec<_>>(), vec!["internal_resolution"], "arbor-mix-fps: not exact");
        assert!(after_run_warning(&fps).contains("1707x960"), "{}", after_run_warning(&fps));
    }

    #[test]
    fn a_port_told_3840x2160_on_a_smaller_desktop_is_exact() {
        // owner, 2026-12-04: "look as long as internal res is good then i'm good". 0.5.24 planned the
        // closest output on a 2560x1440 desktop (longroad captured 2560x1369, mandy 2458x1353), but
        // those ports kept a 3840x2160 swap chain in the smaller window and DLSS rendered 2560x1440
        // to 3840x2160: exact, whatever the desktop; the internal resolution is checked in the log
        for id in ["leonida", "victory", "darner", "longroad"] {
            let p = plan_ok(&profile(id), Vendor::Nvidia, QHD);
            assert!(p.exact(), "{id}: {p:?}");
            assert_eq!(p.settings["output_resolution"], "3840x2160", "{id}");
            assert!(p.note.contains("internal resolution is checked in its log"), "{id}: {}", p.note);
            assert!(plan_ok(&profile(id), Vendor::Nvidia, K4).exact(), "{id}");
            assert!(plan_ok(&profile(id), Vendor::Nvidia, (None, None)).exact(), "{id}");
        }
        // ReVIctory has no DLSS the tool can set: FSR Quality, but never the output
        let rv = plan(&profile("revictory"), &wanted(Vendor::Nvidia), Vendor::Nvidia, QHD).unwrap();
        assert_eq!(rv.mismatches.iter().map(|m| m.setting.as_str()).collect::<Vec<_>>(), vec!["upscaler"], "{rv:?}");
        assert_eq!(rv.settings["output_resolution"], "3840x2160");
        // HITMAN-V7 can't be told a resolution, but draws the Series X 3840x2160 itself (dxgi.rs:
        // display mode 3840x2160 unless VICTORY_DISPLAY_MODE; run 2026-12-04 16:44, told nothing:
        // DLSS render=[2560, 1440] output=[3840, 2160])
        let h = profile("hitman-v7");
        assert!(fixed_4k(&h, &wanted(Vendor::Nvidia)));
        assert!(plan_ok(&h, Vendor::Nvidia, QHD).exact());
    }

    #[test]
    fn a_build_without_dlss_plans_the_closest_upscaler_before_the_launch() {
        // mandy run 2026-12-04: the diag build has no DLSS and no nvngx_dlss.dll was found, the run
        // was planned exact and raised DLSS_UNAVAILABLE. Known before the launch: the closest
        let p = profile("leonida");
        let rt = layers::find_runtime(&p, &wanted(Vendor::Nvidia), "C:\\Users\\Alex\\mandy\\d3d12\\target\\diag\\leonida.exe", &|_| None, &|_| false);
        let facts = PlanFacts::from_lookup(rt.as_ref());
        let (flag, why) = facts.runtime_missing.clone().expect("not found");
        assert_eq!(flag, "DLSS_UNAVAILABLE");
        assert!(why.contains("nvngx_dlss.dll"), "{why}");
        let plan = plan_with(&p, &wanted(Vendor::Nvidia), Vendor::Nvidia, K4, &facts).unwrap();
        assert!(!plan.exact(), "{plan:?}");
        assert_eq!(plan.mismatches.len(), 1, "{plan:?}");
        let m = &plan.mismatches[0];
        // leonida has no FSR or XeSS and refuses title/none: the port's own upscaling
        assert_eq!((m.setting.as_str(), m.asked.as_str(), m.used.as_str()), ("upscaler", "DLSS Quality", "the port's own upscaling"));
        assert!(m.why.starts_with("DLSS is unavailable for this port build: no nvngx_dlss.dll found") && m.why.ends_with("(DLSS_UNAVAILABLE)"), "{}", m.why);
        assert!(!plan.settings.contains_key("upscaler") && !plan.settings.contains_key("upscaler_mode"), "{plan:?}");
        assert!(!layers::runtime_wanted(&p, &plan.settings), "the plan no longer asks for DLSS");
        // with an FSR the port can set, the card maker's next upscaler (made-up port data)
        let mut fsr = p.clone();
        fsr.data["upscaling"]["upscalers"]["fsr"] = json!(["quality"]);
        fsr.data["map"].as_array_mut().unwrap().push(json!({"setting": "upscaler", "when": {"upscaler": "fsr"}, "channel": "env", "key": "LEONIDA_FSR",
                                                             "from": "upscaler_mode", "values": {"quality": "quality"}}));
        let plan = plan_with(&fsr, &wanted(Vendor::Nvidia), Vendor::Nvidia, K4, &facts).unwrap();
        assert_eq!(plan.mismatches[0].used, "FSR Quality", "{plan:?}");
        // DLSS's files found: exact, as before; no facts at all: as before
        let found = layers::find_runtime(&p, &wanted(Vendor::Nvidia), "C:\\Users\\Alex\\mandy\\leonida.exe", &|_| None, &|_| true);
        assert!(plan_with(&p, &wanted(Vendor::Nvidia), Vendor::Nvidia, K4, &PlanFacts::from_lookup(found.as_ref())).unwrap().exact());
        assert!(plan_ok(&p, Vendor::Nvidia, K4).exact());
        // the mandy run's machine (2560x1440 desktop): the upscaler only, the output is told 3840x2160
        let plan = plan_with(&p, &wanted(Vendor::Nvidia), Vendor::Nvidia, QHD, &facts).unwrap();
        assert_eq!(plan.mismatches.iter().map(|m| m.setting.as_str()).collect::<Vec<_>>(), vec!["upscaler"]);
    }

    #[test]
    fn what_a_run_planned_exact_shows_after_it_ran() {
        let pw = json!({"frame": {"width": 2458, "height": 1353}, "settings_used": {"upscaler": "dlss", "upscaler_mode": "quality"}});
        let ev = vec![json!({"event": "layer-runtime", "found": false, "wanted": true, "flag": "DLSS_UNAVAILABLE", "reason": "no nvngx_dlss.dll found"}),
                      json!({"event": "launch"})];
        // the captured window alone never makes it closest (owner, 2026-12-04)
        let ms = found_after_run(&pw, &ev, &[], None);
        assert_eq!(ms.iter().map(|m| m.short()).collect::<Vec<_>>(), vec!["DLSS Quality \u{2192} the port's own upscaling".to_string()]);
        let w = after_run_warning(&ms);
        assert_eq!(w, "This run was not exact PortWatch: the port's own upscaling instead of DLSS Quality (DLSS files are missing for this port). Its result is marked not exact.");
        assert!(found_after_run(&pw, &[], &[], None).is_empty(), "a 2458x1353 window, no log line: not closest");
        // a runtime not asked for, a found runtime and a 4K frame: nothing
        let ok = json!({"frame": {"width": 3840, "height": 2160}});
        let quiet = vec![json!({"event": "layer-runtime", "found": false, "wanted": false, "flag": "DLSS_UNAVAILABLE"}),
                         json!({"event": "layer-runtime", "found": true, "wanted": true, "flag": "DLSS_UNAVAILABLE"})];
        assert!(found_after_run(&ok, &quiet, &[], None).is_empty());
        assert!(found_after_run(&json!({"frame": null}), &[], &[], None).is_empty());
        // the port's log: 2560x1440 for 3840x2160 at Quality is exact; another size or mode is not
        let right = RenderSeen { render: (2560, 1440), output: Some((3840, 2160)), mode: Some("quality".into()) };
        assert!(found_after_run(&pw, &[], &[], Some(&right)).is_empty());
        let small = RenderSeen { render: (1707, 960), output: Some((2560, 1440)), mode: Some("quality".into()) };
        let ms = found_after_run(&pw, &[], &[], Some(&small));
        assert_eq!(ms.iter().map(|m| m.short()).collect::<Vec<_>>(), vec!["internal 2560x1440 \u{2192} 1707x960 (the port's log)".to_string()]);
        assert!(ms[0].why.contains("1707x960 for a 2560x1440 output"), "{}", ms[0].why);
        let perf = RenderSeen { render: (2560, 1440), output: Some((3840, 2160)), mode: Some("performance".into()) };
        assert!(found_after_run(&pw, &[], &[], Some(&perf))[0].why.contains("Performance"), "another mode");
        // what the plan already lists is not listed twice
        let planned = vec![Mismatch { setting: "upscaler".into(), asked: "DLSS Quality".into(), used: "FSR Quality".into(), why: "x".into(), plain: String::new() }];
        assert!(found_after_run(&pw, &ev, &planned, None).is_empty());
    }

    /// The `[portwatch] render_log` lines of each family, as the 2026-12-04 runs logged them.
    #[test]
    fn the_internal_resolution_is_read_from_each_familys_log() {
        let dlss = "\x1b[2m2026-12-04T14:53:21.1Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mlongroad_gpu::streamline\x1b[0m\x1b[2m:\x1b[0m DLSS: upscaling recorded in place of \
                    the title's FidelityFX render=[2560, 1440] output=[3840, 2160] mode=\"quality\" asked=\"quality\" preset=0 optimal=Some([2560, 1440]) hdr=true";
        let earlier = "INFO darner_gpu::streamline: DLSS: the scene is larger than the optimal size (a driver override?); offered at the mode's maximum \
                       render=[2560, 1440] optimal=[2227, 1253] max=[3840, 2160]";
        let window = "INFO victory_gpu::host: presenting to a window width=3840 height=2160 format=28";
        for id in ["victory", "darner", "longroad", "hitman-v7"] {
            let pats = render_patterns(&profile(id));
            assert!(!pats.is_empty(), "{id}");
            assert_eq!(render_from_text(&pats, &format!("{earlier}\n{window}")), None, "{id}: not the upscaler's line");
            let seen = render_from_text(&pats, &format!("{earlier}\n{dlss}\n{window}")).unwrap_or_else(|| panic!("{id}"));
            assert_eq!(seen, RenderSeen { render: (2560, 1440), output: Some((3840, 2160)), mode: Some("quality".into()) }, "{id}");
            assert_eq!(render_check(&seen, "quality"), RenderCheck::Right);
            assert_eq!(resolution_words(Some(&seen), Some((2458, 1353))),
                       "internal 2560x1440 \u{2192} output 3840x2160 (from the port's log), shown in a 2458x1353 window");
        }
        // ReVIctory's PC FidelityFX (source: fidelityfx.rs) and Leonida's DLSS (dlss.rs): not seen in a run yet
        let rv = render_patterns(&profile("revictory"));
        let seen = render_from_text(&rv, "14:39:20.000 INFO  [hle] FidelityFX recorded the title's temporal dispatch provider=\"4.0.2\" \
                                         render=[2560, 1440] output=[3840, 2160] backing_extents=[3840, 2160]").unwrap();
        assert_eq!((seen.render, seen.output), ((2560, 1440), Some((3840, 2160))));
        // the 7933009 run of 2026-12-04 logged it 52 s after launch
        let real = include_str!("../tests/fixtures/revictory/7933009-play-log.txt");
        let seen = render_from_text(&rv, real).expect("the 7933009 run's dispatch line");
        assert_eq!((seen.render, seen.output), ((2560, 1440), Some((3840, 2160))));
        assert_eq!(render_check(&seen, "quality"), RenderCheck::Right);
        let le = render_patterns(&profile("leonida"));
        let seen = render_from_text(&le, "INFO leonida_gpu::dlss: DLSS: feature made input=(2560, 1440) output=(3840, 2160) hdr=true").unwrap();
        assert_eq!((seen.render, seen.output), ((2560, 1440), Some((3840, 2160))));
        // the last line wins (the port's current sizes); no line: not confirmed
        let two = format!("{dlss}\n{}", dlss.replace("[2560, 1440] output", "[1920, 1080] output"));
        assert_eq!(render_from_text(&render_patterns(&profile("victory")), &two).unwrap().render, (1920, 1080));
        assert_eq!(resolution_words(None, Some((2458, 1353))), "internal resolution not confirmed (no log line), shown in a 2458x1353 window");
        assert!(render_patterns(&profile("generic")).is_empty());
        // XeSS Ultra Quality at 3840x2160 (1/1.3), DLAA 1:1; a port's default mode: unknown
        assert_eq!(expected_render("ultraquality"), Some((2954, 1662)));
        assert_eq!(expected_render("dlaa"), Some((3840, 2160)));
        let x = RenderSeen { render: (2953, 1661), output: None, mode: Some("Ultra Quality".into()) };
        assert_eq!(render_check(&x, "ultraquality"), RenderCheck::Right, "rounding");
        assert_eq!(render_check(&x, ""), RenderCheck::Unknown);
    }

    #[test]
    fn a_port_that_forces_frame_generation_keeps_its_default_with_a_warning() {
        // made-up port data: frame generation can only be set on (2x), never off
        let mut p = profile("victory");
        for r in p.data["map"].as_array_mut().unwrap() {
            if r["setting"] == "framegen" {
                r["values"] = json!({"2x": "2"});
            }
        }
        let plan = closest(&p, Vendor::Nvidia, K4);
        let m = plan.mismatches.iter().find(|m| m.setting == "framegen").expect("frame generation differs");
        assert_eq!(m.asked, "off");
        assert!(m.used.contains("the port's default"), "{m:?}");
        assert!(!plan.settings.contains_key("framegen"), "left to the port's own default: {plan:?}");
        assert!(plan.warning().unwrap().contains(" instead of off (this port can't set it)"), "{}", plan.warning().unwrap());
    }

    #[test]
    fn the_hard_refusals_stay() {
        // a port made for another card maker: refused, with its reason
        let e = plan(&profile("victory"), &wanted(Vendor::Amd), Vendor::Amd, K4).unwrap_err();
        assert!(e.contains("DLSS only, needs an NVIDIA GPU"), "{e}");
    }

    #[test]
    fn the_badge_title_and_the_report_fields() {
        let ms = vec![Mismatch { setting: "upscaler".into(), asked: "DLSS Quality".into(), used: "FSR Quality".into(), why: "the technical no DLSS".into(), plain: "this port has no DLSS".into() },
                      Mismatch { setting: "output_resolution".into(), asked: "3840x2160".into(), used: "2560x1440 (desktop)".into(), why: "the technical desktop".into(), plain: "your desktop is 2560x1440".into() }];
        assert_eq!(short_line(&ms), "DLSS Quality \u{2192} FSR Quality; output 3840x2160 \u{2192} 2560x1440 (desktop)");
        assert_eq!(badge_title(&ms), "The settings don't exactly match PortWatch:\nFSR Quality instead of DLSS Quality (this port has no DLSS)\noutput 2560x1440 instead of 3840x2160 (your desktop is 2560x1440)");
        let rep = json!({"run": {"preset": {"id": "portwatch", "match": "closest", "mismatches": ms}}});
        assert_eq!(report_mismatches(&rep), Some(ms));
    }

    #[test]
    fn layers_without_an_upscaling_table_are_not_checked_and_other_rows_are_left_alone() {
        let src = defs::Source::embedded();
        let s = layers::resolve_for(&load(), &IndexMap::new(), Some("amd")).settings;
        for id in ["generic", "unknown"] {
            let p = layers::get_profile(id, &src).unwrap();
            let note = upscaler_check(&p, &layers::map_settings(&p, &s), &s, Vendor::Amd).unwrap();
            assert!(note.contains("does not know this port's upscalers"), "{id}: {note}");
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
        // 1.0.16: a locked build's upscaler is its own, never one "the tool can set"
        let line = upscaling_line(&layers::get_profile("victory-locked", &src).unwrap());
        assert!(line.starts_with("upscaler and resolution: the build's own; Bench sets none"), "{line}");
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
        assert!(l.contains(FLAG_VENDOR_OVERRIDDEN) && l.contains("(a warning)") && !l.contains("invalid"), "{l}");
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
