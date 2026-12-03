# Game-run plan (when game runs are allowed again)

Nothing in this repository has run the real game yet: the launch sequence is tested against a fake
game process only. This plan lists the fewest launches that turn it into a validated benchmark,
in order, each with the decision it settles. Every launch uses the reference layer profile
(`victory`), the default preset (Series X, 2560x1440, DLSS quality, no frame generation), the
bundled save, a recorded video and a graceful close. The player is never moved: the save spawns
the player in the house and every shot is a camera placed by the harness.

## 0. Before any launch (no game needed)

- Write the local camera map for the game build (`[camera] map`, format in docs/DESIGN.md).
- Set `[run] allow_launch = true` in `config.toml`.
- Optional but valuable: the layer-side items in `docs/LAYER-WISHLIST.md` (a host-clock column
  makes alignment exact; a path player makes the moving shots measurable).

## 1. Pipeline and indoor static (1 launch, about 10 minutes)

A cold cache with the warm-up pass, then the measured 235 s timeline. Checks, all from the run
folder: the gates, the menu press reaching the world, the pin at the kitchen pose (`max_abs_dev`
0, clock flag held, `run.time_of_day` set to 12:00 and still 12:00 at every shot's end, the
up and forward columns of `camera-hold.csv` plausible), the segment markers within 50 ms of plan, the frame log covering the 45 s
indoor-static window, a graceful close, the warm-up pass leaving no
`SHADERS_COMPILED_DURING_MEASUREMENT` in the measured pass. `indoor-static` must come out valid;
the other three shots run their slots flagged. The bundled save is `benchmark-save-v1.0` (the
original with its title renamed and every checksum recomputed offline, never loaded in the game
before): the video must show it loading into the house like the original. If the title rejects it
(the world is never reached, or the menu shows it as damaged), set the scenario's `save = "first"`
(the original, still bundled) and report it.

Decision: the native report and the estimated alignment are accepted, or the host-clock column is
needed first.

## 2. Scout the other three shots (the same or one more launch)

While the camera is pinned, poses are set from the camera map and read back at 4 Hz, so scouting
is a matter of choosing poses and recording them from `camera-hold.csv`:

- **Outdoor static:** a street view right outside the house, inside the player's streaming radius
  (streaming follows the player, who stays indoors). Check the video for missing buildings and
  the stats line for at least 1,000 draws a frame.
- **Indoor moving:** start, middle and end poses of a pan through the ground floor.
- **Outdoor moving:** start and end of a dolly along the street, staying within the streaming radius.

Write the poses into `paths/standard.json`, mark the shots `scouted`, bump the path version.

## 3. Validate the four shots (1 launch)

One measured run of the full timeline. Static shots: valid, pinned, ready. Moving shots: valid
only with a path player in the layer; without one they stay flagged `CAMERA_PATH_UNAVAILABLE`, and
the decision is whether to accept "harness-timed (approximate)" moves or wait for the layer.

That is **two or three launches** in all.

## 4. Other layer families

The other profiles are `unverified` or `partial`: taken from each layer's documented interface,
never run by this project. A profile becomes `reference` only after one launch on that layer
reads back the requested settings and produces a report with valid shots.
