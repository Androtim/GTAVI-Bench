// SPDX-License-Identifier: GPL-3.0-or-later
//! The command line (same exe): `GTAVI-Bench.exe <command> ...`, dispatched to the [`Service`].

use crate::dto::*;
use crate::service::{RunSink, Service};
use clap::{Args, Parser, Subcommand};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

#[derive(Parser, Debug)]
#[command(name = "GTAVI-Bench", version, about = "Offline game benchmark harness: launcher, reports, checks, comparisons.")]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
    /// Test only: take the main graphics card's maker as this one (the AMD and Intel paths on
    /// another card). Hidden; runs made with it are flagged GPU_VENDOR_OVERRIDDEN (invalid).
    #[arg(long, global = true, hide = true, value_parser = ["nvidia", "amd", "intel"])]
    pub gpu_vendor: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Offline self-test (no game, no network)
    Selftest,
    /// Check reports against the schema (exit 1 on any error)
    Validate {
        #[arg(required = true)]
        reports: Vec<PathBuf>,
    },
    /// Markdown summary of a report
    Summarize {
        report: PathBuf,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Per-segment deltas of two reports, with noise caveats
    Compare {
        a: PathBuf,
        b: PathBuf,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Build a report from a recorded run folder
    ReportFromRun(ReportFromRunArgs),
    /// Identify a compatibility layer folder or executable and show its capabilities
    Detect {
        path: PathBuf,
        /// Also print the full detection record as JSON
        #[arg(long)]
        json: bool,
    },
    /// Plan a run from layer, game, preset and settings; --run starts it
    Launch(LaunchArgs),
    /// System specs as a report records them (JSON)
    Sysinfo,
    /// The compatibility-layer profiles and their capabilities
    Layers,
    /// The settings a preset maps to on a layer profile
    Settings {
        #[arg(long, default_value = "series-x-default")]
        preset: String,
        #[arg(long)]
        profile: Option<String>,
        /// Refused: presets are not changed per run (create a custom preset: `preset create`)
        #[arg(long = "set", value_name = "KEY=VALUE", hide = true)]
        set: Vec<String>,
    },
    /// Check every definition file (presets, scenarios, paths, profiles)
    CheckDefinitions,
    /// Presets: list them; create, edit, rename and delete custom presets (base presets are locked)
    #[command(subcommand)]
    Preset(PresetCmd),
    /// Check for a newer release; --yes downloads, verifies and installs it (restart to use it)
    Update {
        /// Install without asking
        #[arg(long, conflicts_with = "rollback")]
        yes: bool,
        /// Put the previous exe back (only before the new one's first start)
        #[arg(long)]
        rollback: bool,
        /// Release channel
        #[arg(long, value_parser = ["stable", "prerelease"])]
        channel: Option<String>,
        /// "owner/name" of the release repository (default: the one in Settings)
        #[arg(long)]
        repo: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum PresetCmd {
    /// Every preset: base (locked), custom, and definitions-folder ones
    List,
    /// Show a preset's settings and settings hash
    Show { name: String },
    /// Make a custom preset by duplicating a base preset
    Create {
        name: String,
        /// The base preset to start from
        #[arg(long)]
        from: String,
        /// Change settings of the new preset right away (repeatable)
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set: Vec<String>,
    },
    /// Change settings of a custom preset
    Edit {
        name: String,
        #[arg(long = "set", value_name = "KEY=VALUE", required = true)]
        set: Vec<String>,
    },
    /// Rename a custom preset
    Rename { name: String, new_name: String },
    /// Delete a custom preset
    Delete { name: String },
}

#[derive(Args, Debug)]
pub struct ReportFromRunArgs {
    pub run_dir: PathBuf,
    #[arg(long)]
    pub scenario: String,
    #[arg(long)]
    pub preset: Option<String>,
    #[arg(long)]
    pub definitions: Option<PathBuf>,
    #[arg(long = "set", value_name = "KEY=VALUE")]
    pub set: Option<Vec<String>>,
    #[arg(long)]
    pub layer: Option<String>,
    #[arg(long)]
    pub t0: Option<f64>,
    #[arg(long)]
    pub no_video_hash: bool,
    #[arg(short, long)]
    pub out: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct LaunchArgs {
    /// Compatibility layer folder or executable
    #[arg(long)]
    pub layer: Option<String>,
    /// Game folder or executable
    #[arg(long)]
    pub game: Option<String>,
    /// Preset name, base or custom (default: the remembered one, else the default preset)
    #[arg(long)]
    pub preset: Option<String>,
    /// Refused: presets are not changed per run (create a custom preset: `preset create`)
    #[arg(long = "set", value_name = "KEY=VALUE", hide = true)]
    pub set: Vec<String>,
    /// Results folder (default: Documents\GTAVI-Bench)
    #[arg(long)]
    pub output: Option<String>,
    /// Do not show the overlay on the game
    #[arg(long)]
    pub no_overlay: bool,
    /// Do not record the game window's video
    #[arg(long)]
    pub no_video: bool,
    /// Warm up first when the shader cache is not warm (that pass is not measured)
    #[arg(long, conflicts_with = "no_warmup")]
    pub warmup: bool,
    /// Run with a cache that is not warm (the report is flagged)
    #[arg(long)]
    pub no_warmup: bool,
    /// Start the run (otherwise only the plan is printed)
    #[arg(long)]
    pub run: bool,
}

fn emit(out: &mut dyn Write, text: &str, file: Option<&Path>) -> std::io::Result<()> {
    match file {
        Some(f) => {
            std::fs::write(f, text)?;
            writeln!(out, "wrote {}", f.display())
        }
        None => out.write_all(text.as_bytes()),
    }
}

fn parse_sets(items: &[String]) -> Result<Overrides, String> {
    items.iter().map(|i| match i.split_once('=') {
        Some((k, v)) => Ok((k.trim().to_string(), v.trim().to_string())),
        None => Err(format!("override {i:?} needs key=value")),
    }).collect()
}

/// Parse `args` (without the program name) and run the command. Returns the exit code.
pub fn run<I, T>(svc: &dyn Service, args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = match Cli::try_parse_from(std::iter::once(std::ffi::OsString::from("GTAVI-Bench")).chain(args.into_iter().map(Into::into))) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = if e.use_stderr() { write!(err, "{}", e.render()) } else { write!(out, "{}", e.render()) };
            return code;
        }
    };
    if let Some(v) = &cli.gpu_vendor {
        // read by the service's vendor facts (and so by every check and run of this process)
        std::env::set_var(bench_core::portwatch::VENDOR_OVERRIDE_ENV, v);
    }
    match dispatch(svc, cli.cmd, out) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            1
        }
    }
}

fn dispatch(svc: &dyn Service, cmd: Cmd, out: &mut dyn Write) -> Result<i32, Box<dyn std::error::Error>> {
    match cmd {
        Cmd::Selftest => {
            let r = svc.selftest()?;
            for l in &r.lines {
                writeln!(out, "{l}")?;
            }
            writeln!(out, "selftest: {}", if r.ok { "ok" } else { "FAILED" })?;
            Ok(if r.ok { 0 } else { 1 })
        }
        Cmd::Validate { reports } => {
            let paths: Vec<&Path> = reports.iter().map(PathBuf::as_path).collect();
            let mut bad = false;
            for r in svc.validate_reports(&paths)? {
                if r.errors.is_empty() {
                    writeln!(out, "{}: ok", r.path)?;
                } else {
                    bad = true;
                    writeln!(out, "{}: {} error(s)", r.path, r.errors.len())?;
                    for e in r.errors.iter().take(50) {
                        writeln!(out, "  {e}")?;
                    }
                }
            }
            Ok(i32::from(bad))
        }
        Cmd::Summarize { report, out: file } => {
            emit(out, &svc.summarize(&report)?, file.as_deref())?;
            Ok(0)
        }
        Cmd::Compare { a, b, out: file } => {
            emit(out, &svc.compare(&a, &b)?, file.as_deref())?;
            Ok(0)
        }
        Cmd::ReportFromRun(a) => {
            let req = ReportFromRunRequest {
                run_dir: a.run_dir.to_string_lossy().into_owned(),
                scenario: a.scenario,
                preset: a.preset,
                definitions: a.definitions.map(|d| d.to_string_lossy().into_owned()),
                overrides: a.set.as_deref().map(parse_sets).transpose()?,
                layer: a.layer,
                t0: a.t0,
                hash_video: !a.no_video_hash,
            };
            let built = svc.report_from_run(&req)?;
            emit(out, &(built.json + "\n"), a.out.as_deref())?;
            if built.errors.is_empty() {
                Ok(0)
            } else {
                writeln!(out, "the report does not validate:")?;
                for e in built.errors.iter().take(20) {
                    writeln!(out, "  {e}")?;
                }
                Ok(1)
            }
        }
        Cmd::Detect { path, json } => {
            let d = svc.detect_layer(&path)?;
            print_detection(out, &d)?;
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&d)?)?;
            }
            Ok(i32::from(d.support.level == SupportLevel::Unsupported))
        }
        Cmd::Launch(a) => launch(svc, a, out),
        Cmd::Sysinfo => {
            writeln!(out, "{}", svc.sysinfo()?)?;
            Ok(0)
        }
        Cmd::Layers => {
            write!(out, "{}", svc.layers_text()?)?;
            Ok(0)
        }
        Cmd::Settings { preset, profile, set } => {
            write!(out, "{}", svc.settings_text(&preset, profile.as_deref(), &parse_sets(&set)?)?)?;
            Ok(0)
        }
        Cmd::Preset(p) => preset_cmd(svc, p, out),
        Cmd::CheckDefinitions => {
            let (ok, text) = svc.check_definitions()?;
            write!(out, "{text}")?;
            Ok(i32::from(!ok))
        }
        Cmd::Update { yes, rollback, channel, repo } => {
            if rollback {
                writeln!(out, "{}", svc.rollback_update()?)?;
                return Ok(0);
            }
            let cfg = svc.load_config().unwrap_or_default();
            let channel = match channel.as_deref() {
                Some("prerelease") => UpdateChannel::Prerelease,
                Some(_) => UpdateChannel::Stable,
                None => cfg.advanced.update_channel,
            };
            let repo = repo.unwrap_or(cfg.advanced.update_repo);
            let info = svc.check_updates(channel, &repo)?;
            writeln!(out, "{}", info.message)?;
            match info.status {
                UpdateStatus::Available if yes => {
                    let r = svc.install_update(channel, &repo)?;
                    writeln!(out, "{}", r.message)?;
                    Ok(0)
                }
                UpdateStatus::Available => {
                    writeln!(out, "Install it with: GTAVI-Bench.exe update --yes")?;
                    Ok(0)
                }
                UpdateStatus::Error => Ok(1),
                _ => Ok(0),
            }
        }
    }
}

fn level_word(l: SupportLevel) -> &'static str {
    match l {
        SupportLevel::Supported => "SUPPORTED",
        SupportLevel::Partial => "PARTIAL",
        SupportLevel::Unsupported => "UNSUPPORTED",
    }
}

fn print_detection(out: &mut dyn Write, d: &LayerDetection) -> std::io::Result<()> {
    writeln!(out, "[{}] {}: {}", level_word(d.support.level), d.profile_id, d.profile_title)?;
    for r in &d.support.reasons {
        writeln!(out, "  - {r}")?;
    }
    if let Some(s) = &d.support.suggestion {
        writeln!(out, "  use instead: {s}")?;
    }
    writeln!(out, "  detection: family {}, confidence {:?}, score {}, kind {:?}", d.family, d.confidence, d.score, d.kind)?;
    if !d.capabilities.is_empty() {
        writeln!(out, "  capabilities:")?;
        for c in &d.capabilities {
            writeln!(out, "    {} [{:?}]: {}", c.name, c.state, c.note)?;
        }
    }
    Ok(())
}

struct ConsoleSink {
    out: Mutex<Box<dyn Write + Send>>,
    done: Mutex<Option<mpsc::Sender<RunResult>>>,
    last_phase: Mutex<Option<RunPhase>>,
}

impl RunSink for ConsoleSink {
    fn progress(&self, p: &RunProgress) {
        let mut last = self.last_phase.lock().unwrap();
        if *last != Some(p.phase) {
            *last = Some(p.phase);
            let _ = writeln!(self.out.lock().unwrap(), "{}{}", p.phase_label, p.detail.as_deref().map(|d| format!(": {d}")).unwrap_or_default());
        }
    }
    fn finished(&self, r: &RunResult) {
        if let Some(tx) = self.done.lock().unwrap().take() {
            let _ = tx.send(r.clone());
        }
    }
}

fn print_preset(out: &mut dyn Write, p: &PresetInfo) -> std::io::Result<()> {
    let origin = match &p.based_on {
        Some(b) => format!(", from {} {}", b.name, b.version),
        None => String::new(),
    };
    writeln!(out, "{:24} {:6} {}{}{}  {}", p.id, p.kind, p.version, if p.locked { ", locked" } else { "" }, origin, p.title)
}

fn preset_cmd(svc: &dyn Service, c: PresetCmd, out: &mut dyn Write) -> Result<i32, Box<dyn std::error::Error>> {
    match c {
        PresetCmd::List => {
            for p in svc.list_presets()? {
                print_preset(out, &p)?;
            }
        }
        PresetCmd::Show { name } => {
            let eff = svc.effective_settings(&name, &Overrides::new(), None)?;
            writeln!(out, "preset {} {} ({}), settings hash {}", eff.preset_id, eff.preset_version, eff.kind, eff.settings_hash)?;
            if let Some(b) = &eff.based_on {
                writeln!(out, "based on {} {} (settings hash {})", b.name, b.version, b.settings_hash)?;
            }
            for s in &eff.settings {
                writeln!(out, "  {:24} {}{}", s.key, s.value, if s.overridden { format!(" (base {})", s.preset_value) } else { String::new() })?;
            }
        }
        PresetCmd::Create { name, from, set } => {
            let mut p = svc.create_custom_preset(&name, &from)?;
            if !set.is_empty() {
                p = svc.edit_custom_preset(&p.id, &parse_sets(&set)?)?;
            }
            print_preset(out, &p)?;
        }
        PresetCmd::Edit { name, set } => print_preset(out, &svc.edit_custom_preset(&name, &parse_sets(&set)?)?)?,
        PresetCmd::Rename { name, new_name } => print_preset(out, &svc.rename_custom_preset(&name, &new_name)?)?,
        PresetCmd::Delete { name } => {
            svc.delete_custom_preset(&name)?;
            writeln!(out, "deleted custom preset {name}")?;
        }
    }
    Ok(0)
}

fn launch(svc: &dyn Service, a: LaunchArgs, out: &mut dyn Write) -> Result<i32, Box<dyn std::error::Error>> {
    let cfg = svc.load_config().unwrap_or_default();
    let layer = a.layer.unwrap_or(cfg.layer_path);
    let game = a.game.unwrap_or(cfg.game_path);
    let presets = svc.list_presets()?;
    let preset = a.preset.or(Some(cfg.preset_id).filter(|p| !p.is_empty()))
        .or_else(|| presets.iter().find(|p| p.default).map(|p| p.id.clone()))
        .ok_or("no preset")?;
    let overrides = parse_sets(&a.set)?;
    // Presets are not changed per run: --set is refused here, before anything else is checked.
    svc.effective_settings(&preset, &overrides, None)?;
    let det = svc.detect_layer(Path::new(&layer))?;
    print_detection(out, &det)?;
    let g = svc.validate_game_folder(Path::new(&game))?;
    writeln!(out, "game: {} ({})", if g.ok { "ok" } else { "not usable" }, g.message)?;
    let eff = svc.effective_settings(&preset, &overrides, Some(Path::new(&layer)))?;
    writeln!(out, "preset {} {} ({}): {}", eff.preset_id, eff.preset_version, eff.kind, eff.summary)?;
    for s in &eff.settings {
        writeln!(out, "  {:24} {}{}{}", s.key, s.value, if s.overridden { format!(" (base {})", s.preset_value) } else { String::new() },
            if s.supported_by_layer { "" } else { "  [not applied by this layer]" })?;
    }
    let mut blockers = vec![];
    if det.support.level == SupportLevel::Unsupported {
        blockers.push(format!("compat layer: {}", det.support.reasons.first().cloned().unwrap_or_default()));
    }
    if !g.ok {
        blockers.push(format!("game folder: {}", g.message));
    }
    let mut warmup = if a.warmup { WarmupMode::Warm } else if a.no_warmup { WarmupMode::Proceed } else { cfg.advanced.warmup };
    if blockers.is_empty() {
        let c = svc.check_shader_cache(Path::new(&layer), Path::new(&game), &preset, &overrides)?;
        writeln!(out, "shader cache: {:?}: {}", c.state, c.message)?;
        if c.state == CacheState::Warm {
            warmup = WarmupMode::Proceed;
        } else if warmup == WarmupMode::Ask {
            blockers.push("the shader cache is not warm: pass --warmup (warm up first) or --no-warmup (run anyway, flagged)".into());
        }
    }
    if det.support.level != SupportLevel::Unsupported {
        let pv = svc.launch_preview(Path::new(&layer), Path::new(&game), &preset)?;
        if !pv.lines.is_empty() {
            writeln!(out, "launch plan:")?;
            for l in &pv.lines {
                writeln!(out, "  {l}")?;
            }
        }
        blockers.extend(pv.blockers);
    }
    if !blockers.is_empty() {
        writeln!(out, "cannot run yet:")?;
        for b in &blockers {
            writeln!(out, "  - {b}")?;
        }
        return Ok(1);
    }
    if !a.run {
        writeln!(out, "plan ready; add --run to start it")?;
        return Ok(0);
    }
    let output = a.output.unwrap_or(cfg.output_dir);
    let (tx, rx) = mpsc::channel();
    let sink = Arc::new(ConsoleSink { out: Mutex::new(Box::new(std::io::stdout())), done: Mutex::new(Some(tx)), last_phase: Mutex::new(None) });
    let h = svc.start_run(RunRequest {
        layer_path: layer, game_path: game, preset_id: preset, overrides, output_dir: output,
        overlay: !a.no_overlay, video: !a.no_video && cfg.video, warmup, advanced: cfg.advanced,
    }, sink)?;
    writeln!(out, "run {} -> {}", h.run_id, h.run_folder)?;
    let r = rx.recv()?;
    writeln!(out, "{:?}: {}", r.status, r.message)?;
    for s in &r.shots {
        writeln!(out, "  {:16} median {:.1} ms  p95 {:.1} ms  p99 {:.1} ms{}", s.name, s.frame_time_median_ms, s.frame_time_p95_ms,
            s.frame_time_p99_ms, if s.valid { "" } else { "  NOT VALID" })?;
    }
    if !r.flags.is_empty() {
        writeln!(out, "  flags: {}", r.flags.join(", "))?;
    }
    Ok(if r.status == RunStatus::Completed { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn gpu_vendor_is_a_hidden_test_option_of_every_command_limited_to_three_makers() {
        let c = Cli::try_parse_from(["GTAVI-Bench", "launch", "--gpu-vendor", "amd"]).unwrap();
        assert_eq!(c.gpu_vendor.as_deref(), Some("amd"));
        let c = Cli::try_parse_from(["GTAVI-Bench", "--gpu-vendor", "intel", "settings", "--preset", "portwatch"]).unwrap();
        assert_eq!(c.gpu_vendor.as_deref(), Some("intel"));
        assert_eq!(Cli::try_parse_from(["GTAVI-Bench", "launch"]).unwrap().gpu_vendor, None);
        assert!(Cli::try_parse_from(["GTAVI-Bench", "launch", "--gpu-vendor", "matrox"]).is_err(), "only nvidia, amd or intel");
        // not shown in the help of the tool or of a command
        let mut cmd = Cli::command();
        cmd.build();
        assert!(!cmd.render_long_help().to_string().contains("gpu-vendor"));
        assert!(!cmd.find_subcommand_mut("launch").unwrap().render_long_help().to_string().contains("gpu-vendor"));
    }
}
