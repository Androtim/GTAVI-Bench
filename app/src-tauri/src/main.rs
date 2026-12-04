// SPDX-License-Identifier: GPL-3.0-or-later
// No console window on double-click; the CLI attaches to the parent console instead.
#![windows_subsystem = "windows"]

/// The system allocator, plus a slow path for a failed allocation (defect 33: the commit limit was
/// reached during a run and Rust aborted the app): bench_win::crashguard.
#[global_allocator]
static ALLOC: bench_win::crashguard::GuardAlloc = bench_win::crashguard::GuardAlloc;

fn main() {
    std::process::exit(gtavi_bench_app::main_entry());
}
