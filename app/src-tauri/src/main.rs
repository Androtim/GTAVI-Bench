// SPDX-License-Identifier: GPL-3.0-or-later
// No console window on double-click; the CLI attaches to the parent console instead.
#![windows_subsystem = "windows"]

fn main() {
    std::process::exit(gtavi_bench_app::main_entry());
}
