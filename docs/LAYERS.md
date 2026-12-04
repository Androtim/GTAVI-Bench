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
| `leonida`, `jaxe` | `<P>_OUTPUT` | `<P>_UPSCALE=dlss` + quality | refused | refused | yes | yes | yes |
| `jaxe-amd` | `JAXE_OUTPUT` | refused | `JAXE_FSR_4K` | refused | yes | yes | yes |

"Refused" means the PortWatch gate stops the run with the reason before it starts; it never
substitutes another upscaler or mode.

## Repositories

Detection on the source tree alone (no build inside: the clones' binaries were removed). A
published release or a build is detected from the executable's strings instead, which is more
precise (see DESIGN.md "Release folders").

<!-- filled from scripts/layer_survey.py; "before" = integration 63fd50f, "after" = this branch -->

(table below)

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

## Open items

See the end of this file (filled with the survey results).
