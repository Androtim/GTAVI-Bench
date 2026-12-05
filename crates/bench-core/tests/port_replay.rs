// SPDX-License-Identifier: GPL-3.0-or-later
//! Every port's real log, replayed through the detectors the runner uses: one table, one row per
//! port. The fixtures in `tests/fixtures/ports/` are the lines Bench's detectors read from one real
//! run per port (stats lines, PortWatch render lines, ReVIctory's BENCH lines, the preload and
//! prewarm command's progress lines), owner names and folders replaced, each with that run's own
//! events (`<name>.truth.json`: launch, window, title, world, ready) as the ground truth.
//!
//! For each row: the pre-window progress (a real percentage and a time left, from the port's own
//! lines), every stats line parsed, the title gate, world entry and readiness from the stats line at
//! the times the run recorded, and the PortWatch render size from the port's own line.
//! Arbor-mix's preload has its own replay in `bench_core::prewarm::arbor_replay_tests`.

use bench_core::framelogs::{is_stats_line, log_time, parse_stats_line, LocalClock};
use bench_core::nav::{NavCriteria, NavDetectors};
use bench_core::prewarm::{Phase, PreloadWatch};
use bench_core::shadertotals::Store;
use serde_json::Value;
use std::path::Path;

const GAME: &str = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";

/// What the stats-line source decided in the real run, as this replay must find it again.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Truth {
    /// The run's event came from the stats line: the replay finds the same time (to 1 ms).
    Same,
    /// The run's event came from another source (the per-frame log, a warm-up cap): the replay's
    /// stats line has not decided by the run's time.
    NotBefore,
    /// No such event in the run.
    None,
    /// The run missed it (a detector since fixed): the replay finds it now.
    Fixed,
}

/// What a section of pre-window progress lines shows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pre {
    /// A real percentage with a time left (the whole preload's, else its current step's).
    Live,
    /// Only a plan and its result (a `warm` with little or nothing to make): the count read.
    Plan,
}

struct Case {
    name: &'static str,
    profile: &'static str,
    /// The port logs local 'HH:MM:SS.fff' stamps (ReVIctory): UTC+1 on the owner's PC in December.
    local_stamps: bool,
    /// The sections with the port's progress lines before its window (the launch's own console,
    /// each prewarm command's output) and what each must show.
    preload: &'static [(&'static str, Pre)],
    stats_lines: usize,
    title: Truth,
    world: Truth,
    ready: Truth,
    /// The PortWatch render line: (render w, h, output w, h), None where the run printed none.
    render: Option<(u32, u32, u32, u32)>,
}

const CASES: &[Case] = &[
    // kilo-nvidia's title came from its per-frame log (frames.csv), its world and ready from the stats line
    Case { name: "kilo-nvidia-landing13", profile: "victory", local_stamps: false, preload: &[], stats_lines: 80,
           title: Truth::NotBefore, world: Truth::Same, ready: Truth::Same, render: Some((2560, 1440, 3840, 2160)) },
    // Darner's title and world came from its per-frame log (frames.csv); its ready from the stats line
    Case { name: "darner", profile: "darner", local_stamps: false, preload: &[], stats_lines: 80,
           title: Truth::NotBefore, world: Truth::NotBefore, ready: Truth::Same, render: Some((2560, 1440, 3840, 2160)) },
    // DARNER_FIRST_START_PRELOAD=1: its preload window printed the counts to stdout (the run failed:
    // that harness took the DarnerPreload window for the game window, fixed since in winproc)
    Case { name: "darner-preload", profile: "darner", local_stamps: false, preload: &[("launch", Pre::Live)], stats_lines: 0,
           title: Truth::None, world: Truth::None, ready: Truth::None, render: None },
    Case { name: "hitman-v7", profile: "hitman-v7", local_stamps: false,
           preload: &[("prewarm-1-shaders.txt", Pre::Live), ("prewarm-2-warm.txt", Pre::Plan)], stats_lines: 80,
           title: Truth::None, world: Truth::Same, ready: Truth::NotBefore, render: Some((2560, 1440, 3840, 2160)) },
    Case { name: "revictory-631b2ed", profile: "revictory", local_stamps: true,
           preload: &[("prewarm-1-shaders.txt", Pre::Live), ("prewarm-2-warm.txt", Pre::Live)], stats_lines: 64,
           title: Truth::None, world: Truth::Same, ready: Truth::Same, render: None },
    // 7933009 added ' | focused=<bool>' to its stats line: that run never saw the world ("the world
    // was not reached"); read since (framelogs::parse_stats_line, tests/revictory_world.rs)
    Case { name: "revictory-7933009", profile: "revictory", local_stamps: true,
           preload: &[("prewarm-1-shaders.txt", Pre::Live), ("prewarm-2-warm.txt", Pre::Plan)], stats_lines: 80,
           title: Truth::None, world: Truth::Fixed, ready: Truth::Fixed, render: Some((2560, 1440, 3840, 2160)) },
    Case { name: "longroad", profile: "longroad", local_stamps: false, preload: &[("prewarm-1-shaders.txt", Pre::Live)], stats_lines: 80,
           title: Truth::Same, world: Truth::Same, ready: Truth::NotBefore, render: Some((2560, 1440, 3840, 2160)) },
    // LONGROAD_PRELOAD=1 in the launch (cancelled in its pipeline step)
    Case { name: "longroad-preload", profile: "longroad", local_stamps: false, preload: &[("launch", Pre::Live)], stats_lines: 0,
           title: Truth::None, world: Truth::None, ready: Truth::None, render: None },
    // mandy (leonida): that run had no DLSS, so no render line
    Case { name: "mandy", profile: "leonida", local_stamps: false, preload: &[("prewarm-1-shaders.txt", Pre::Live)], stats_lines: 80,
           title: Truth::Same, world: Truth::Same, ready: Truth::NotBefore, render: None },
];

fn fixture(name: &str) -> (String, Value) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ports");
    let log = std::fs::read_to_string(dir.join(format!("{name}.log"))).unwrap();
    let truth = serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{name}.truth.json"))).unwrap()).unwrap();
    (log, truth)
}

fn event_t(truth: &Value, name: &str) -> Option<f64> {
    truth["events"].as_array().unwrap().iter().find(|e| e["event"] == name).and_then(|e| e["t"].as_f64())
}

fn navigation() -> Value {
    let t: toml::Value = toml::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scenarios/standard.toml")).unwrap()).unwrap();
    let mut nav = serde_json::to_value(&t["navigation"]).unwrap();
    nav["world_signal_fallback_s"] = serde_json::json!(90.0);
    nav
}

/// The log's sections: the launch's own lines, then each prewarm command's output ("### <file>").
fn sections(log: &str) -> Vec<(String, Vec<&str>)> {
    let mut out = vec![("launch".to_string(), vec![])];
    for l in log.lines() {
        if let Some(name) = l.strip_prefix("### ") {
            out.push((name.to_string(), vec![]));
        } else {
            out.last_mut().unwrap().1.push(l);
        }
    }
    out
}

/// The port's own seconds on a progress line ("..., 12 s" or "..., 12 s, about ...").
fn port_seconds(l: &str) -> Option<f64> {
    l.split(", ").find_map(|p| p.strip_suffix(" s").and_then(|x| x.trim().parse::<f64>().ok()))
}

/// Feeds a section's progress lines as the runner does (its steps: a prewarm command's own, an
/// in-launch preload's three); returns the watch and whether a percentage with a time left was shown.
fn replay_preload(section: &str, lines: &[&str], layer: &str) -> (PreloadWatch, bool, Vec<String>) {
    let mut w = PreloadWatch::default();
    w.expect = Store::parse("").expect(GAME, layer);
    w.steps = match section {
        "prewarm-1-shaders.txt" => vec![Phase::Translate],
        "prewarm-2-warm.txt" => vec![Phase::Warm],
        _ => vec![Phase::Translate, Phase::Warm, Phase::Library],
    };
    w.origin_s = Some(0.0);
    let (mut t, mut shown, mut steps, mut pipe_from) = (0.0, false, vec![], None::<f64>);
    for l in lines.iter().filter(|l| !is_stats_line(l)) {
        // the pipeline counts restart at 0 s on their own step's clock in a preload
        if let Some(s) = port_seconds(l) {
            let pipes = l.contains(" of ") && !l.contains("shaders in the cache");
            if pipes && section == "launch" && pipe_from.is_none() {
                pipe_from = Some(t);
            }
            t = if pipes && section == "launch" { pipe_from.unwrap() + s } else { s };
        }
        w.feed(l, t);
        if w.active() {
            let p = w.progress(t);
            if !p.indeterminate && p.fraction > 0.0 && p.fraction < 1.0 && (p.left_s.is_some() || p.step_left_s.is_some()) {
                shown = true;
            }
            if steps.last() != Some(&p.step) {
                steps.push(p.step.clone());
            }
        }
    }
    (w, shown, steps)
}

/// World entry and readiness from the stats line, as `Watch::poll` and the world/ready loops read
/// them: a 100 ms poll from the window, each line fed once the replay clock has passed its stamp.
struct Replayed {
    title_detected: Option<f64>,
    title_left: Option<f64>,
    world: Option<f64>,
    ready: Option<f64>,
    /// The replay's decision at the run's own world and ready times (for `Truth::NotBefore`).
    world_at: Option<f64>,
    ready_at: Option<f64>,
}

fn replay_stats(lines: &[(f64, f64, f64, Option<i64>)], from: f64, world_run: Option<f64>, ready_run: Option<f64>) -> Replayed {
    let crit = NavCriteria::from_navigation(&navigation());
    let mut nav = NavDetectors::new(&crit, false, true);
    let mut r = Replayed { title_detected: None, title_left: None, world: None, ready: None, world_at: None, ready_at: None };
    let (mut i, mut now) = (0, from);
    let end = lines.last().map(|l| l.0 + 1.0).unwrap_or(from);
    let mut checked = (false, false);
    while now <= end {
        while i < lines.len() && lines[i].0 <= now {
            let (t, d, ms, mk) = lines[i];
            nav.stats_line(t, d, ms, mk);
            i += 1;
        }
        let src = nav.source();
        if let (false, Some(w)) = (checked.0, world_run.filter(|w| now >= *w)) {
            checked.0 = true;
            r.world_at = src.and_then(|s| s.0).filter(|t| *t <= w);
        }
        if let (false, Some(_)) = (checked.1, ready_run.filter(|t| now >= *t)) {
            checked.1 = true;
            r.ready_at = src.and_then(|s| s.1);
        }
        if let Some((w, rd, name, _)) = src {
            assert_eq!(name, "stats line");
            r.world = r.world.or(w);
            r.ready = r.ready.or(rd);
        }
        now += 0.1;
    }
    r.title_detected = nav.title.detected_t;
    r.title_left = nav.title.left_t;
    r
}

fn render(profile: &str, log: &str) -> Option<(u32, u32, u32, u32)> {
    let p = bench_core::layers::get_profile(profile, &bench_core::defs::Source::embedded()).unwrap();
    let pats = bench_core::portwatch::render_patterns(&p);
    assert!(!pats.is_empty(), "{profile} has a [portwatch] render_log");
    let r = bench_core::portwatch::render_from_text(&pats, log)?;
    let o = r.output.unwrap_or((0, 0));
    Some((r.render.0, r.render.1, o.0, o.1))
}

fn check(c: &Case) {
    let (log, truth) = fixture(c.name);
    assert_eq!(truth["profile"], c.profile, "{}", c.name);

    // pre-window progress: every section with the port's progress lines shows a real percentage
    let mut seen = vec![];
    for (name, lines) in sections(&log) {
        let (w, shown, steps) = replay_preload(&name, &lines, c.profile);
        if w.started_s.is_none() {
            continue;
        }
        let brief = if steps.len() > 6 { format!("{:?} ... {:?}", &steps[..3], &steps[steps.len() - 3..]) } else { format!("{steps:?}") };
        let pre = if shown { Pre::Live } else {
            assert!(w.pipelines_to_warm.is_some() && w.translate_s.is_none(), "{} {name}: no percentage and no plan; shown: {brief}", c.name);
            Pre::Plan
        };
        seen.push((name, pre, brief));
    }
    let got: Vec<(&str, Pre)> = seen.iter().map(|s| (s.0.as_str(), s.1)).collect();
    assert_eq!(got, c.preload.to_vec(), "{}: pre-window progress; shown: {:?}", c.name, seen.iter().map(|s| &s.2).collect::<Vec<_>>());

    // every stats line parses
    let launch = event_t(&truth, "launch").or(event_t(&truth, "window"));
    let lc = LocalClock { utc_offset_s: 3600.0, near_s: launch.unwrap_or(0.0) };
    let cand: Vec<&str> = log.lines().filter(|l| is_stats_line(l)).collect();
    assert_eq!(cand.len(), c.stats_lines, "{}: stats lines", c.name);
    let stats: Vec<(f64, f64, f64, Option<i64>)> = cand.iter().map(|l| {
        let h = parse_stats_line(l).unwrap_or_else(|| panic!("{}: unread stats line {l}", c.name));
        let t = log_time(l, if c.local_stamps { Some(&lc) } else { None }).unwrap_or_else(|| panic!("{}: no time on {l}", c.name));
        (t, h.draws, h.ms, h.making)
    }).collect();
    assert!(stats.windows(2).all(|w| w[1].0 >= w[0].0), "{}: stats lines in time order", c.name);

    // title, world and ready from the stats line, against the run's own events
    if !stats.is_empty() {
        let from = event_t(&truth, "window").unwrap();
        let world_run = event_t(&truth, "first_3d_frame");
        let ready_run = event_t(&truth, "ready");
        let r = replay_stats(&stats, from, world_run, ready_run);
        let same = |what: &str, got: Option<f64>, want: Option<f64>| {
            let (g, w) = (got.unwrap_or_else(|| panic!("{}: no {what} from the replay (the run: {want:?})", c.name)), want.unwrap());
            assert!((g - w).abs() < 0.002, "{}: {what} at {g:.3}, the run at {w:.3} ({:+.3} s)", c.name, g - w);
        };
        let rel = |x: Option<f64>| x.map(|x| format!("{:.3}", x - from)).unwrap_or("-".into());
        eprintln!("{}: from the window, replay title {} passed {} world {} ready {}; the run's title {} passed {} world {} ready {}", c.name,
                  rel(r.title_detected), rel(r.title_left), rel(r.world), rel(r.ready), rel(event_t(&truth, "title_detected")),
                  rel(event_t(&truth, "title-passed")), rel(world_run), rel(ready_run));
        match c.title {
            Truth::Same => {
                same("title", r.title_detected, event_t(&truth, "title_detected"));
                same("title passed", r.title_left, event_t(&truth, "title-passed"));
            }
            Truth::NotBefore => {
                let w = event_t(&truth, "title_detected").unwrap();
                assert!(r.title_detected.is_none_or(|t| t >= w - 0.002), "{}: stats-line title {:?} before the frame log's {w}", c.name, r.title_detected);
            }
            Truth::None => assert!(event_t(&truth, "title_detected").is_none(), "{}", c.name),
            Truth::Fixed => assert!(event_t(&truth, "title_detected").is_none() && r.title_detected.is_some(), "{}", c.name),
        }
        match c.world {
            Truth::Same => same("world", r.world, world_run),
            Truth::NotBefore => assert!(r.world_at.is_none(), "{}: the stats line decided the world {:?} before the run's {world_run:?}", c.name, r.world_at),
            Truth::None => assert!(world_run.is_none(), "{}", c.name),
            Truth::Fixed => assert!(world_run.is_none() && r.world.is_some(), "{}: the world from the stats line now", c.name),
        }
        match c.ready {
            Truth::Same => same("ready", r.ready, ready_run),
            Truth::NotBefore => assert!(r.ready_at.is_none(), "{}: ready {:?} by the run's {ready_run:?}", c.name, r.ready_at),
            Truth::None => assert!(ready_run.is_none(), "{}", c.name),
            Truth::Fixed => assert!(ready_run.is_none() && r.ready.is_some(), "{}: ready from the stats line now", c.name),
        }
    }

    // the PortWatch render line
    assert_eq!(render(c.profile, &log), c.render, "{}: render line", c.name);
}

#[test]
fn every_port_s_real_log_replays_through_the_runner_s_detectors() {
    let mut failed = vec![];
    for c in CASES {
        if let Err(e) = std::panic::catch_unwind(|| check(c)) {
            let msg = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            failed.push(format!("{}: {msg}", c.name));
        }
    }
    assert!(failed.is_empty(), "\n{}", failed.join("\n"));
}
