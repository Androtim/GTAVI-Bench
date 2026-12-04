# Layer coverage map

Which compatibility layers GTAVI-Bench recognises, how it drives each family, and what is missing.
Static: built from reading the layers' files (read only, never built or run by this project) and
from the tool's own detection run over them (`python -I scripts/layer_survey.py <folders>`). Nothing
here is verified in game unless the row says so. Profiles live in `adapters/*.toml`; the schema and
the detection rules are in [DESIGN.md](DESIGN.md#layer-profiles-detection-and-capabilities).

Survey of 2026-12-04 (`layercompat`), 79 public repositories (the reference clones of the GTAVI
research library) and the six layers the owner builds from source (`GTAVI-owner-layers`).

## Status words

| Status | Meaning for a run |
|---|---|
| **supported** | detected with high confidence, every PortWatch/Series X setting mapped, per-frame frame times, camera pin, validated by a Bench run (`reference`) |
| **partial** | detected and launchable; something is missing and the launcher says what (typical: 5 s average frame times only, a setting left to the layer, no key file) |
| **unsupported** | recognised, but a run is refused (no launch interface, wrong OS/GPU, not playable) |
| **unknown** | no profile matches: the launcher shows "Not a known compat layer" |

"Partial" is never shown as supported: the launcher lists the missing pieces
(`SETTINGS_UNCONTROLLED`, `APPROXIMATE_FRAME_TIMES`, `CAPABILITY_MISSING`, ...).

## Families

All but four of the repositories descend from the same root project (Marvisak/VIctory; see the
research library's `compat-layer/REPO-ANCESTRY.md`). What matters to the tool is not the history but
the **interface**: the front-end (`play` with a settings menu file, or `run` with environment
variables only), the switch prefix, the frame-time source and the title-screen input.

| Family (profiles) | Launch | Settings channel | Cache redirect | Shader preload | Frame times | Title press | Status |
|---|---|---|---|---|---|---|---|
| **VIctory play + frame log** (`victory`) | `victory.exe play <game>` | menu file in `VICTORY_HOME` + `--set` | `VICTORY_CACHE_DIR` | `play-preload` (gated on the exe text "has no pipelines made for this version") | `VICTORY_BENCH_CSV` per frame | key file `VICTORY_KEYS_FILE` | supported (reference) |
| **VIctory play, no frame log** (`victory-menu`, `victory-intel`) | as above | as above | `VICTORY_CACHE_DIR` | none (unverified per fork: see open items) | 5 s stats line | key file | partial |
| **Renamed play forks** (`darner`, `sixmoon`, `longroad`, `blackbebe`, inferred `<P>`) | `<p>.exe play <game>` | `--res/--dlss/--framegen/--fg-type/--fps` + `--set` | `<P>_CACHE_DIR` | Darner `play-preload` + `DARNER_FIRST_START_PRELOAD`; longroad `LONGROAD_PRELOAD`; others none | Darner `DARNER_BENCH_CSV` (host clock); others 5 s line | key file `<P>_KEYS_FILE` | Darner supported (reference); others partial |
| **VIctory env lineage** (`victory-env`, `victory-base`, `hitman-v7`, `revictory`, `victory-fsr4k`, `victory-xess`, `victory-bogdy`, `victory-xmem`) | `victory.exe run <game> --console <x> --execute` | environment only (`VICTORY_*`), per fork | `VICTORY_CACHE_DIR` | HITMAN-V7 and ReVIctory: `shaders` + `warm --used` commands; others none | 5 s stats line (stdout/stderr) | key file where the exe has `VICTORY_KEYS_FILE`; HITMAN timed `VICTORY_KEYS`; ReVIctory its own `VICTORY_BENCH` script | partial; xmem unsupported on Windows |
| **Leonida lineage** (`leonida`, `jaxe`, `jaxe-amd`) | `<p>.exe run <game> --execute` | `LEONIDA_*`/`JAXE_*` environment | `<P>_CACHE_DIR` | `shaders` + `warm --used` | `LEONIDA_FRAME_TIMES` per frame (epoch µs); jaxe-amd CSV | key file (held-state format); jaxe-amd timed `JAXE_KEYS` | partial (unverified) |
| **Own front-ends** (`vesper`, `leila`, `nova`) | not described | – | – | – | – | – | unsupported (stub) |
| **Independent layers** (`openscarlett`, `fitgirl`) | – | – | – | – | – | – | unsupported (not playable) |

Every launchable family gets the same isolation: the layer's home, cache and save copy in the
tool's folders, `LOCALAPPDATA` redirected for the env lineage, the user's own `<P>_*` variables
removed, the run folder as working folder. The camera and clock pin are the tool's own (the title
image is found in the process by the camera map's bytes) and work the same on every family.

### Settings for PortWatch (3840x2160, upscaler Quality, FG off, RT off, Series X)

| Profile | Output 3840x2160 | DLSS Quality (NVIDIA) | FSR Quality (AMD) | XeSS Ultra Quality (Intel) | FG off | RT off | Series X |
|---|---|---|---|---|---|---|---|
| `victory`, `victory-menu` | menu `{P}_MENU_RES=4k` | menu | refused (no FSR upscaler) | refused | yes | yes | yes |
| `darner`, `sixmoon`, `longroad`, `blackbebe` | `--res 4k` | `--dlss quality` | refused | refused | yes | yes | yes |
| `victory-intel` | menu | menu | refused | refused (XeSS stops at Quality) | yes | yes | yes |
| `hitman-v7` | refused at the output check unless the desktop is 3840x2160 | `VICTORY_DLSS=1`, `VICTORY_DLSS_MODE` | refused | refused | left to the layer | `VICTORY_BVH_BUILDER` unset | `--console` |
| `revictory` | `VICTORY_OUTPUT` (FSR draws 3840x2160) | not driven (uncontrolled) | `VICTORY_FSR_4K=quality` + `VICTORY_DLSS=0` | refused | left to the layer | yes | `--console` |
| `victory-fsr4k` | 3840x2160 under FSR | refused | `VICTORY_FSR_4K=quality` | refused | left to the layer | yes | `--console` |
| `victory-xess` | not found | refused | refused | `VICTORY_XESS_QUALITY=ultra_quality` | left to the layer | yes | `--console` |
| `victory-env` | `VICTORY_OUTPUT` | per fork (see `[setting_evidence]`) | refused | refused | left to the layer | yes | `--console` |
| `victory-base` | refused at the output check unless the desktop is 3840x2160 | per fork (see `[setting_evidence]`) | refused | refused | left to the layer | yes | `--console` |
| `leonida`, `jaxe` | `<P>_OUTPUT` | `<P>_DLSS_QUALITY=quality` (value names unverified) | refused | refused | yes (no switch set) | yes (no switch set) | `--console series-x` |
| `jaxe-amd` | `JAXE_OUTPUT` | refused | `JAXE_FSR_4K` | refused | yes | yes | yes |

"Refused" means the PortWatch gate stops the run with the reason before it starts; it never
substitutes another upscaler or mode.

## Repositories

Detection on the source tree alone (no build inside: the clones' binaries were removed). A
published release or a build is detected from the executable's strings instead, which is more
precise (see DESIGN.md "Release folders").

"Before" is the survey on integration `63fd50f` (`python -I scripts/layer_survey.py --json`, one
`detect()` per folder, no cache). "After" for the rows marked *expected* follows from the new
source-tree marks in `adapters/victory-env.toml` and was not re-surveyed: reads of the clone disk
were paused during the owner's game tests. Every clone reports "This is source code, not a build",
so the status below is the profile's status once a build of that clone is picked.

Coverage of the 79 repositories, by the profile's status:

| | Before | After (expected) |
|---|---|---|
| supported (reference profile: `victory`, `darner`) | 11 | 11 |
| partial (`victory-base`, `victory-menu`, `victory-env`, `blackbebe`, `longroad`) | 37 | 36 |
| partial, unverified (`victory-fsr4k`, `leonida`, `victory-intel`, `victory-xess`, `jaxe-amd`, `sixmoon`, `victory-bogdy`, `hitman-v7`, `revictory`) | 20 | 18 to 20 |
| unsupported (stubs `nova`, `vesper`; `openscarlett`, `fitgirl`; `victory-xmem` on Windows) | 4 | 5 to 7 |
| unknown | 7 | 7 |

All 79 were recognised as *some* profile or as unknown before; what changes is that three to six
repositories stop being scored as a wrong sibling. Detection confidence on a source tree alone is
"low" for every clone except `kilo-nvidia` (its own exe strings are known); a build raises it to
"high" from the exe strings.

| Profile (before) | Repositories | After | Missing for "supported" |
|---|---|---|---|
| `victory` (reference) | 0Arbor0-Arbor-mix, Broadside-RT, DuskHound-4070, LinkoArts-build, VIbecoded-NVIDIA, VIctory-Hydra, VIctory-MA, VIctory-NVIDIA, VIctory-SandBar, kilo-nvidia | same | nothing on a build that has `VICTORY_BENCH_CSV`; a fork without it falls to `victory-menu` |
| `victory-menu` | MiniVI, NVIctory, VIctory-Nvidia-Fire, VIctory-cycle-vi, Victory-Nvidia-optimized-orig, Whiplash-NVIDIA, fxceless-victory, miranda, victory-stas, victory-tapin | same | per-frame frame log; shader preload not declared (unverified per fork) |
| `victory-intel` | VIctory-INTEL | same | per-frame frame log; XeSS Ultra Quality |
| `victory-base` | IVlime-1.0, LINUX-NVIDIA-VI, Marvisak-VIctory, OceanDrive, VIctory-LITE, VIctory-RTX3050-4gb, VIctory-StrixHalo, VKtory, VictoryArch, codec-d-cool_fox, foxhound, hotscarlett, klbf-lab, momsbisburi, rtx-vi, tinygusie2-victory-amd, victory-3080, victory-rhi, ztrx | same | output resolution and upscaler: per fork, only through `[setting_evidence]` once each fork's switch names are surveyed (open item 1) |
| `victory-base` | HITMAN-V7 | `hitman-v7` (*expected*: `Play-V7.cmd`, `Launcher-V7.cmd`, `early-keys.txt`) | output resolution switch; per-frame frame log |
| `victory-env` | DoubleGhosty-cool_fox, GanduTheftAutoVi, VIctory-Drumroll, Vertex, Vice-Tay-v2 | same | DLSS mode per fork (open item 1); per-frame frame log |
| `victory-fsr4k` | Northstar, Project-507, SlaktarnVI, VIctory-7900XTX, VIctory-AMD-UM, VIctory-Belobug-AMD, erry-coasting, victory-amd-xen | same | DLSS (AMD layers: FSR only); per-frame frame log |
| `victory-fsr4k` | ReVIctory, ReVictory-RDNA3 | `revictory` (*expected* for ReVIctory: `apps/victory/src/launcher.rs` + `rpf_scan.rs`; RDNA3 to verify) | DLSS not driven; per-frame frame log |
| `victory-fsr4k` | VIctory-xmem, Valhalla-xmem, Xayia-VIctory-xmem-cadyx | `victory-xmem` (*expected* for VIctory-xmem: `run.conf.default`, `setup.sh`, `env.sh`; the other two to verify) | Linux + AMD only: refused on Windows |
| `victory-xess` | VIctory-Intel-Arc | same | DLSS/FSR; per-frame frame log |
| `victory-bogdy` | victory-bogdy | same | unverified interface |
| `darner` (reference) | Darner | same | nothing (Bench-validated) |
| `longroad`, `sixmoon`, `blackbebe` | longroad, sixmoon, blackbebec | same | per-frame frame log |
| `leonida` | kuma, mandy | same | in-game confirmation of `LEONIDA_DLSS_QUALITY` value names and the held-state key file |
| `jaxe-amd` | eikkapine-victory-amd | same | DLSS (AMD build); in-game confirmation |
| stubs | Nova-ImperialSpy (`nova`), vesper | same | no launch interface described |
| unsupported | OpenScarlett, fitgirlrecomp-FitGirl | same | not a playable layer |
| unknown | Leila, PercyScarlett, Project-Wanted, RAZDA4A-XEN, VIctory-midrange-lab, kelvaroq, victory-arc-b580 | same | no profile: open item 2 |

## Owner-built layers (`%LOCALAPPDATA%\GTAVI-owner-layers`)

The owner builds six layers from source, each as `<layer>\src` (the clone) with the build in
`<layer>\target\<profile>\` beside it. All three ways of picking one now detect the build:

| Layer | Exe | Profile | Pick the exe | Pick `<layer>` | Pick `<layer>\src` (before → after) | Commit known from |
|---|---|---|---|---|---|---|
| darner | `target\release\darner.exe` | `darner` (reference) | build, high | build, high | source (red) → build, high | `[[known_build]]` sha256; now also `src\.git` |
| longroad | `target\release\longroad.exe` | `longroad` (partial) | build, high | build, high | source (red) → build, high | as above |
| hitman-v7 | `target\release\victory.exe` | `hitman-v7` | build, high | build, high | (its `src\target` build was used already) | as above |
| revictory | `target\release\victory.exe` | `revictory` | build, high | build, high | source, scored `victory-fsr4k` → build `revictory`, high | as above |
| victory-xmem | `target\release\victory.exe` | `victory-xmem` (unsupported on Windows: Linux + AMD) | build, high | build, high | source, scored `victory-fsr4k` → build `victory-xmem`, high | as above |
| mandy | `target\diag\leonida.exe` | `leonida` | build, high | build, high | (its own `d3d12\target` build) | as above |

Before this branch, picking `<layer>\src` found the source tree and reported "build it first"
(darner, longroad) or scored a sibling profile (revictory and victory-xmem as `victory-fsr4k`).
Now a source tree with a `target\<profile>\` folder beside it (`<layer>\target`) or inside it uses
that build: the exe with a known name for the matched profile first, then `release`, then the newest.
Only that one exe is read; the Git commit comes from `src\.git` (HEAD and refs, no git process).

## Settings switch evidence (`[setting_evidence]`)

A profile may name, per setting, the switch string the executable must contain
(`[setting_evidence] output_resolution = "VICTORY_OUTPUT"`). On a build without that string the
setting and its map rules are dropped and the launcher reports `SETTINGS_UNCONTROLLED` with "the
executable does not contain ...", instead of setting a variable the layer never reads. With no exe
(source only) the profile is kept unchanged and the setting is "not checked". This is how the many
env-lineage forks, which each added their own `VICTORY_*` switches, can share one profile.

## Open items

1. **Per-fork switch names for the env lineage** (about 25 forks under `victory-base` and
   `victory-env`): read each fork's `VICTORY_*` names (one clone at a time) and add
   `[setting_evidence]`-gated rules for DLSS mode, output resolution, frame generation, window
   mode and frame cap. The root project (Marvisak-VIctory) has none of DLSS or output switches,
   so today these settings are left to the layer for the whole family.
2. **Seven unknown repositories** (Leila, PercyScarlett, Project-Wanted, RAZDA4A-XEN,
   VIctory-midrange-lab, kelvaroq, victory-arc-b580): no profile matches their source tree; each
   needs a read of its README/launcher to decide a profile, a stub or unsupported.
3. **Re-survey after the source-tree marks**: ReVictory-RDNA3, Valhalla-xmem and
   Xayia-VIctory-xmem-cadyx may now match `revictory`/`victory-xmem`; confirm with
   `scripts/layer_survey.py`.
4. **Shader preload for the play forks** (`victory-menu`, `victory-intel`, `sixmoon`,
   `blackbebe`): DESIGN.md does not declare `play-preload` for them; needs a source check per fork
   for the "has no pipelines made for this version" path before enabling it.
5. **Walk depth parity**: the app's source-tree clue walk stops at depth 4; a marker at depth 5
   (`apps/victory/src/launcher/window.rs` in ReVIctory) is seen by the Python spec only. The
   ReVIctory marks used here are at depth 4.
6. **Per-frame frame times** exist only for `victory`, `darner`, `leonida`/`jaxe` and `jaxe-amd`;
   every other family is averaged over 5 s (`APPROXIMATE_FRAME_TIMES`). This needs the layer to
   write frame times, not a tool change.
