# Compare: A synthetic-native vs B synthetic-native

## Caveats

- different preset settings: A base series-x-default 1.1.0 (settings 7ce6b8d3c38e) vs B custom fg-test 2 (settings 53dc42f10f9a) - not like for like
- effective settings differ: matches_requested True vs False
- B is flagged INVALID: PRESET_MISMATCH
- one run per side: a 'candidate' difference needs repeated alternating runs (A B B A) before it is established

## kitchen-hold-a

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.56 | 16.56 | +0.00 | +0.0% | within noise |
| median_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p95_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p99_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| mean_fps | 60.40 | 60.40 | +0.00 | +0.0% | within noise |
| low_1pct_fps | 14.26 | 14.26 | +0.00 | +0.0% | within noise |
| hitches ge_50ms | 4 | 4 | | | count (exact / exact) |
| hitches ge_100ms | 3 | 3 | | | count (exact / exact) |
| hitches ge_250ms | 2 | 2 | | | count (exact / exact) |
| private_commit_gib median | 10.000 | 10.000 | +0.000 | +0.0% | within noise |
| private_working_set_gib median | 6.000 | 6.000 | +0.000 | +0.0% | information only |
| working_set_gib median | 8.000 | 8.000 | +0.000 | +0.0% | information only |
| gpu_dedicated_gib median | 9.000 | 9.000 | +0.000 | +0.0% | within noise |
| gpu_shared_gib median | 0.500 | 0.500 | +0.000 | +0.0% | within noise |

## kitchen-hold-b

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| median_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p95_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p99_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| mean_fps | 62.50 | 62.50 | +0.00 | +0.0% | within noise |
| low_1pct_fps | 62.50 | 62.50 | +0.00 | +0.0% | within noise |
| hitches ge_50ms | 0 | 0 | | | count (exact / exact) |
| hitches ge_100ms | 0 | 0 | | | count (exact / exact) |
| hitches ge_250ms | 0 | 0 | | | count (exact / exact) |
| private_commit_gib median | 11.000 | 11.000 | +0.000 | +0.0% | within noise |
| private_working_set_gib median | 6.000 | 6.000 | +0.000 | +0.0% | information only |
| working_set_gib median | 8.000 | 8.000 | +0.000 | +0.0% | information only |
| gpu_dedicated_gib median | 9.000 | 9.000 | +0.000 | +0.0% | within noise |
| gpu_shared_gib median | 0.500 | 0.500 | +0.000 | +0.0% | within noise |

## run

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.27 | 16.27 | +0.00 | +0.0% | within noise |
| median_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p95_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| p99_ms | 16.00 | 16.00 | +0.00 | +0.0% | within noise |
| mean_fps | 61.45 | 61.45 | +0.00 | +0.0% | within noise |
| low_1pct_fps | 23.22 | 23.22 | +0.00 | +0.0% | within noise |
| hitches ge_50ms | 4 | 4 | | | count (exact / exact) |
| hitches ge_100ms | 3 | 3 | | | count (exact / exact) |
| hitches ge_250ms | 2 | 2 | | | count (exact / exact) |
| private_commit_gib median | 10.500 | 10.500 | +0.000 | +0.0% | within noise |
| private_working_set_gib median | 6.000 | 6.000 | +0.000 | +0.0% | information only |
| working_set_gib median | 8.000 | 8.000 | +0.000 | +0.0% | information only |
| gpu_dedicated_gib median | 9.000 | 9.000 | +0.000 | +0.0% | within noise |
| gpu_shared_gib median | 0.500 | 0.500 | +0.000 | +0.0% | within noise |
