# Offline Dictionary — Build Spec (v1)

> v1 of the spec: v0 with the gaps filled. Items marked **[decision]** are defaults chosen here; change them before checkpoint 1 if you disagree.

## Goal
A small native desktop app for offline Spanish↔English lookup and English synonyms.
It uses open data only and builds one local database. The app never touches the network.

## Platforms
- macOS 13+ (Apple Silicon and Intel, shipped as a universal binary)
- Windows 10+ (x86_64)
- UI language is English only for v0. **[decision]**

## Stack
- Rust (stable, MSRV pinned in `rust-toolchain.toml`)
- egui via `eframe` for the UI, with a retro look (defined below). No webview-based stacks.
  - Renderer **[decision]**: `glow` (OpenGL), which uses less memory than `wgpu`. Switch to `wgpu` (Metal/DX12) only if `glow` causes problems on a target OS.
  - Repaint is reactive (no continuous redraw), so the app uses no CPU when idle.
- SQLite via `rusqlite` with the `bundled` feature, which includes FTS5
- Global hotkey: the `global-hotkey` crate (eframe has none of its own). Its events arrive off the UI thread, so the handler must call `ctx.request_repaint()` and then show and focus the window with `ViewportCommand`s.
- Platform paths: the `directories` crate

### Licensing of the stack
- egui, eframe and the other UI crates are MIT/Apache-2.0. They require no in-app attribution beyond the usual license notices for third-party crates, which are generated with `cargo-about` and listed on the About screen.
- App code license: **[decision]** MIT OR Apache-2.0. This is separate from the data license.

## Data sources

| Use | Source | File | License |
|---|---|---|---|
| ES→EN | kaikki.org, English-Wiktionary extract, Spanish | `kaikki.org-dictionary-Spanish.jsonl` | CC-BY-SA 4.0 + GFDL |
| EN→ES | kaikki.org, English-Wiktionary extract, English | `kaikki.org-dictionary-English.jsonl` (multi-GB) | CC-BY-SA 4.0 + GFDL |
| EN synonyms | **Open English WordNet** (latest yearly release, WN-LMF XML) **[decision]** | `english-wordnet-20XX.xml.gz` | CC-BY 4.0 |
| EN synonyms | `synonyms` / `antonyms` fields of the English kaikki entries | (same as above) | CC-BY-SA 4.0 + GFDL |

Notes:
- **Open English WordNet over Princeton WordNet 3.1:** Princeton WordNet is no longer maintained. OEWN is its maintained successor and has the same structure. Princeton's license is BSD-style, not CC-BY-SA, so the v0 note "license notes (CC-BY-SA)" was not right for WordNet either way.
- **Share-alike:** `dict.db` is a derivative of Wiktionary, so any `dict.db` that is distributed is CC-BY-SA 4.0. The app code keeps its own license.
- **Pinned dumps:** each dump's URL, date, and SHA-256 are recorded in `data/sources.toml`. The importer refuses a file whose checksum does not match unless it is run with `--allow-unpinned`.
- **Download step:** `xtask fetch` downloads the pinned files into `data/raw/`. This is the only networked step. The importer itself runs offline.
- **Attribution inside the app:** an "About & Licenses" view with each source, its dump date, its license, and links. This metadata is read from the `meta` table, so it always matches the DB that is loaded.

## Architecture

Cargo workspace:

```
crates/
  dict-core/   schema, migrations, text folding, query API (no UI, no network)
  importer/    CLI: raw dumps -> dict.db
  dict-cli/    CLI query tool (checkpoint 3); also the target of the benchmarks
  app/         egui/eframe GUI
xtask/         fetch, bench, fixture generation, packaging
data/
  sources.toml pinned dump URLs + checksums
  raw/         downloaded dumps (gitignored)
```

- `importer` reads the raw dumps by **streaming**, one JSONL line at a time and the XML as a stream. It never loads a whole file into memory, so peak RSS stays under 1 GB even on the English dump.
  - It writes to `dict.db.tmp`, then runs `ANALYZE`, FTS `optimize` and `VACUUM`, and then renames the file atomically to `dict.db`.
  - The result is deterministic: the same inputs give an identical DB. Rows are inserted in sorted order.
  - It prints import stats (rows per table, skipped lines and their reasons) and writes them to `meta`.
- `app` opens `dict.db` with `SQLITE_OPEN_READ_ONLY` and the URI flag `immutable=1`. That creates no `-wal`/`-shm` files and works from read-only bundle locations.
- **DB location [decision]:** the app looks for the DB in this order: the `--db <path>` flag, the `OPENDICT_DB` environment variable, the platform data dir (`directories`), and a file next to the executable. If no DB is found, the app shows a screen that explains how to build or obtain one.
- **Schema versioning:** `meta.schema_version` is an integer. The app refuses an incompatible DB and says so clearly.
- **User DB:** `user.db` lives in the platform config/data dir. It is opened read-write and keeps its own migrations.

## Schema (draft)

```sql
-- dict.db
meta(key TEXT PRIMARY KEY, value TEXT);              -- schema_version, sources, dump dates, stats
entries(id INTEGER PRIMARY KEY, lang TEXT,           -- 'es' | 'en'
        word TEXT, word_fold TEXT, pos TEXT,
        etym_no INTEGER, ipa TEXT);
senses(id INTEGER PRIMARY KEY, entry_id INT, ord INT, gloss TEXT, tags TEXT);
examples(sense_id INT, text TEXT, translation TEXT);
translations(sense_id INT, target_lang TEXT, term TEXT, term_fold TEXT, source TEXT);
                                                     -- source: 'gloss' | 'wikt-translations'
forms(form TEXT, form_fold TEXT, entry_id INT, tags TEXT);  -- inflection -> lemma entry
relations(entry_id INT, sense_id INT NULL, kind TEXT,       -- 'syn' | 'ant'
          term TEXT, source TEXT);                          -- 'oewn' | 'wikt'
CREATE INDEX ... ON entries(lang, word_fold);
CREATE INDEX ... ON forms(form_fold);
CREATE INDEX ... ON translations(target_lang, term_fold);
CREATE VIRTUAL TABLE gloss_fts USING fts5(gloss, content='senses', tokenize='unicode61 remove_diacritics 2');

-- user.db
history(id INTEGER PRIMARY KEY, query TEXT, direction TEXT, lang TEXT, word TEXT, ts INTEGER);
favorites(lang TEXT, word TEXT, pos TEXT, added_ts INTEGER, PRIMARY KEY(lang, word, pos));
```

- Favorites and history are keyed by **(lang, word, pos)**, not by entry id. Entry ids change on every rebuild, and favorites have to survive one.
- History is capped at 1,000 rows, with consecutive duplicates collapsed. **[decision]**

## Search semantics

- **Prefix autocomplete** uses a B-tree range scan on `word_fold` (`>= q AND < q || x'FFFF'`), not FTS5. That is simpler and faster for headwords. **FTS5 is used for full-text search inside glosses**: it is the fallback when a headword lookup finds nothing, and it can also be invoked explicitly.
- **Folding:** NFD, then drop combining marks, then lowercase. So `canción` becomes `cancion`, and `ñ` becomes `n`.
- **Ranking**, so that folding does not swamp exact hits (`ano` vs `año`), from first to last:
  1. exact match (diacritics included)
  2. folded exact match
  3. inflected form → lemma
  4. prefix match, shorter first
  5. FTS gloss hit
  Within a tier, entries with more senses come first. There is no frequency data, so sense count stands in for it.
- **Lemma resolution:** this needs both kaikki mechanisms:
  - the `forms` arrays on lemma entries
  - entries whose senses are `form_of`/`alt_of`. For example, `fui` → `ir` and `ser`.
  Form-only entries are not shown as headwords; they only feed `forms`. An ambiguous form shows every lemma, each labelled with the tags of the form (e.g. "1st pers. sing. preterite of").
- **EN→ES:**
  - The primary source is the `translations` field of English entries, filtered to Spanish (`code == "es"`). Each translation is attached to its sense by the `sense` gloss text.
  - The secondary source is the reverse index of ES→EN glosses (`source='gloss'`). It is shown below the primary results with less emphasis.
- **Merging duplicates:** the dedupe key is `(lang, word, pos, etym_no)` for entries. For translations and relations it is `(normalized term, sense)`. Synonyms from OEWN and from Wiktionary are unioned, and the `source` of each is kept.
- **Direction toggle:** ES→EN / EN→ES / Synonyms. The last direction used is remembered. Words spelled the same in both languages (`once`, `red`, `sale`) follow the toggle; the app does not auto-detect the language.

## Core features
- One search box with the direction toggle
- Prefix autocomplete as you type, with no perceptible lag (see targets)
- Accent-insensitive matching with ranking as above
- A lookup of an inflected form leads to its lemma or lemmas
- Entry view: headword, IPA (if present), part of speech, numbered senses with tags, examples, translations, inflection table, synonyms and antonyms
- Click any word in an entry to look it up. The lookup uses the word's language, which comes from context: a gloss is English, a headword is Spanish.
- Back and forward navigation (Alt+←/→, Cmd+[/] on macOS)
- History and favorites in `user.db`
- Copy the entry as plain text

## UI: "retro look", defined
- A fixed palette: a warm paper/amber light theme and a near-black/amber-or-green dark theme. **No blue hues**: hue 180°–260° is excluded everywhere, including focus rings, selection, and links.
- Hard 1–2 px borders, no shadows or blur, no rounded corners above 2 px.
- One bundled OFL monospace or pixel-style font. It must cover Latin-1, Latin Extended-A, and the IPA block, so check its coverage of `ñ`, `ü`, `¿`, `¡`, and IPA.
- Text size is adjustable (Ctrl/Cmd +/−) and persisted.
- Accessibility uses AccessKit through eframe's `accesskit` feature. The search box, the results list and the entry sections all get labels.
- Window size, position and theme are persisted with eframe's `persistence` feature. History and favorites stay in `user.db`.

## Checkpoints (each with acceptance criteria)

0. **Scaffold.** Workspace, CI (GitHub Actions, macOS and Windows: fmt, clippy `-D warnings`, test), `xtask fetch`, `sources.toml`.
   *Done when:* CI is green on both OSes, and `xtask fetch` downloads the dumps and verifies their checksums.
1. **Importer: ES→EN.** Stream-parse the Spanish JSONL into entries, senses, examples, forms, and gloss translations.
   *Done when:*
   - the row counts are within the expected range and are logged to `meta`
   - `importer --sample canción` prints the entry
   - `fui` resolves to `ir` and `ser`
   - the full import takes under 10 minutes on a dev machine
2. **Importer: EN→ES and synonyms.** Stream the English dump: keep entries that have Spanish translations or syn/ant data, and add OEWN. Merge duplicates as specified.
   *Done when:* `dog` → `perro` (attached to the right sense), `happy` has OEWN synonyms that are labelled by source, and the DB size is recorded.
3. **Search core and CLI.** Folding, ranking tiers, prefix scan, FTS fallback, lemma resolution. `dict-cli query --dir es-en <q>`.
   *Done when:*
   - golden tests pass for the ranking cases (`ano`/`año`, `cancion`, `fui`, `once`, an empty query, a query with no hits)
   - the benchmark meets the lookup target
4. **GUI v1.** Search box, results list, entry view, direction toggle, and a missing-DB screen.
   *Spike first:* measure idle memory and cold start of a minimal eframe window (`glow`) with the bundled font loaded, on both OSes. If it is over budget, try `wgpu` or trim the font atlas before building further.
   *Entry view:* clickable words are laid out with `ui.horizontal_wrapped`, one link per word. Long entries are virtualized with `ScrollArea::show_rows` or by laying out only the senses that are visible.
   *Done when:* the cold-start and memory targets are met with the real DB.
5. **Navigation.** Clickable words, back and forward, history, favorites.
6. **Polish.**
   - Full keyboard use: the search box is always reachable with Ctrl/Cmd+L, ↑/↓ move through results, and Enter opens an entry.
   - A global hotkey shows and focuses the app. The default is Ctrl+Alt+D on Windows and ⌥⌘D on macOS, and it can be changed.
   - Light and dark themes that follow the OS by default.
   - The About & Licenses screen.

## Performance targets (and how they are measured)

All targets are measured on a reference machine, which is recorded in the CSV (e.g. an M1 MacBook Air and a mid-range Windows laptop), using release builds and the full DB.

| Metric | Target | Definition |
|---|---|---|
| Lookup | p95 < 10 ms | warm (DB pages cached; second run of the query set), full pipeline: fold → rank → load entry |
| Autocomplete | p95 < 5 ms | prefix query returning the top 20 |
| Cold start | < 300 ms | process spawn → first frame with the search box focused, after OS file cache warm-up |
| Idle memory | < 50 MB | macOS `footprint` phys_footprint / Windows private working set, 10 s after start, one entry shown |
| Import | < 15 min | full rebuild from all raw dumps |

- SQLite settings in the app: `cache_size` of about 8 MB, `mmap_size=0` (so the memory measurement stays honest), `temp_store=memory`.
- Benchmark CSV columns: `timestamp,git_sha,machine,os,metric,query,direction,iterations,p50_ms,p95_ms,max_ms,value`.
- `xtask bench` runs a fixed query set of 1,000 queries (mixed: exact, accent-folded, inflected, prefix, miss).

## Testing
- Fixture JSONL and WN-LMF files are produced by **generators** in `xtask` and `dict-core` test helpers, not written by hand. They cover the kaikki quirks: `form_of` entries, multiple etymologies, translations without a `sense`, missing fields, and unknown fields that must be ignored.
- Golden tests for search ranking run against a small generated DB.
- Property tests (`proptest`) for folding: folding is idempotent, and its output never contains combining marks.
- A smoke test that does an import, then a query, then checks the result, running against a 1% sample of the real dumps. It is opt-in and stays out of CI, because the data is too large for CI.

## Packaging (v0 minimum)
- macOS: an `.app` bundle, ad-hoc signed. Notarization is out of scope for v0.
- Windows: a portable `.zip` containing `app.exe`. An MSI installer is out of scope for v0.
- `dict.db` is distributed as a separate download next to the app, not embedded in the binary.

## Later (not v0)
- Tatoeba example sentences (CC-BY 2.0 FR)
- Updating the DB from fresh dumps inside the app
- "Did you mean" suggestions for misspellings (trigram or edit-distance)
- Spanish synonyms view (the data is already present in the ES entries)
- Notarization, an MSI installer, auto-update
