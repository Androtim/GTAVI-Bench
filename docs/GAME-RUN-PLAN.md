# Game-run plan (when game runs are allowed again)

Nothing in this milestone has run the game. This plan lists the smallest set of launches that
turns the offline tooling into validated benchmarks, in order, each with the decision it settles.
Every launch uses the reference layer profile (`victory`), the default preset (Series X,
2560x1440, DLSS quality, no frame generation), a warm shader cache, a recorded video, and a
graceful close.

## 0. Before any launch (no game needed)

- Implement the launch sequence in `gtavi_bench/run.py` (`launch` refuses today): preflight gates,
  run folder, `system.json`, `pretest.json`, shader-cache check and stamp, adapter launch,
  key-file navigation, camera/clock pin, markers, samplers, close, report.
- Ask the reference layer for a host-clock column (QPC or epoch microseconds) in its per-frame CSV,
  as one renamed fork already has (`unix_us`): it makes segment alignment exact instead of
  estimated (about one frame).
- Write the local camera/clock address map for the game build (kept out of the repository).

## 1. Indoor: validate the whole pipeline (1-2 launches, about 10 minutes each)

The indoor path (`paths/indoor-kitchen.json`) is scouted: the kitchen pose from the earlier
in-house runs, which loaded the same frozen save into the same room many times.

1. One launch with a cold cache and the warm-up option: checks the warm-up pass, the
   `WARMUP_PASS` flag and that the second (measured) pass shows no `SHADERS_COMPILED_DURING_MEASUREMENT`.
2. One launch with the warm cache: the report must validate, both holds must be pinned
   (`max_abs_dev` 0), hold-a and hold-b frame times must agree within noise, and the per-frame
   CSV must cover each 45 s hold. Compare against the sanitised legacy fixture's report
   (`tests/fixtures/report-legacy-indoor.json`): same scene, so medians should be close.

Decision: the native report format and the alignment are accepted, or the alignment needs the
host-clock column first.

## 2. Outdoor: scout and pin (1 launch, about 10 minutes)

Candidate: a canal street scene reached from an existing frozen save near the canal; earlier
in-house captures held the camera there. Scout the pose, record it with the same readback, set
`status = "scouted"` and replace the placeholder segments with holds (moving segments need the
path player, below).

## 3. Busy and empty areas (needs new frozen saves)

No earlier run stood in a busy or an empty area. The camera pin only works near the player
(streaming follows the player), so each needs a frozen save at that spot, or a teleport before the
pin (the Leonida family has one; the reference layer does not). Scout one launch each.

## 4. Moving paths (needs a layer change)

The outdoor, busy and empty paths have move segments in their placeholders. An external process
cannot update the camera once per frame; a small path player inside the layer (reads the path
file, writes the pose at present time) is required. Until then those segments stay blocked and
the scenarios use holds only.

## 5. Other layer families

The other profiles are `unverified` or `partial`: taken from each layer's documented interface,
never run by this project. A profile becomes `reference` only after one indoor launch on that
layer reads back the requested settings and produces a valid report.
