# Compare: A 20261203-063256-s51-integ20-t11 vs B synthetic-native

## Caveats

- same base preset series-x-default (settings 7ce6b8d3c38e): directly comparable
- effective settings differ: framegen_type 'auto' vs None
- at least one side has approximate frame times (per-second summaries): compare medians and means only
- one run per side: a 'candidate' difference needs repeated alternating runs (A B B A) before it is established

## kitchen-hold-a

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 48.14 | 16.56 | -31.58 | -65.6% | candidate better |
| median_ms | 48.47 | 16.00 | -32.47 | -67.0% | candidate better |
| p95_ms | 76.96 | 16.00 | -60.96 | -79.2% | candidate better |
| p99_ms | 96.51 | 16.00 | -80.51 | -83.4% | candidate better |
| mean_fps | 20.77 | 60.40 | +39.62 | +190.7% | candidate better |
| low_1pct_fps | 9.76 | 14.26 | +4.49 | +46.0% | candidate better |
| hitches ge_50ms | 285 | 4 | | | count (exact_strictly_greater / exact) |
| hitches ge_100ms | 6 | 3 | | | count (exact_strictly_greater / exact) |
| hitches ge_250ms | 0 | 2 | | | count (lower_bound / exact) |
| private_commit_gib median | 23.565 | 10.000 | -13.565 | -57.6% | candidate better |
| private_working_set_gib median | 8.652 | 6.000 | -2.652 | -30.7% | information only |
| working_set_gib median | 19.534 | 8.000 | -11.534 | -59.0% | information only |
| gpu_dedicated_gib median | 11.128 | 9.000 | -2.128 | -19.1% | candidate better |
| gpu_shared_gib median | 2.074 | 0.500 | -1.574 | -75.9% | candidate better |

## kitchen-hold-b

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 48.25 | 16.00 | -32.25 | -66.8% | candidate better |
| median_ms | 47.40 | 16.00 | -31.40 | -66.2% | candidate better |
| p95_ms | 78.09 | 16.00 | -62.09 | -79.5% | candidate better |
| p99_ms | 98.04 | 16.00 | -82.04 | -83.7% | candidate better |
| mean_fps | 20.72 | 62.50 | +41.78 | +201.6% | candidate better |
| low_1pct_fps | 9.55 | 62.50 | +52.95 | +554.7% | candidate better |
| hitches ge_50ms | 258 | 0 | | | count (exact_strictly_greater / exact) |
| hitches ge_100ms | 8 | 0 | | | count (exact_strictly_greater / exact) |
| hitches ge_250ms | 0 | 0 | | | count (lower_bound / exact) |
| private_commit_gib median | 23.578 | 11.000 | -12.578 | -53.3% | candidate better |
| private_working_set_gib median | 8.688 | 6.000 | -2.688 | -30.9% | information only |
| working_set_gib median | 19.687 | 8.000 | -11.687 | -59.4% | information only |
| gpu_dedicated_gib median | 11.129 | 9.000 | -2.129 | -19.1% | candidate better |
| gpu_shared_gib median | 2.083 | 0.500 | -1.583 | -76.0% | candidate better |

## run

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 48.20 | 16.27 | -31.92 | -66.2% | candidate better |
| median_ms | 47.88 | 16.00 | -31.88 | -66.6% | candidate better |
| p95_ms | 77.63 | 16.00 | -61.63 | -79.4% | candidate better |
| p99_ms | 96.83 | 16.00 | -80.83 | -83.5% | candidate better |
| mean_fps | 20.75 | 61.45 | +40.70 | +196.1% | candidate better |
| low_1pct_fps | 9.62 | 23.22 | +13.60 | +141.3% | candidate better |
| hitches ge_50ms | 543 | 4 | | | count (exact_strictly_greater / exact) |
| hitches ge_100ms | 14 | 3 | | | count (exact_strictly_greater / exact) |
| hitches ge_250ms | 0 | 2 | | | count (lower_bound / exact) |
| private_commit_gib median | 23.574 | 10.500 | -13.074 | -55.5% | candidate better |
| private_working_set_gib median | 8.667 | 6.000 | -2.667 | -30.8% | information only |
| working_set_gib median | 19.633 | 8.000 | -11.633 | -59.3% | information only |
| gpu_dedicated_gib median | 11.128 | 9.000 | -2.128 | -19.1% | candidate better |
| gpu_shared_gib median | 2.081 | 0.500 | -1.581 | -76.0% | candidate better |
