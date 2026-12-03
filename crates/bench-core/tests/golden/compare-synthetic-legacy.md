# Compare: A synthetic-native vs B 20261203-063256-s51-integ20-t11

## Caveats

- same base preset series-x-default (settings 7ce6b8d3c38e): directly comparable
- effective settings differ: framegen_type None vs 'auto'
- at least one side has approximate frame times (per-second summaries): compare medians and means only
- one run per side: a 'candidate' difference needs repeated alternating runs (A B B A) before it is established

## kitchen-hold-a

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.56 | 48.14 | +31.58 | +190.7% | candidate worse |
| median_ms | 16.00 | 48.47 | +32.47 | +203.0% | candidate worse |
| p95_ms | 16.00 | 76.96 | +60.96 | +381.0% | candidate worse |
| p99_ms | 16.00 | 96.51 | +80.51 | +503.2% | candidate worse |
| mean_fps | 60.40 | 20.77 | -39.62 | -65.6% | candidate worse |
| low_1pct_fps | 14.26 | 9.76 | -4.49 | -31.5% | candidate worse |
| hitches ge_50ms | 4 | 285 | | | count (exact / exact_strictly_greater) |
| hitches ge_100ms | 3 | 6 | | | count (exact / exact_strictly_greater) |
| hitches ge_250ms | 2 | 0 | | | count (exact / lower_bound) |
| private_commit_gib median | 10.000 | 23.565 | +13.565 | +135.7% | candidate worse |
| private_working_set_gib median | 6.000 | 8.652 | +2.652 | +44.2% | information only |
| working_set_gib median | 8.000 | 19.534 | +11.534 | +144.2% | information only |
| gpu_dedicated_gib median | 9.000 | 11.128 | +2.128 | +23.6% | candidate worse |
| gpu_shared_gib median | 0.500 | 2.074 | +1.574 | +314.8% | candidate worse |

## kitchen-hold-b

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.00 | 48.25 | +32.25 | +201.6% | candidate worse |
| median_ms | 16.00 | 47.40 | +31.40 | +196.2% | candidate worse |
| p95_ms | 16.00 | 78.09 | +62.09 | +388.1% | candidate worse |
| p99_ms | 16.00 | 98.04 | +82.04 | +512.8% | candidate worse |
| mean_fps | 62.50 | 20.72 | -41.78 | -66.8% | candidate worse |
| low_1pct_fps | 62.50 | 9.55 | -52.95 | -84.7% | candidate worse |
| hitches ge_50ms | 0 | 258 | | | count (exact / exact_strictly_greater) |
| hitches ge_100ms | 0 | 8 | | | count (exact / exact_strictly_greater) |
| hitches ge_250ms | 0 | 0 | | | count (exact / lower_bound) |
| private_commit_gib median | 11.000 | 23.578 | +12.578 | +114.3% | candidate worse |
| private_working_set_gib median | 6.000 | 8.688 | +2.688 | +44.8% | information only |
| working_set_gib median | 8.000 | 19.687 | +11.687 | +146.1% | information only |
| gpu_dedicated_gib median | 9.000 | 11.129 | +2.129 | +23.7% | candidate worse |
| gpu_shared_gib median | 0.500 | 2.083 | +1.583 | +316.6% | candidate worse |

## run

| metric | A | B | B-A | % | verdict |
|---|---|---|---|---|---|
| mean_ms | 16.27 | 48.20 | +31.92 | +196.1% | candidate worse |
| median_ms | 16.00 | 47.88 | +31.88 | +199.2% | candidate worse |
| p95_ms | 16.00 | 77.63 | +61.63 | +385.2% | candidate worse |
| p99_ms | 16.00 | 96.83 | +80.83 | +505.2% | candidate worse |
| mean_fps | 61.45 | 20.75 | -40.70 | -66.2% | candidate worse |
| low_1pct_fps | 23.22 | 9.62 | -13.60 | -58.6% | candidate worse |
| hitches ge_50ms | 4 | 543 | | | count (exact / exact_strictly_greater) |
| hitches ge_100ms | 3 | 14 | | | count (exact / exact_strictly_greater) |
| hitches ge_250ms | 2 | 0 | | | count (exact / lower_bound) |
| private_commit_gib median | 10.500 | 23.574 | +13.074 | +124.5% | candidate worse |
| private_working_set_gib median | 6.000 | 8.667 | +2.667 | +44.4% | information only |
| working_set_gib median | 8.000 | 19.633 | +11.633 | +145.4% | information only |
| gpu_dedicated_gib median | 9.000 | 11.128 | +2.128 | +23.6% | candidate worse |
| gpu_shared_gib median | 0.500 | 2.081 | +1.581 | +316.2% | candidate worse |
