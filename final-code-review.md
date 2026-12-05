# Final code review — makis-opendict

**Date:** 2026-12-05 · **Base commit:** `32216cd` (Checkpoint 7)
**Method:** 69 read-only reviewers.
- **Per-file review:** 62 Sonnet agents (effort high), one for each `.rs` file in the workspace (about 29,600 lines).
- **Cross-file review:** 7 Opus agents (effort medium), one for each boundary between parts of the program: importer → DB, the dict-core API → its callers, updater ↔ app ↔ locate, user data, GUI internals, tooling and fixtures ↔ the real code, and errors plus SPEC compliance.

No agent edited any code.

## Summary

| Severity | Raw findings | After merging duplicates |
|---|---|---|
| Critical | 0 | 0 |
| High | 0 | 0 |
| Medium | 13 | 9 |
| Low | 70 | 47 |
| **Total** | **83** | **56** |

29 of the 69 reviewers found nothing in their scope. Nothing blocks a release outright. The findings that matter most:

1. **An in-app update can destroy the working dictionary.** The new DB is renamed over the old one without first opening it and checking it. Nothing is fsynced before the rename. Two app windows can delete each other's update files (M2, M3, M4).
2. **Opening an item from History or Favorites can open the wrong word.** The selection is stored as a row index and is not updated when the list reloads. Four reviewers found this on their own (M1).
3. **A `user.db` with a negative `user_version` makes the app panic at startup.** This breaks the CP5 rule that "a corrupt user.db never stops the app" (M5).
4. **The stemmer mishandles words ending in `e`** (`place`/`places`), which hurts how translation labels are matched to senses (M7).
5. **Gaps between SPEC and the tooling.** `cargo xtask smoke` does not exist, and `gui-bench` reports "pass" when one run measured 140 MB against the 120 MB limit (M8, M9).

Spot-checked by the orchestrator against the source: M3, M5, M7 and M9 (`bench/results.csv` line 50 really reads `87.4,140.0,140.0,mb=87.4 pass`).

Each finding below says which reviewer(s) reported it (`file:` is a per-file Sonnet reviewer, `seam:` a cross-file Opus reviewer), how confident they were, and the suggested fix.

---

## Medium

### M1. The History/Favorites selection is a row index, so after a reload it points at a different word
- **Where:** `crates/app/src/app.rs:571`, `:627`, `:639`, `:694`; `crates/app/src/lists.rs:104`
- **Found by:** seam:user-data, seam:gui-internals, file:lists.rs, file:app.rs (confirmed)
- **Problem:** `history_sel` and `favorites_sel` hold only an index. `commit()` sets `self.history = None` after `push_history`, which puts a new row at the top of History. `toggle_favorite()` sets `self.favorites = None`. Both lists reload, but the selection is reset only in `after_new_db`. `ClearHistory` does not reset it either.
- **Scenario:** History is [casa, perro, gato]. The user selects `perro` and presses Enter. A new `perro` row is pushed, so the list becomes [perro, casa, perro, gato], but the highlight is still on index 1, which is now `casa`. Pressing Enter again opens `casa`. Removing a favorite shifts its selection the same way.
- **Fix:** Reset or re-point the selection wherever the list cache is dropped (after opening an item, set it to `Some(0)`). A sturdier fix is to store the selected item's key and look up its index again each frame. Add a test.

### M2. An in-app update swaps in the new DB without checking it, so a near-empty import replaces a working dictionary
- **Where:** `crates/app/src/app.rs:1015` (`finish_update` → `swap_db`); `crates/updater/src/lib.rs` (`swap_in`); `crates/importer/src/lib.rs:260`; `crates/updater/src/filter.rs`
- **Found by:** seam:errors-and-spec, file:importer/lib.rs (likely)
- **Problem:** (a) The filter accepts a dump where 0 lines were kept; a test even asserts that this is Ok. (b) `importer::import` returns Ok with 0 entries, for example for an empty gzip, a file where every line fails to parse, or a file cut off at a gzip member boundary. (c) `swap_in` renames the staging file over the live `dict.db` and only then calls `Dict::open`. So the old DB is already gone when the new one turns out to be empty or unopenable. SPEC CP7 says "a failure or cancel leaves [the old DB] untouched".
- **Scenario:** kaikki changes a top-level field (e.g. `lang_code`). The filter keeps 0 Spanish lines, the import succeeds, and the swap replaces the good DB with one that has no ES→EN data. The strip shows "done".
- **Fix:** Before the rename, open the staging DB with `Dict::open` and require minimum entry counts (from `ImportStats` or the manifest's `lines_kept`). Make the importer return a typed `EmptyInput` error when it produced no entries. Add a test showing that an update which keeps 0 lines leaves the live DB unchanged.

### M3. Nothing is fsynced before the atomic rename (importer output, updater swap, manifest)
- **Where:** `crates/updater/src/lib.rs:371` (`swap_in`); `crates/importer/src/lib.rs:200`; `crates/importer/src/writer.rs:68-69`; `crates/updater/src/manifest.rs:158`
- **Found by:** seam:updater-app-locate (likely), file:importer/lib.rs, file:manifest.rs (possible)
- **Problem:** The importer writes with `journal_mode=OFF` and `synchronous=OFF` and never calls `sync_all`. `swap_in` is a bare `fs::rename`, and `Manifest::save` is `fs::write` followed by `rename`. On APFS, NTFS or ext4, the rename can reach the disk before the data pages do. Only the download `.part` files are fsynced.
- **Scenario:** Power is lost seconds after an update swaps in the new DB. On reboot `dict.db` is zero-length or garbage, the old DB is gone, and the user has to download about 3 GB again.
- **Fix:** `sync_all()` the staging file before the rename. On Unix, also fsync the parent directory after the rename. Do the same in `Manifest::save`.

### M4. Nothing stops two app instances from using the same update work dir at once
- **Where:** `crates/updater/src/lib.rs:164`; `crates/app/src/update.rs`
- **Found by:** seam:updater-app-locate (likely)
- **Problem:** Every instance uses the fixed paths `<data dir>/update-work/*` and `dict.db.new`. At its start, `build_update` deletes them all without asking. There is no lock file and no single-instance guard.
- **Scenario (Windows):** Window A's swap fails because window B has `dict.db` open, so A keeps `dict.db.new` and offers "Retry swap". The user starts an update in B, which deletes A's staging file and an hour-long download is lost. If the two runs overlap, they delete each other's `.part` and `.tmp` files.
- **Fix:** Hold an exclusive `update.lock` (`File::try_lock`) for the whole of `build_update` and while a staging file is kept. If another process holds it, refuse to start.

### M5. A negative `user_version` panics in `migrate`
- **Where:** `crates/dict-core/src/user.rs:362` (and `open` at `:130`)
- **Found by:** file:dict-core/user.rs (confirmed; checked by the orchestrator)
- **Problem:** `MIGRATIONS[found as usize]` with `found = -1` indexes out of bounds. `open` only rejects `found > USER_SCHEMA_VERSION`, and `refuse_foreign_db` returns Ok for any `found != 0`.
- **Scenario:** A `user.db`, or a foreign file at `OPENDICT_USER_DB`, has `user_version = -1`. The app panics at startup and never falls back to in-memory history. This breaks the CP5 guarantee.
- **Fix:** Reject `found < 0` in both `open` and `migrate`, and index with `MIGRATIONS.get(usize::try_from(found)?)`. Add a test.

### M6. Results list: the scroll position is not reset when the selection is reset or set from history
- **Where:** `crates/app/src/search.rs:179`
- **Found by:** file:app/search.rs (likely)
- **Problem:** Only `move_selection` asks the list to scroll to the selected row. `select_first` and `select_id` (used by `refresh`, Back/Forward and the post-update reselect) change the selection but keep the old offset, because the ScrollArea id salt is fixed.
- **Scenario:** The user scrolls 30 rows down in the results for "ca" and types another letter. Row 0 is selected but is off screen.
- **Fix:** Ask the list to scroll in `select_first` and `select_id`, or reset the offset when new rows arrive. Keep the request pending while the view height is still 0.

### M7. `stem()` maps inflected forms of words ending in `e` to a different stem than the base word
- **Where:** `crates/importer/src/matcher.rs:151`
- **Found by:** file:matcher.rs (confirmed; checked by the orchestrator)
- **Problem:** The suffixes `es`, `ed` and `ing` are stripped to nothing, so `places`→`plac` but `place`→`place`. The same happens for `tables`/`table`, `created`/`create` and `pursuing`/`pursue`. The label and the gloss then share no stem, and the word scores 0.
- **Scenario:** The label "place" against a gloss containing "places" scores below `MIN_SCORE`. The translation is then left unmatched or filled onto the wrong sense by order.
- **Fix:** Normalise a trailing `e` (strip it from every stem) or try the base with `e` added back. Add stem tests for words ending in `e`.

### M8. `cargo xtask smoke`, which SPEC "Testing" requires, does not exist
- **Where:** `xtask/src/main.rs:23`
- **Found by:** seam:tooling-fixtures, seam:errors-and-spec (confirmed)
- **Problem:** SPEC requires an opt-in smoke test: import a 1% sample of the real dumps, run a query and check the result. There is no `Smoke` subcommand and no sampler. Every automated test runs on generated fixtures only.
- **Fix:** Add `xtask smoke`: take every 100th kaikki line plus the OEWN file into `target/`, run `importer::import`, then assert a few lookups. Keep it out of `ci`. If the smoke test was dropped on purpose, update SPEC instead.

### M9. The `gui-bench` idle-memory verdict uses the median, so a run over 120 MB still reads "pass"
- **Where:** `xtask/src/gui_bench.rs:334`
- **Found by:** file:gui_bench.rs (confirmed; `bench/results.csv:50` shows `87.4,140.0,140.0 … pass`)
- **Problem:** The memory verdict is `p50 < 120`, while the cold-start verdict uses p95.
- **Fix:** Use p95 or the max, as cold start does, and print the verdict in the console table.

---

## Low: correctness

| # | Location | Finding | Fix |
|---|---|---|---|
| L1 | `app/src/app.rs:1055`, `app/src/user.rs:130` (seam:core-api, seam:user-data) | `WordKey` ignores `etym_no`, so homographs share one favorite star, History/Favorites always open etymology 1, and the reselect after an update jumps from etym 2 to etym 1. | Needs a design decision: add `etym_no` to the user.db keys, or document per-(word, pos) behaviour. Either way, `after_new_db` should prefer the matching `etym_no`. |
| L2 | `dict-core/src/search.rs:322`, `importer/src/gloss.rs` (seam:importer-to-db) | The EN→ES reverse index stores terms after `clean_term` (which drops `to`, articles, punctuation and extra spaces), but the query side only folds, so "to sing" never reaches `cantar`. | Share one `reverse_key()` function between the importer and `lookup`. |
| L3 | `importer/src/gloss.rs:86` | Stripping a leading `to`/article is case-sensitive, so "The sun" and "To work" keep the prefix in `term_fold`. | Use `eq_ignore_ascii_case`, and add tests. |
| L4 | `importer/src/gloss.rs:52` | Splitting on `,` breaks numbers such as "1,000" into the terms "number 1" and "000". | Don't split on a comma that has a digit on both sides. |
| L5 | `importer/src/matcher.rs:134` | `that` and `those` are in ANAPHORS, so the first verb of a relative clause ("a tool that **cuts** wood") gets weight 250 and a one-word label falls below MIN_SCORE. | Remove `that` and `those` from ANAPHORS. |
| L6 | `importer/src/matcher.rs:195` | `clean_label` takes a byte index from the lowercased copy and uses it to slice the original. Characters that change length when lowercased (İ, K) can make it panic or leave the "see also" tail in place. | Search case-insensitively on the original string, or lowercase ASCII only. |
| L7 | `importer/src/kaikki.rs:171` (seam:importer-to-db) | `etymology_number` is written as any i64 but read as `u32`. One negative or huge value makes every lookup that touches the row fail with `IntegralValueOutOfRange`. | Clamp or skip out-of-range values in the importer, and optionally add `CHECK(etym_no >= 0)`. |
| L8 | `dict-core/src/search.rs:388`, `sql.rs:46` (2 reviewers) | `fulltext` fetches `4*limit` senses and only then groups them by entry, so it can return fewer than `limit` entries. Ties in rank have no tiebreak, so which rows survive the cut is arbitrary. | Group in SQL (window function or `GROUP BY e.id`), and add `s.id` as a tiebreak. |
| L9 | `dict-core/src/search.rs:464` | Tier 3 (form → lemma) has no cap and runs one `BY_ID` query per lemma, plus an O(n²) grouping, on every autocomplete keystroke for common forms such as `se` or `la`. | Fetch all lemmas in one `IN (...)` query, group with a HashMap, and cap the count. |
| L10 | `dict-core/src/tags.rs:183` | `merge_tag_sets` is greedy and depends on input order, so the same tag sets can produce "3rd pers. pl. preterite" or "1st pers. pl. present". | Make the merge independent of order, and add a test that tries every permutation. |
| L11 | `dict-core/src/tags.rs:92` | `describe_tags` removes duplicates only when they are next to each other, so unknown tags can repeat ("obsolete alternative obsolete"). | Remove duplicates with a seen-set. |
| L12 | `dict-core/src/user.rs:326` | A foreign SQLite file with `user_version = 1` is accepted without checking its tables. Every history call then fails with "no such table" and the app never falls back to memory. | When the version matches, check that the `history` and `favorites` tables exist. |
| L13 | `dict-core/src/user.rs:137` (seam:user-data) | `refuse_foreign_db` runs on a version read without a lock, so two instances starting on a fresh user.db can make one of them wrongly refuse the file as foreign. | Remove the unlocked pre-check, because `migrate` repeats it under the lock. |
| L14 | `dict-core/src/dict.rs:199` | `uri_from_absolute` turns `\` into `/` on every platform. On Unix, a path that contains a backslash then opens the wrong file. | Do that conversion and the UNC handling only under `cfg(windows)`. |
| L15 | `app/src/main.rs:62` | An empty or valueless `--db` is treated as if the flag were absent, so another DB opens silently. This contradicts SPEC's "explicit `--db` is authoritative". | Treat `--db` with no value as an error, and update the unit test. |
| L16 | `app/src/app.rs:999` | In bench mode with `OPENDICT_BENCH_UPDATE=swap-failed`, clicking "Retry swap" runs a real `swap_in("dict.db.new", <data_dir>/dict.db)`. | Return early from `finish_update` in bench mode. |
| L17 | `app/src/update.rs:382` | Dismissing (×) the SwapFailed strip throws away the finished new DB. The file stays on disk but can no longer be reached, so the hour-long download is wasted. | Don't let dismiss clear SwapFailed, or make it delete the file explicitly and say so. |
| L18 | `app/src/app.rs:452` (seam:gui-internals) | The global hotkey focuses the search box behind the update confirmation modal. Typed text changes the query and records a history entry. | Skip the focus request while the update dialog is open. |
| L19 | `app/src/prefs.rs:239` | Hotkey recording stays active behind the update confirmation dialog and can re-register the global hotkey. | Clear `capturing` when the Update button is clicked. |
| L20 | `app/src/lists.rs:89` | A temporary lookup error is cached as "not in this dictionary" until the list is rebuilt. | Return three outcomes (found, gone, error) and don't cache errors. |
| L21 | `updater/src/lib.rs:160` | `build_update` deletes `opts.staging` before anything else and never checks that it isn't the live DB. Today's only caller is safe; this hardens the public API. | Refuse a staging path that equals the live DB or a work file. |
| L22 | `importer/src/sources.rs:86` | Manifest fields can collide with keys from `sources.toml` (`license`, `name`, …), and the meta INSERT then fails at the end of a multi-GB import. | Prefix or validate the manifest keys before the long import pass. |
| L23 | `updater/src/manifest.rs:169` | `tmp_path` replaces the extension instead of appending `.tmp`, so `a.json` and `a.toml` share one temp file. This doesn't affect any caller today. | Append `.tmp` to the full name. |
| L24 | `updater/src/manifest.rs:52` | The `file` name check accepts `manifest.toml.tmp`, `*.part`, and names that differ only in case, which collide on macOS and Windows. | Reject those names, and compare names case-insensitively. |
| L25 | `xtask/src/fetch.rs:72` | If the rename fails after the pre-replace hook ran, the old file stays in `data/raw` with no manifest entry. | Put the removed entry back on error, and add a test of `run`. |

## Low: CLI and GUI behave differently

| # | Location | Finding | Fix |
|---|---|---|---|
| L26 | `dict-cli/src/main.rs:239` | When a form hit has no tags, the CLI prints `alt → lemma ()` where the GUI prints "form of". | Use `FormMatch::label()`. |
| L27 | `dict-cli/src/main.rs:103` | `LookupResult::best()` ignores reverse hits. The CLI shows no entry where the GUI opens the first reverse hit, and History then reopens that hit in a direction where it can't be found. | Settle on one rule, either in `best()` or in `select_first`. |
| L28 | `dict-cli/src/main.rs:180` | `plans` ignores `--json`. | Add JSON output, or fix the docs. |
| L29 | `dict-cli/src/main.rs:192` | When stdout is a closed pipe (`| head`), the CLI exits 1 with "Broken pipe". | Treat `BrokenPipe` as success. |

## Low: UI text and SPEC packaging

| # | Location | Finding |
|---|---|---|
| L30 | `app/src/missing_db.rs:113` | The help text says "next to the app's executable", which points into the `.app` bundle. It leaves out the folder containing the .app, which is what `locate` actually checks. Build the list from `loc.tried`. |
| L31 | `app/src/missing_db.rs:106` | Nothing detects App Translocation and no hint is shown (a CP6 item deferred to packaging). |
| L32 | `app/src/about.rs:263` | The CC BY-SA notice is shown for any DB that lists sources, even one without Wiktionary. |
| L33 | `app/src/about.rs:166` | "Built" shows the file's mtime. The importer should record a `built_at` meta key; until then, label the date "File modified". |
| L34 | `app/src/keys.rs:130` | The doc on `alt_arrows_navigate` says "always off macOS", but the code means "always on off macOS". |

## Low: tooling, benchmarks and CI

| # | Location | Finding |
|---|---|---|
| L35 | `xtask/src/gui_bench.rs:244` | Without `--db`, gui-bench measures a window with no entry shown, which is not SPEC's metric. It exits 0 even when a target is missed (`xtask bench` exits non-zero). |
| L36 | `xtask/src/gui_bench.rs:98` | Bench variables from the parent shell (`OPENDICT_BENCH_SCREEN/QUERY/UPDATE/DIR/THEME`) leak into the measured child process. Clear them with `env_remove`. |
| L37 | `xtask/src/ci.rs:18` | The offline denylist is a short list of crate names and misses `minreq`, `tiny_http`, `tokio`, `hyper-rustls` and others. Allowlisting the offline crates' dependencies would be safer. |
| L38 | `xtask/src/ci.rs:142` | The CI steps don't pass `--locked`, so a stale `Cargo.lock` is silently rewritten. |
| L39 | `xtask/src/gen_fixtures.rs:52` (seam:tooling-fixtures) | The fixture manifest says `filter = "kaikki-es-en"` with stats, but the file written is unfiltered and the stats come from a hand-written counter that behaves differently. Run the lines through `updater::filter` instead. |
| L40 | `xtask/src/gen_fixtures.rs:62` | Nothing guards against overwriting: `--out data/raw` would replace the real multi-GB dumps and their manifest. Files are written in place, not atomically. |
| L41 | `xtask/src/gen_fixtures.rs:43` | Large `--synthetic` runs keep every line in memory, parse it twice, and read the whole output into memory to hash it. |
| L42 | `xtask/src/gen_fixtures.rs:18`, tests, `app/src/test_db.rs:33` (seam:tooling-fixtures) | The OEWN file name `english-wordnet-2025.xml.gz` is hardcoded in five places. After a `sources.toml` bump, fixtures would be built without OEWN and nothing would warn. |
| L43 | `updater/examples/update_rss.rs:138`, `:128`, `:58` | The RSS harness exits 0 on any error, not just a requested cancel. It doesn't check for the leftover `dict.db.new.tmp`. `--only <typo>` silently runs with zero sources. |

## Low: tests and fixtures

| # | Location | Finding |
|---|---|---|
| L44 | `importer/tests/import.rs:69`, `dict-cli/tests/golden.rs:26`, `updater/src/download.rs:628`, `updater/src/manifest.rs:223`, `xtask/src/bench.rs:1040`, `xtask/src/gen_fixtures.rs:121` (7 reviewers) | **Temp dirs leak** (the CLAUDE.md lesson that was never applied). The shared `OnceLock` fixture dirs are never removed (about 60 found in `$TMPDIR`), and unit-test dirs leak whenever a test panics. Use `CARGO_TARGET_TMPDIR` in integration tests and a Drop guard in unit tests. |
| L45 | `dict-cli/tests/golden.rs:771` | Several CLI calls don't assert their exit status. `entry 999999` only asserts `!success()`, so a panic (exit 101) would also pass. |
| L46 | `importer/tests/import.rs:1002` | `&xml[..len/2]` can land in the middle of a UTF-8 character (the fixture has IPA). Use `floor_char_boundary`. |
| L47 | `importer/tests/import.rs:1196` | `match_breakdown_is_counted` hardcodes a fixture-specific `- 1`. |
| L48 | `updater/tests/update.rs:268` | The stalled-download cancel test can pass without ever reaching the stall. Trigger the cancel from progress instead of a 500 ms sleep. |
| L49 | `updater/tests/update.rs:530` | The unreachable-server test races with other tests for the port it just freed, so it can fail intermittently. |
| L50 | `updater/tests/update.rs:456` | No test covers an importer failure on downloaded data, which would check that cleanup runs and the live DB is kept. |
| L51 | `updater/src/manifest.rs:223` | The `parse_sources` file-name rejections are mostly untested. |
| L52 | `app/src/missing_db.rs:135` | Only `MissingDb::new` is tested. The `busy` button handling and the error branch are not, and `tried` is an anonymous tuple whose fields could be swapped without a compiler error. |
| L53 | `fixtures/src/kaikki/english.rs:50` | The doc says the corpus has synonyms with `extra`, but none do, so that importer path is not exercised. |
| L54 | `fixtures/src/kaikki/synthetic.rs:544`, `:500`, `:326` | English form entries ignore the lemma's POS ("simple past of" on an adjective). A lemma marked as having data can end up with none. The "another POS" comment is wrong. |
| L55 | `fixtures/src/wordnet.rs:366` | Duplicate members or synset ids get past the "same id" panic, so the generated XML is invalid. |
| L56 | `fixtures/src/wordnet.rs:491` | A sense relation, subcat or key pointing at a synset the entry has no sense in is silently dropped, where `build()` should panic. |

---

## Suggested order of fixes

1. **Before release:** M2 and M3 (protect the live DB during an update), M5 (startup panic), M1 (wrong word opened). Each is small.
2. **Soon:** M4 (update lock), M7 with L2–L5 (match and reverse-lookup quality), M9 with L35 (honest bench verdicts), L44 (temp dir leaks).
3. **Needs a decision from you:** L1 (should favorites and history be per etymology?), M8 (implement `xtask smoke`, or drop it from SPEC), L15 (`--db` with no value), L27 (should reverse hits ever open automatically?).
4. **Everything else:** hardening and test quality; batch it into one cleanup checkpoint.
