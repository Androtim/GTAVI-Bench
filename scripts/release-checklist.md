# Release checklist

Releases are made from `master` by pushing a `v<version>` tag. The workflow
(`.github/workflows/release.yml`) tests, builds and creates a **draft** release. Nothing is public
until you press Publish.

1. **Start clean.** `git status` is clean on `master`, and CI (`ci.yml`) is green for that commit.
2. **Bump the version** in one place: `[workspace.package] version` in `Cargo.toml`. Then run
   `cargo metadata --format-version 1 > $null` so `Cargo.lock` updates. Commit both.
   (`tauri.conf.json` has no version of its own; it follows `Cargo.toml`.)
3. **Update `CHANGELOG.md`.** Add a `## [x.y.z] - YYYY-MM-DD` section with Added / Changed / Fixed (replace "Unreleased" with the date for the first release).
   Check that README.md still matches what the program does (checkboxes, folders, requirements).
4. **Test locally.**
   ```
   cargo test --workspace --release
   node --test "app/tests/**/*.test.js"
   python -m pytest -q
   .\scripts\build-release.ps1
   ```
   The build script must print the scrub check and the version check without error.
5. **Tag and push the tag.** The tag must be `v` plus the Cargo version, for example `v0.3.0`.
   Use `vX.Y.Z-rc.1` for a pre-release (the workflow marks it as one).
   ```
   git tag -a v0.3.0 -m "GTAVI-Bench 0.3.0"
   git push origin v0.3.0
   ```
6. **Wait for the `release` workflow.** It refuses a tag that differs from `Cargo.toml` or has no
   changelog entry. On success there is a draft release with `GTAVI-Bench.exe` and `SHA256SUMS`.
   The test `path_player_on_fake_game_smooth_untorn_and_restored` checks its limits against the
   write gap it measures, so load does not fail it. On a quiet machine,
   `GTAVI_BENCH_STRICT_TIMING=1` also checks the nominal 500 writes a second.
   The test `records_a_fake_game_window_on_a_private_desktop` bounds the recorder's CPU a frame and
   accounts for every tick, so dropped frames under load do not fail it; the same variable also
   asserts the recorder's own `cost_high` threshold and the nominal frame count.
7. **Verify the draft.** Download both assets and check:
   ```
   Get-FileHash .\GTAVI-Bench.exe -Algorithm SHA256
   Get-Content .\SHA256SUMS
   ```
   The hashes must be equal, and `SHA256SUMS` must have exactly one line, `<sha256>  GTAVI-Bench.exe`.
   Run `.\GTAVI-Bench.exe --version` (through `Start-Process -Wait -NoNewWindow`) and `selftest`.
   Search the exe for the build machine's paths if you want a second opinion: the build script
   already does it.
8. **Publish.** Edit the draft, check the notes (taken from the changelog), then press Publish.
   Updates only see published releases.
9. **After publishing.** On a machine with the previous release, press **Check for updates** and
   confirm that the update installs and the new version starts. If it fails, delete the release
   and fix forward with a new patch version.
