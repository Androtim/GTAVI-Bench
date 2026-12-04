# Rust port: `crates/bench-core` (worker port-core)

A pure, platform-independent Rust library porting the Python logic of `gtavi_bench/`. No Windows
APIs; the only file access is `std::fs` in `runfolder` (reading a recorded run folder) and the
optional on-disk definitions overlay (`defs::Source::dir`). Clue extraction for detection and the
cache-folder listing are the platform crate's job.

- Build and test: `cd crates/bench-core && cargo test` (standalone crate, own `Cargo.lock`, `target/` ignored).
- Definitions (`presets/`, `scenarios/`, `paths/`, `adapters/`, `schema/`, `saves/first.sha256`) are
  embedded at compile time from the repository root (`include_dir!`, `include_str!` with `../../`).

## Golden tests

`tests/golden/gen_golden.py` runs the Python implementation (the specification) and writes the
expected outputs into `tests/golden/`; `tests/golden.rs` makes the Rust code reproduce them:

| golden | covers |
|---|---|
| `stats.json` | `frame_stats` (4 series + empty), `summary_stats` (incl. a 0-frame and a 1-frame line), `series_stat` at 0-3 digits |
| `definitions.json` | every preset (ref, abstract settings), plans/shots/checks of `standard` and the kitchen fixture, every profile (merged data, capability matrix and lines, save switch), `resolve` and `map_settings` for every preset x 4 override sets x every profile, launch plans, override errors, `expand` |
| `framelogs.json` | stats-line parsing (incl. "being made"), `csv-header`, `frame-epoch-us`, `present-trace` |
| `ready.json` | the ready detector on 7 stats-line sequences and a per-frame run |
| `shadercache.json` | `classify` on 11 cache listings (missing, empty, book only, warm, stamps, no kind, small), `settings_key`, `compiles_in` |
| `detect.json` | 19 detection cases (each family by its strings, name-only, inferred fork, conflicting clues, unrelated, source trees with and without a build, helper, missing, empty): the extracted `Clues`, `Detection.record()` and the support indicator |
| `report-*.json`, `summary-*.md`, `compare-*.md` | reports from the sanitised legacy run, a synthetic native run (`synthetic-run/`) and the same with overrides; their Markdown summaries; both comparisons |

Integers and strings match exactly; floats within a relative tolerance of 1e-9 (in practice they
are identical: Python's compensated `sum()`, `round()`, `repr()` and `statistics.median` are
reproduced in `pyfmt`). Summaries and comparisons match byte for byte. Regenerate with
`python crates/bench-core/tests/golden/gen_golden.py` from the repository root after a Python change.

## Public API

All types are `serde` (de)serialisable.

| module | items |
|---|---|
| `defs` | `Source` (`embedded()`, `dir(root)`: a definitions folder, falling back to embedded), `Loaded` (`reference()`), `load_preset/load_scenario/load_path(ident, &Source)`, `check_preset`, `check_path_semantics`, `check_shots`, `path_shots`, `plan(&path) -> Vec<TimelineEntry>` (the fixed shot timeline, `MAX_FIXED_LENGTH_S` = 240), `validate_against(doc, schema_name)` (jsonschema, draft 2020-12), `save_manifest("first")`, `schema_text` |
| `presets` | base presets are the embedded `presets/` (locked; `base_names`, `base_match`, `is_base`, `shadow_message`: a definitions-folder preset with a base name is rejected), `CustomStore` (`<dir>/<name>.toml`: `names`, `load`, `create(name, base)`, `edit(name, changes)` (bumps the revision), `rename`, `delete`), `load_any(name, src, store)`, `canonical_settings` / `settings_hash` (DESIGN.md, "Presets"), `preset_block(preset, resolved)` (the report's `run.preset` kind/name/settings_hash/based_on) |
| `layers` | `Profile` (`capabilities`, `has`, `supports_setting`, `launchable`, `capability_matrix`), `load_profiles` (ids and aliases; `[[variant]]` merge, `{P}`/`{p}` substitution), `distinct_profiles`, `get_profile`, `infer_fork`, `SETTINGS`, `parse_value`, `parse_overrides(["k=v"])`, `overrides_from_value`, `resolve(&preset, &overrides) -> Resolved` (`settings`, `overrides`, `custom()`), `map_settings -> Mapping` (channels menu/set/env/cli, applied, unsupported, uncontrolled), `launch_plan(&profile, &settings, &LaunchPaths, argv_override) -> LaunchPlan`, `expand`, `save_env`, `capability_lines`, `effective_settings(&profile, &ReadbackInput)`, `compare_settings` |
| `detect` | `Clues` (+ `Entry`, `ExeClues`, `GitClues`), `needles(prefixes, &Source)`, `scan(bytes, needles)`, `env_prefixes(bytes)`, `detect(&Clues, &Source) -> Detection` (`record()`), `Host`, `host_problems`, `support(&Detection, &Host, folder_display, exe_sha256) -> Support` (level/color/word/reasons/suggestion/details) |
| `stats` | `FrameStats`, `Hitch`, `Stutter`, `SummaryLine`, `SeriesStat`, `percentile`, `low_fps`, `stutter_events`, `frame_stats`, `summary_stats`, `empty_stats`, `series_stat`, **`FramegenStats` / `framegen_stats(rendered_ms, displayed_ms)`** (rendered vs displayed series, generated count, ratio; stored in the report since schema 1.2.0: `framegen` per segment, shot and run) |
| `framelogs` | `StatsLine`, `parse_stats_line`, `read_csv_header`, `read_frame_epoch_us`, `read_present_trace`, `read(kind, text, spec, origin)` |
| `ready` | `Criteria`, `ReadyDetector` (`compiling`, `feed`, `checks`) |
| `shadercache` | `CacheListing` / `CacheEntry` (input), `classify(&listing, spec, settings, layer_exe_sha256, label)`, `stamp(...)` (what to write after a run), `settings_key`, `banner`, `needs_attention`, `CompileLine`, `compiles_in` |
| `runfolder` | `load(folder, hash_video) -> RunData` (native `gtavi-bench/run/1` and legacy layouts), `scrub`, `parse_switch_line`, `sha256_file` |
| `report` | `Report` (= `serde_json::Value`; the schema is the contract), `BuildOptions` (layer, t0, game_build, overrides, output, git_commit, generated_at), `build(&RunData, &scenario, &path, &preset, &Source, &BuildOptions)`, `validate` (schema + semantic checks), `semantic_errors`, `report_from_run(dir, scenario, &Source, preset, hash_video, &opt) -> (Report, errors)`, `COLLECTORS` |
| `summarize` | `summarize(&report) -> String` (Markdown), `compare(&a, &b) -> String`, `caveats` |
| `campath` | Rust only (no Python counterpart): the path player's plan. `Pose`, `derive(base, spec)` (camera-path 1.2.0 `derive`), `resolve_poses(path_poses, map_bytes, extra)`, `Interp`, `Move` (Catmull-Rom/linear position, slerp orientation, one sector), `CameraPlan::build(timeline, interp_of, poses)` / `at(t)`, `deviation`, `describe`, `ScoutParams` / `scout_survey` (DESIGN.md, "Path player", "Scouting survey") |
| `presents` | Rust only (no Python counterpart): the present tracker of the tool's own ETW capture. Event layouts (`LAYOUTS`, checked against the system's manifests by bench-win's `etw::check_layouts`), `decode`/`encode`, `Tracker` (`feed`, `drain`, `finish_all`: DXGI calls, DxgKrnl mode and scan-out, Win32k composition tokens to displayed/discarded/unknown), `presents_csv`/`read_presents_csv`, `counts`, `synthetic_composed_flip` (test events) (DESIGN.md, "Present capture") |
| `pyfmt` | Python-compatible `round`, `repr_f64`, `py_str`, `py_eq`, `pysum`, `median` |

## Notes for the integrator

- **Clues extraction (bench-win)** must follow `clues_for` in `gen_golden.py`: `folder` = the
  file's folder or the folder; `entries` = every path under it to depth 4 (rel, `/`, dir flag,
  mtime); `source_up`/`source_entries` = the first of the 3 parents with `Cargo.toml` or `crates/`
  and its listing; `texts` = `README.md` of the source tree; `exes` = every `*.exe` in `entries`:
  bytes read (never executed), `env_prefixes = detect::env_prefixes(bytes)`,
  `found = detect::scan(bytes, &detect::needles(&env_prefixes, &src)?)`, PE `pdb` and
  `version_resource` (bench-win), `bytes` = length; `found: None` when the file is unreadable
  (empty or too large); `git` from `.git` files of the folder or its nearest parent (commit, ref,
  reflog `moved_s`); `package_version` from the source tree's `Cargo.toml`/`apps/*/Cargo.toml`.
  `support()` takes the folder's display path to build the "use ... instead" suggestion, and the
  exe's SHA-256 only when the profile lists `verified_sha256` (none does today).
- `detect.build_stamp_regex` (no profile uses it) is not ported.
- Shader cache: bench-win lists the cache folder recursively into `CacheListing`, parses the
  stamp file (`shadercache::STAMP`) and, for the VIctory warm-up marks, supplies
  `warm_marks = Some((count, "match"|"mismatch"|"unknown"))` (BLAKE3 of the layer exe, first 16 hex).
- Report output keeps the Python key order (`serde_json` `preserve_order`).
- `generated_utc` uses `BuildOptions.generated_at` (default now); `generator.git_commit` is
  `BuildOptions.git_commit` (the Python asks git or the frozen build info).
- Collectors registry and the generator version (`0.1.0`) are constants in `report.rs`.
