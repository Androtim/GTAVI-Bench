// SPDX-License-Identifier: GPL-3.0-or-later
//! GTAVI-Bench desktop app: a Tauri v2 window over the [`service::Service`] trait, and the same
//! executable as a command line when started with arguments.

pub mod activity;
pub mod cli;
pub mod clues;
pub mod commands;
pub mod dto;
pub mod elevate;
pub mod maps;
pub mod mock;
pub(crate) mod prewarmrun;
pub mod platform;
pub(crate) mod portdirs;
pub mod real;
pub mod resultfile;
pub mod retention;
pub mod runner;
pub mod saves;
pub mod selftest;
pub mod service;

use std::sync::Arc;

pub const TITLE: &str = concat!("GTAVI-Bench ", env!("CARGO_PKG_VERSION"));

/// The service the app uses: bench-core + bench-win. (The mock stays for the UI tests.)
pub fn default_service() -> Arc<dyn service::Service> {
    Arc::new(real::RealService::new())
}

/// The Tauri builder with plugins, state and commands, but no window (tests use it too).
pub fn builder<R: tauri::Runtime>(builder: tauri::Builder<R>, svc: Arc<dyn service::Service>) -> tauri::Builder<R> {
    commands::register(builder.plugin(tauri_plugin_dialog::init()).manage(commands::AppState::new(svc)))
}

/// Open the window and run until it closes.
pub fn run_gui(svc: Arc<dyn service::Service>) -> i32 {
    if platform::webview2_version().is_none() {
        platform::message_box(TITLE, &platform::webview2_missing_text());
        return 1;
    }
    // old runs' raw files and videos go (docs/DESIGN.md, "Disk use"), in the background
    let sweeper = svc.clone();
    std::thread::spawn(move || sweeper.sweep_old_runs());
    let result = builder(tauri::Builder::default(), svc)
        .setup(|app| {
            // an elevated instance (the launcher's "Run with elevated privileges", or started as administrator) says so
            let title = if bench_win::etw::elevated() { format!("{TITLE}{}", elevate::TITLE_SUFFIX) } else { TITLE.to_string() };
            let w = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
                .title(title)
                .inner_size(760.0, 880.0)
                .min_inner_size(520.0, 560.0)
                .visible(false) // shown by the page once it has rendered (no white flash in dark mode)
                .build()?;
            // Fallback: show the window even if the page never calls ui_ready.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(3));
                let _ = w.show();
            });
            Ok(())
        })
        .run(tauri::generate_context!());
    match result {
        Ok(()) => 0,
        Err(e) => {
            platform::message_box(TITLE, &format!("The window could not be opened: {e}"));
            1
        }
    }
}

/// The program: arguments -> CLI on the parent console; none -> the window.
pub fn main_entry() -> i32 {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // an elevated relaunch from the launcher: the unelevated instance's %LOCALAPPDATA%,
    // GTAVI_BENCH_HOME and working folder first (one thread so far, nothing has read them), so the
    // config, caches, results folder and the game's environment are the same; then the window
    let elevated_from = elevate::Handoff::parse(&args);
    let changed = elevated_from.as_ref().map(|h| h.apply()).unwrap_or_default();
    if let Some(h) = &elevated_from {
        elevate::set_start(h.clone());
    }
    // first: a panic anywhere leaves crash-<time>.log in the tool's home (and the run folder)
    bench_win::crashguard::install(&platform::user_dir(), env!("CARGO_PKG_VERSION"));
    if !changed.is_empty() {
        let dir = platform::user_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("elevated-start.txt"), format!("the elevated instance took the launcher's values:\n{}\n", changed.join("\n")));
    }
    // After a self-update: the new exe's first start deletes the previous one (`<exe>.old`).
    if let Ok(exe) = std::env::current_exe() {
        let _ = bench_win::updater::finish_update(&exe, env!("CARGO_PKG_VERSION"));
    }
    // Up to 0.2 the tool's files sat directly in %LOCALAPPDATA%\GTAVI-Bench: move them into app\.
    let _ = platform::migrate_legacy_user_dir();
    let svc = default_service();
    if args.is_empty() || elevated_from.is_some() {
        return run_gui(svc);
    }
    use std::io::Write;
    // Output redirected to a pipe or a file (scripts, the updater's `--version` probe): write there.
    if platform::stdout_redirected() || platform::attach_parent_console() {
        let code = cli::run(svc.as_ref(), args, &mut std::io::stdout(), &mut std::io::stderr());
        let _ = std::io::stdout().flush();
        return code;
    }
    // No console (started from Explorer or a shortcut with arguments): the output goes to
    // last-command.txt beside the remembered settings, as the Python tool did.
    let (mut out, mut errs) = (Vec::new(), Vec::new());
    let code = cli::run(svc.as_ref(), args.clone(), &mut out, &mut errs);
    let dir = platform::user_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut text = format!("GTAVI-Bench {} {}\n", env!("CARGO_PKG_VERSION"),
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "));
    text.push_str(&String::from_utf8_lossy(&out));
    text.push_str(&String::from_utf8_lossy(&errs));
    text.push_str(&format!("exit code {code}\n"));
    let _ = std::fs::write(dir.join("last-command.txt"), text);
    code
}
