# What would help on the layer side

Requests to compatibility-layer authors that make the benchmark more exact. None is required: the
harness works without them and flags what it cannot measure. Nothing here changes any layer.

| # | Request | Why | Without it |
|---|---|---|---|
| 1 | A host-clock column in the per-frame CSV: QueryPerformanceCounter ticks (with the frequency in a header line) or epoch microseconds, taken at present time | segment boundaries become exact | the harness estimates the CSV's time origin from when rows appear (an upper bound, about the 50 ms poll interval; `clock.bound_s` in `run.json`) |
| 2 | Keep the `draws` column in the per-frame CSV (present today in the reference layer) | world entry and shot readiness per frame | the 5 s stats line, coarser |
| 3 | A camera path player: read keyframes (position, forward, up, fov, time) from a file named by an environment variable and write the camera pose once per presented frame, interpolated at present time | moving shots become frame-synchronous and measurable | moving shots hold their first keyframe and are flagged `CAMERA_PATH_UNAVAILABLE` |
| 4 | A camera and clock pin inside the layer (an environment variable with a pose, and a clock-pause switch) | no in-memory patching from outside; works on every game build the layer supports | the harness patches the title's camera publish in the started process, which needs a camera map per game build |
| 5 | Print the play log's path and the title image's base address in the first lines of stdout/the log (present today in the reference layer) | the harness finds the log and the image without guessing | camera pin unavailable |
| 6 | A per-frame shader/pipeline compile count column | compiles attributed to exact frames | counted from the 5 s stats line |
| 7 | A streaming-readiness signal (pending streaming requests or texture waits) in the stats line or the CSV | detect a not-yet-streamed view that still draws a lot | `SHOT_NOT_READY` from draws only; the video is the check |
| 8 | A switch that loads the most recent save in the data folder without a menu press | no input at all from launch to world | one menu confirm press through the key file |
