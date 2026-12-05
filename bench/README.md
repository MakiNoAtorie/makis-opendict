# Benchmark results

`results.csv` is appended to by `cargo run --release -p xtask -- bench --db <dict.db>` (release builds only; see SPEC "Performance targets"). Each run adds one `db` row and, for each metric (`lookup`, `autocomplete`), one aggregate row plus one row per category and direction.

| Column | Meaning |
|---|---|
| `timestamp` | Start of the report, RFC 3339 UTC. |
| `git_sha` | `git rev-parse --short HEAD`; `-dirty` if the tree had uncommitted changes outside `bench/`. |
| `machine` | The reference machine: `--machine`, else the hardware model (CPU and model id on macOS, `PROCESSOR_IDENTIFIER` on Windows). |
| `os` | `std::env::consts::OS-ARCH` plus the OS version. |
| `metric` | `lookup` (fold, rank, load the best entry), `autocomplete` (top 20 for a prefix) or `db` (which DB was measured). |
| `query` | `*` for the aggregate row, else the category: `exact`, `folded`, `inflected`, `prefix` or `miss`. |
| `direction` | `*` for the aggregate row, else `es-en`, `en-es` or `syn`. |
| `iterations` | Timed runs of the query set after the one discarded warm-up run (`--iterations`). Empty for `db`. |
| `p50_ms`, `p95_ms`, `max_ms` | Nearest-rank percentiles and maximum of the per-call time in milliseconds, over every timed call of the row. Empty for `db`. |
| `value` | Aggregate rows: `pass` or `FAIL` against the target (lookup p95 < 10 ms, autocomplete p95 < 5 ms). Category rows: the number of queries. `db` row: `bytes`, `schema_version`, `entries` and `kaikki_last_modified` of the DB. |

Fields follow RFC 4180 (quoted when they contain a comma, quote or line break).

## Query set

1,000 queries, sampled from the DB itself and fixed for a given DB and `--seed` (default 1): 350 `exact` headwords (half Spanish), 150 `folded` (headwords with diacritics typed without them), 200 `inflected` (a form of an entry, sampled from `forms_flat`), 200 `prefix` (the first 1-6 characters of a headword) and 100 `miss` (nonsense that finds nothing). Spanish words use `es-en`; English words alternate `en-es` and `syn`; misses cycle through all three. `--dump-queries <file>` writes both sets as TSV.

The `lookup` metric times `Dict::lookup` plus `Dict::entry` of the best hit. The `autocomplete` metric times `Dict::complete(.., 20)` once per query of the set: the query itself for `prefix` queries, its first 1-3 characters for the others.
