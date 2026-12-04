// SPDX-License-Identifier: GPL-3.0-or-later
//! The launch plans of the ports the owner builds (Darner, longroad, ReVIctory, HITMAN-V7,
//! Leonida/mandy): isolated from the user's own data, a play log the tool can read, a title press,
//! and a camera the tool can pin. From the profiles alone (nothing is started).

use bench_core::defs::{self, Source};
use bench_core::layers::{self, LaunchPaths};
use indexmap::IndexMap;

const RUN: &str = r"C:\out\run1";
const HOME: &str = r"C:\cache\home-x";

fn plan(id: &str) -> (layers::Profile, layers::LaunchPlan, layers::LaunchExtras) {
    let src = Source::embedded();
    let all = layers::load_profiles(&src).unwrap();
    let p = all.get(id).unwrap_or_else(|| panic!("no profile {id}")).clone();
    let preset = defs::load_preset("series-x-default", &src).unwrap();
    let res = layers::resolve(&preset, &IndexMap::new());
    let paths = LaunchPaths { layer_exe: r"D:\layers\x\target\release\x.exe", game_exe: r"F:\G\game_scarlett_master.exe", run_dir: RUN,
        cache_dir: r"C:\cache\standard-x", save_dir: Some(r"C:\out\run1\data"), home_dir: Some(HOME) };
    let lp = layers::launch_plan(&p, &res.settings, &paths, None);
    let ex = layers::launch_extras(&p, &paths);
    (p, lp, ex)
}

fn common(id: &str, prefix: &str) -> (layers::Profile, layers::LaunchPlan, layers::LaunchExtras) {
    let (p, lp, ex) = plan(id);
    assert!(lp.supported, "{id}");
    // isolation: LOCALAPPDATA in the tool's home, which is made before the start; the user's own
    // switches scrubbed; the port starts in the run folder
    assert_eq!(lp.env.get("LOCALAPPDATA").map(String::as_str), Some(r"C:\cache\home-x/localappdata"), "{id}");
    assert!(ex.make_dirs.iter().any(|d| d == r"C:\cache\home-x/localappdata"), "{id}");
    assert!(ex.scrub_env.iter().any(|s| s == &format!("{prefix}_")), "{id}: {:?}", ex.scrub_env);
    assert_eq!(ex.cwd.as_deref(), Some(RUN), "{id}");
    // no variable names the user's own layer data
    for (k, v) in &lp.env {
        let v = v.to_lowercase();
        assert!(!v.contains(r"\victory") || v.contains("home-x") || v.contains("run1"), "{id}: {k}={v}");
    }
    // the save is the run's own copy, the cache the tool's
    assert!(lp.env.values().any(|v| v == r"C:\out\run1\data"), "{id}");
    assert!(lp.env.values().any(|v| v == r"C:\cache\standard-x"), "{id}");
    // the camera can be pinned (external, by the camera map), with a log cross-check for the base
    assert!(p.has("camera_pin") && p.has("clock_pin"), "{id}");
    let rx = regex::Regex::new(p.data["camera"]["base_log_regex"].as_str().unwrap()).unwrap();
    let line = format!("image mapped base=0x7ffb7d5b0000 preferred=0x140000000 path=C:\\h\\{}-image-b99f876b74d4a77f.dll", prefix.to_lowercase());
    assert_eq!(rx.captures(&line).map(|c| c[1].to_string()).as_deref(), Some("0x7ffb7d5b0000"), "{id}: {line}");
    (p, lp, ex)
}

#[test]
fn darner_plan() {
    let (p, lp, ex) = common("darner", "DARNER");
    assert_eq!(lp.argv[1], "play");
    for want in ["DARNER_KEYS_FILE=C:\\out\\run1/keys.txt", "DARNER_BENCH_CSV=C:\\out\\run1/frames.csv", "DARNER_WARMUP_RESTART=0",
                 "DARNER_MOUSE_CAPTURE=0", "DARNER_ADVISOR_FIRST=0"] {
        assert!(lp.argv.iter().any(|a| a == want), "{want}: {:?}", lp.argv);
    }
    assert_eq!(lp.env["DARNER_HOME"], HOME);
    assert_eq!(lp.env["DARNER_UPDATE_CHECK"], "0");
    assert!(ex.scrub_env.contains(&"VICTORY_".to_string()), "Darner copies VICTORY_* into DARNER_*");
    assert_eq!(p.data["launch"]["play_log_stdout"], "Log: ");
    assert!(lp.files.contains_key("darner_keys_file") && lp.files.contains_key("darner_bench_csv"));
    assert_eq!(p.data["frame_log"]["kind"], "csv-header");
    assert_eq!(p.data["launch"]["runtime"]["env"], "DARNER_STREAMLINE_DIR");
}

/// Darner's "Warm shaders and run" translates only (its `shaders` command, with the launch's
/// `--set` pairs for the translation's key); play's first-start preload of every pipeline in the
/// book (DARNER_FIRST_START_PRELOAD=1: `darner preload --all`, 76,631 to make in run
/// 20261204-174101) only with the opt-in. Its preload window is never the game window.
#[test]
fn darner_warm_and_run_translates_only() {
    use bench_core::prewarm::{Mode, Spec};
    let (p, _, _) = plan("darner");
    assert_eq!(p.data["launch"]["preload_window_classes"], serde_json::json!(["DarnerPreload"]));
    let s = Spec::from_profile(&p.data).unwrap();
    assert_eq!(s.mode, Mode::Commands);
    assert!(s.full_available && !s.full);
    assert_eq!(s.commands.len(), 1);
    assert_eq!((s.commands[0].name.as_str(), s.commands[0].args.clone()), ("shaders", vec!["shaders".to_string(), "{game_dir}".into()]));
    assert!(s.commands[0].launch_set_env && !s.commands[0].needs_book);
    assert!(s.set.is_empty() && s.omit_set.is_empty(), "no first-start preload: {:?}", s.set);
    assert!(s.requires_exe_string.is_none());
    let f = Spec::from_profile_with(&p.data, true).unwrap();
    assert_eq!(f.mode, Mode::PlayPreload);
    assert!(f.full && f.commands.is_empty());
    assert_eq!(f.set, vec![("DARNER_FIRST_START_PRELOAD".to_string(), "1".to_string())]);
    assert_eq!(f.omit_set, vec!["DARNER_WARMUP_RESTART".to_string()]);
    assert_eq!(f.requires_exe_string.as_deref(), Some("has no pipelines made for this version"));
    // the others keep theirs: longroad translates only too; VIctory's play preload makes only the
    // pipelines earlier runs drew with once a used list of 1000 exists (main.rs preload_used)
    assert_eq!(Spec::from_profile(&plan("longroad").0.data).unwrap().mode, Mode::Commands);
    assert_eq!(Spec::from_profile(&plan("victory").0.data).unwrap().mode, Mode::PlayPreload);
}

#[test]
fn longroad_plan() {
    let (p, lp, _) = common("longroad", "LONGROAD");
    assert!(lp.argv.iter().any(|a| a == "LONGROAD_WARMUP_RESTART=0"), "no self-restart: {:?}", lp.argv);
    assert!(lp.argv.iter().any(|a| a == "LONGROAD_KEYS_FILE=C:\\out\\run1/keys.txt"));
    assert_eq!(lp.env["LONGROAD_HOME"], HOME);
    assert_eq!(p.data["launch"]["play_log_stdout"], "Log: ");
    assert!(p.has("key_file_input"));
}

#[test]
fn revictory_plan() {
    let (p, lp, ex) = common("revictory", "VICTORY");
    assert_eq!(&lp.argv[1..], ["run", r"F:\G\game_scarlett_master.exe", "--execute", "--console", "series-x"]);
    assert!(ex.play_log_is_stdout);
    assert_eq!(lp.env["VICTORY_STATS_LOG"], "1", "its 5 s line is off unless asked for");
    assert!(!lp.env.contains_key("VICTORY_KEYS_FILE") && !lp.env.contains_key("VICTORY_HOME"));
    // its own runner presses A until the player is in the world, and then does nothing more
    assert_eq!(lp.env["VICTORY_BENCH"], r"C:\out\run1/layer-bench.toml");
    let (path, text) = &ex.write_files[0];
    assert_eq!(path, r"C:\out\run1/layer-bench.toml");
    assert!(text.contains("auto_exit = false") && text.contains("type = \"wait_world\"") && text.contains("press_a = true"), "{text}");
    assert!(!p.has("key_file_input"));
    assert!(p.data["launch"]["self_title_press"].as_str().is_some_and(|s| !s.is_empty()), "the port presses A itself");
}

#[test]
fn hitman_plan() {
    let (p, lp, ex) = common("hitman-v7", "VICTORY");
    assert!(ex.play_log_is_stdout);
    assert_eq!(lp.env["VICTORY_LOG"], "info");
    assert_eq!(lp.env["VICTORY_DLSS"], "1");
    assert_eq!(lp.env["VICTORY_DLSS_MODE"], "quality");
    assert!(lp.env["VICTORY_KEYS"].starts_with("15:Enter,20:Enter"), "the timed title presses");
    assert!(!lp.env.contains_key("VICTORY_KEYS_FILE"));
    assert!(lp.mapping.unsupported.is_empty(), "{:?}", lp.mapping.unsupported);
    assert!(!p.has("key_file_input"));
    assert!(p.data["launch"]["self_title_press"].as_str().is_some_and(|s| !s.is_empty()), "the port presses A itself");
}

#[test]
fn leonida_plan() {
    let (p, lp, ex) = common("leonida", "LEONIDA");
    assert!(ex.play_log_is_stdout);
    assert_eq!(lp.env["LEONIDA_OUTPUT"], "2560x1440");
    // the key file and the per-frame file go through its environment: the tool still makes/reads them
    assert_eq!(lp.files.get("leonida_keys_file").map(String::as_str), Some(r"C:\out\run1/keys.txt"));
    assert_eq!(lp.files.get("leonida_frame_times").map(String::as_str), Some(r"C:\out\run1/frame-times.txt"));
    assert_eq!(p.data["frame_log"]["kind"], "frame-epoch-us");
    assert_eq!(p.data["launch"]["runtime"]["flag"], "DLSS_UNAVAILABLE");
}

#[test]
fn scrubbed_environment() {
    let parent = vec![("Path".to_string(), "C:\\W".to_string()), ("VICTORY_DLSS".into(), "1".into()), ("darner_home".into(), "X".into()),
                      ("LOCALAPPDATA".into(), "C:\\U\\AppData\\Local".into())];
    let mut set = IndexMap::new();
    set.insert("LOCALAPPDATA".to_string(), "C:\\cache\\home\\localappdata".to_string());
    set.insert("DARNER_HOME".to_string(), "C:\\cache\\home".to_string());
    let env = layers::scrubbed_env(parent.clone(), &["VICTORY_".into(), "DARNER_".into()], &set).unwrap();
    assert_eq!(env, vec![("Path".to_string(), "C:\\W".to_string()), ("LOCALAPPDATA".into(), "C:\\cache\\home\\localappdata".into()),
                         ("DARNER_HOME".into(), "C:\\cache\\home".into())]);
    assert!(layers::scrubbed_env(parent, &[], &set).is_none());
}

#[test]
fn owner_builds_name_their_commit() {
    // run.json layer.version: the owner-built executables are known by their hash (owner-layers/README.md)
    let src = Source::embedded();
    let all = layers::load_profiles(&src).unwrap();
    for (id, sha, commit) in [
        ("darner", "51156bb24a2c56a79ed666c407c714e58de01d29c647c522a03182bcfe73ed04", "8a7ff4c02b9616a2a772b2a1389b94cb1d361390"),
        ("longroad", "fd1d78f981d2de049d7e867b63728c46b63ac3bb758c1f0d1fc2e29e0ebf57d0", "87feabed8efd2c7879181cf007f2d049db961648"),
        ("revictory", "824832b675082e93e0acd6675f7630732f33b4a9828dcb416f7e88878b4a3001", "631b2ed4f2c3e41b7115198913c857a9310389c7"),
        ("hitman-v7", "7ff846e20f2d3cc3b44ab143100e1ab087f92f997bb298a8e50462728e8f311e", "b8012aca69653ba7f77af5255168151aa8544f70"),
        ("leonida", "bc62e6bf5da527678b6cc7bd3aa13c1ae290ad6338c0b7bd23dbbcd728926adf", "d9b618f10150f275c30088e4769c1acbf1d8d689"),
    ] {
        let p = &all[id];
        let known = bench_core::builds::profile_builds(id, &p.data);
        let v = bench_core::builds::layer_version(&serde_json::json!({}), sha, &known);
        assert_eq!((v["commit"].as_str(), v["how"].as_str()), (Some(commit), Some("known-build")), "{id}");
        // the table belongs to its own variant only
        for other in ["darner", "longroad", "revictory", "hitman-v7", "leonida"].iter().filter(|o| **o != id) {
            assert!(!bench_core::builds::profile_builds(other, &all[*other].data).iter().any(|b| b.sha256 == sha), "{other} has {id}'s build");
        }
    }
}
