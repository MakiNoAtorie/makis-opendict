# Offline Dictionary — Build Spec (v1)

> v1 of the spec: v0 with the gaps filled. Items marked **[decision]** are defaults chosen here; change them before checkpoint 1 if you disagree.

## Goal
A small native desktop app for offline Spanish↔English lookup and English synonyms.
It uses open data only and builds one local database.

**100% offline.** The app never connects to the internet on its own: no update checks, no telemetry, no background downloads. Everything it needs is bundled or in `dict.db`. The internet is used in exactly two situations:
- during development (cargo, `xtask fetch`)
- when the end user presses **Update database** in the app (checkpoint 7). Nothing else triggers it.

Outside those two cases everything works 100% offline, for as long as needed. All network code lives in one crate, `updater`. `cargo xtask ci` enforces this: it fails if a networking crate appears in the dependency tree of `dict-core`, `dict-cli` or `importer`, or of `app` once `updater` is pruned from it (`cargo tree --prune updater`).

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
| ES→EN | kaikki.org raw English-Wiktionary extract, entries with `lang_code == "es"` | `raw-wiktextract-data.jsonl.gz` (~3 GB gz, ~25 GB uncompressed), stored filtered as `kaikki-es-en.jsonl.gz` | CC-BY-SA 4.0 + GFDL |
| EN→ES | same file, entries with `lang_code == "en"` | (same as above) | CC-BY-SA 4.0 + GFDL |
| EN synonyms | **Open English WordNet** (latest yearly release, WN-LMF XML) **[decision]** | `english-wordnet-20XX.xml.gz` | CC-BY 4.0 |
| EN synonyms | `synonyms` / `antonyms` / `hyponyms` / `hypernyms` / `coordinate_terms` / `related` fields of the English kaikki entries | (same kaikki file) | CC-BY-SA 4.0 + GFDL |
| EN synonyms | **Moby Thesaurus II** (Grady Ward), Project Gutenberg #3202, from the `words/moby` mirror **[decision, CP8]** | `moby-thesaurus.txt` (~25 MB, plain text) | Public domain |

Notes:
- **Open English WordNet over Princeton WordNet 3.1:** Princeton WordNet is no longer maintained. OEWN is its maintained successor and has the same structure. Princeton's license is BSD-style, not CC-BY-SA, so the v0 note "license notes (CC-BY-SA)" was not right for WordNet either way.
- **Share-alike:** `dict.db` is a derivative of Wiktionary, so any `dict.db` that is distributed is CC-BY-SA 4.0. The app code keeps its own license.
- **Why the raw dump:** kaikki's per-language files (`kaikki.org-dictionary-<Lang>.jsonl`) are deprecated and due for removal. The raw dump is the supported format. (kaikki's `es-extract` comes from *Spanish* Wiktionary, so its glosses are in Spanish and it is not usable here.)
- **Filtered at download time:** the full dump is about 2.9 GB because it covers every language in English Wiktionary. `xtask fetch` streams it (download → gunzip → filter → gzip) and never stores the full dump. Two filters run: it keeps only entries with `lang_code` `es` or `en`, and it removes every translation that is not Spanish (in the top-level `translations` and in each sense's `translations`). It also removes the `categories` lists (top level and per sense), which are Wiktionary maintenance data and are never used. Every other field is kept, so later checkpoints can still use it. The result is `data/raw/kaikki-es-en.jsonl.gz`, which is what the importer reads. Once `dict.db` is built, `data/raw/` can be deleted.
- **Moby Thesaurus:** 30,259 headwords and 2.5M synonym pairs, broad and literary, which suits writing narrative. It has no parts of speech, senses or ranking, so the importer attaches its words to WordNet senses (see "Synonyms view"). The file is fetched from `https://raw.githubusercontent.com/words/moby/master/words.txt`: Gutenberg's own server refuses this file (`503 Response object too large`) and its mirrors are slow. The mirror's content equals Gutenberg's `mthesaur.txt` except that it ends with a newline and repairs one line that Gutenberg's copy splits in two. Format: one line per headword, `headword,term,term,...`, CRLF line ends, ASCII.
- **Examples:** only short usage examples are imported. Quotations (kaikki example `type == "quotation"`, or any example with a `ref`) are dropped in both languages. They are mostly dated literary citations (550k English ones, averaging 300 characters) that document a word's history, not its use.
- **Sources, no pinning:** `data/sources.toml` lists each source's URL, license and attribution. Checksums are not pinned: kaikki serves only mutable "latest" URLs, regenerated about weekly, with no dated archives.
- **Update step:** `xtask fetch` is the only networked step, and it is run only when someone wants fresh data. It downloads into `data/raw/` and writes `data/raw/manifest.toml`. For each file the manifest records the URL, the download time, the HTTP `Last-Modified`, and the SHA-256 and size of both the upstream bytes and the stored file. For the kaikki dump it also records the number of lines read and kept. The importer runs offline and copies the manifest into `meta`, so the About screen shows exactly which data the DB was built from.
- **Attribution inside the app:** an "About & Licenses" view with each source, its dump date, its license, and links. This metadata is read from the `meta` table, so it always matches the DB that is loaded.

## Architecture

Cargo workspace:

```
crates/
  dict-core/   schema, migrations, text folding, query API (no UI, no network)
  fixtures/    generators for test fixtures (kaikki JSONL, WN-LMF); test-only, never shipped
  importer/    CLI: raw dumps -> dict.db
  dict-cli/    CLI query tool (checkpoint 3); also the target of the benchmarks
  updater/     the only networked crate: download + streaming filter (checkpoint 7)
  app/         egui/eframe GUI
xtask/         fetch, bench, fixture generation, packaging
data/
  sources.toml source URLs, licenses, attribution
  raw/         downloaded dumps + manifest.toml (gitignored)
```

- `importer` is a library plus a thin CLI binary, so the app can run the same import in-process for an update (checkpoint 7).
- `importer` reads the raw dumps by **streaming**, one JSONL line at a time and the XML as a stream. It never loads a whole file into memory. Peak RSS is measured and recorded but has no hard limit during development **[decision, CP8]**; it was about 945 MB with Moby.
  - It writes to `dict.db.tmp`, then runs `ANALYZE`, FTS `optimize` and `VACUUM`, and then renames the file atomically to `dict.db`.
  - The result is deterministic: the same inputs give an identical DB. Rows are inserted in sorted order. The one exception is `meta.built_at`, the build time in Unix seconds (`SOURCE_DATE_EPOCH` if set, or a value passed by the caller), which About shows as "Built". **[decision, final review]**
  - It prints import stats (rows per table, skipped lines and their reasons) and writes them to `meta`.
- `app` opens `dict.db` with `SQLITE_OPEN_READ_ONLY` and the URI flag `immutable=1`. That creates no `-wal`/`-shm` files and works from read-only bundle locations.
- **DB location [decision]:** the app looks for the DB in this order: the `--db <path>` flag, the `OPENDICT_DB` environment variable, the platform data dir (`directories`, project `makis-opendict`, local data dir), on macOS the bundled copy in the `.app`'s `Contents/Resources/dict.db`, and a file next to the executable (on macOS inside a `.app` bundle, also the folder that contains the `.app`, since the executable sits in `Contents/MacOS`). An explicit `--db` or `OPENDICT_DB` is authoritative: if it is set, nothing else is tried, so a typo can't silently open a different DB. A `--db` given with no value or an empty value counts as set, and is an error rather than being ignored. If no DB is found, the app shows a screen that explains how to build or obtain one.
- **Schema versioning:** `meta.schema_version` is an integer. The app refuses an incompatible DB and says so clearly.
- **User DB:** `user.db` lives in the platform config/data dir. It is opened read-write and keeps its own migrations.

## Schema

The authoritative DDL is `dict_core::schema` (`DICT_TABLES` + `DICT_INDEXES`). This is a summary.

```sql
-- dict.db
meta(key TEXT PRIMARY KEY, value TEXT);              -- schema_version, sources, dump dates, stats, built_at
entries(id INTEGER PRIMARY KEY, lang TEXT,           -- 'es' | 'en'
        word TEXT, word_fold TEXT, pos TEXT,
        etym_no INTEGER NOT NULL DEFAULT 0,           -- 0 = no etymology number
        ipa TEXT, n_senses INTEGER);                  -- n_senses: ranking tiebreak
senses(id INTEGER PRIMARY KEY, entry_id INT, ord INT, gloss TEXT, tags TEXT);  -- tags space-separated
examples(sense_id INT, ord INT, text TEXT, translation TEXT);
translations(entry_id INT, sense_id INT NULL,       -- sense_id NULL: not matched to a sense
             sense_label TEXT NULL,                  -- Wiktionary translation-table label, e.g. 'animal'
             target_lang TEXT, term TEXT, term_fold TEXT, tags TEXT,
             source TEXT);                           -- source: 'gloss' | 'wikt-translations'
-- inflection -> lemma entry, stored compactly (read it only through dict_core::forms):
tagsets(id INTEGER PRIMARY KEY, tags TEXT);          -- ids in tag-string order; '' = no tags
taggroups(id INT, tagset INT, PRIMARY KEY(id, tagset)) WITHOUT ROWID;
forms(entry_id INT, ord INT, form TEXT, form_fold TEXT NULL,  -- form_fold NULL when equal to form
      taggroup INT, PRIMARY KEY(entry_id, ord)) WITHOUT ROWID; -- one row per (entry, form)
-- forms_flat: a view with the logical rows (form, form_fold, entry_id, tags), for debugging
rel_labels(id INTEGER PRIMARY KEY, label TEXT UNIQUE);     -- each relation group label stored once
relations(entry_id INT, ord INT,                            -- ord: display order within the entry
          sense_id INT NULL, kind TEXT,                     -- 'syn' | 'ant' | 'similar' | 'narrower' | 'broader' | 'sibling' | 'related'
          label_id INT NULL,                                -- rel_labels: wikt sense label; oewn and moby: synset definition
          term TEXT, source TEXT,                           -- 'oewn' | 'wikt' | 'moby'
          flags INTEGER NOT NULL DEFAULT 0,                 -- bit 0: offensive (see "Synonyms view")
          PRIMARY KEY(entry_id, ord)) WITHOUT ROWID;
-- text columns are NOT NULL except ipa, tags, examples.translation, relations.sense_id, relations.label_id; meta is WITHOUT ROWID
CREATE INDEX ... ON entries(lang, word_fold);
CREATE INDEX ... ON forms(coalesce(form_fold, form));
CREATE INDEX ... ON translations(target_lang, term_fold);  -- plus translations(sense_id)
-- plus senses(entry_id, ord), examples(sense_id, ord); relations needs no index (its primary key is entry_id, ord)
CREATE VIRTUAL TABLE gloss_fts USING fts5(gloss, content='senses', content_rowid='id', tokenize='unicode61 remove_diacritics 2');

-- user.db
history(id INTEGER PRIMARY KEY, query TEXT, direction TEXT, lang TEXT, word TEXT, pos TEXT, ts INTEGER);
favorites(lang TEXT, word TEXT, pos TEXT, added_ts INTEGER, PRIMARY KEY(lang, word, pos));
```

- Favorites and history are keyed by **(lang, word, pos)**, not by entry id. Entry ids change on every rebuild, and favorites have to survive one. **[decision, final review]** So they don't tell etymologies apart: entries of one word and POS share one favorite, and a History or Favorites item opens the first etymology. Only the in-session reselect after a DB update keeps the shown `etym_no`.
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
  Within a tier, entries with more senses come first. There is no frequency data, so sense count stands in for it. Refinements:
  - Tier 1 ignores case but not diacritics (`AÑO` is exact for `año`).
  - In tier 3, lemmas reached through a form spelled exactly like the query come first (`anos` → `ano` before `año`).
  - Tier 5 orders by FTS relevance (bm25) first, because sense count favours long entries that mention a word only in passing.
  - Autocomplete lists folded-equal headwords first, then the lemmas of the typed text if it is an inflected form, then prefix matches, shorter first.
- **Lemma resolution:** this needs both kaikki mechanisms:
  - the `forms` arrays on lemma entries
  - entries whose senses are `form_of`/`alt_of`. For example, `fui` → `ir` and `ser`.
  Form-only entries are not shown as headwords; they only feed `forms`.
  - Chains are followed: about 7% of `form_of` links point at a word that is itself only a form (`notados` → `notado` → `notar`). The importer resolves these transitively, up to 3 hops, and keeps the tags of the original form (checkpoint 3). An ambiguous form shows every lemma, each labelled with the tags of the form (e.g. "1st pers. sing. preterite of").
- **EN→ES:**
  - The primary source is the `translations` field of English entries, filtered to Spanish (`code == "es"`).
  - **Attaching translations to senses:** a translation's `sense` is a short translation-table label ("animal", "male canine", "contented, joyous"). It almost never equals a gloss: in the 2026-10-30 dump, 652 of 146,597 do. The importer matches labels to senses with a word-overlap score and an order constraint, because translation tables follow sense order (a monotonic alignment). A label with no confident match keeps `sense_id NULL`. The label is always stored, so the UI can show "animal: perro" either way. The same matching applies to Wiktionary synonyms that carry a `sense` label.
  - The secondary source is the reverse index of ES→EN glosses (`source='gloss'`). It is shown below the primary results with less emphasis. When a query has no primary hits, the GUI and the CLI both show the first reverse hit's entry. **[decision, final review]**
- **Merging duplicates:** the dedupe key is `(lang, word, pos, etym_no)` for entries. For translations and relations it is `(normalized term, sense)`. Synonyms from OEWN and from Wiktionary are unioned, and the `source` of each is kept.
- **Synonyms view [decision, CP8]:** for writing, exact synonyms are not enough, so the view also shows words that are close in meaning, ranked by how close they are. See "Synonyms view" below.
- **Direction toggle:** Synonyms / ES→EN / EN→ES. **[decision, post-CP8]** Synonyms comes first and is the default on first launch, because the app is mainly a thesaurus for writing. The last direction used is remembered. Words spelled the same in both languages (`once`, `red`, `sale`) follow the toggle; the app does not auto-detect the language.

## Synonyms view

Relations exist for `en` entries only. Every relation row has a `kind`:

| kind | From OEWN (per synset of the entry; `sense_label` = synset definition) | From Wiktionary (kaikki field) | Shown as |
|---|---|---|---|
| `syn` | other members of the synset | `synonyms` | Synonyms |
| `similar` | members of `similar` and `also` targets, plus the lemma of sense-level `similar`/`also` targets (e.g. act → act up) | — | Synonyms (after `syn`) |
| `narrower` | members of `hyponym` targets (not `instance_hyponym`) | `hyponyms` | More specific |
| `sibling` | nouns only: members of the other hyponyms of each `hypernym` target, only when that hypernym has at most 25 hyponyms | `coordinate_terms` | Same kind |
| `broader` | members of `hypernym` targets (not `instance_hypernym`) | `hypernyms` | More general |
| `related` | — | `related` | Related |
| `ant` | `SenseRelation relType="antonym"` | `antonyms` | Antonyms |

- Wiktionary relations carrying a `sense` label go through the same label-to-sense matcher as synonyms. Wiktionary labels that start with `antonym(s) of` are treated as no label.
- **Not a term (dropped, all sources):** a term containing `:` or a markup character (`[ ] < > { }`), which covers namespace links (`Thesaurus:`, `Category:`, `w:`, `mul:`) and loses only a handful of real terms such as `4:20`; a term with no letter or digit (`—`, `=`, `?`); a term containing `“`, `”` or ` · `; a term longer than 60 characters (prose fragments).
- **Moby** rows are `kind='syn'`, `source='moby'`. A Moby headword's terms are attached to one OEWN synset each:
  - The neighbourhood `N(s)` of a synset `s` of the headword (any part of speech) is the members of `s` and of its `similar`, `also`, `hyponym` and `hypernym` targets, minus the headword.
  - `score(x, s)` = the number of words `n` in `N(s)` whose own Moby list contains `x`, plus 3 if `x` is itself in `N(s)`.
  - `x` goes to the synset with the highest score, if that score is ≥ 2. Ties go to the synset that comes first in the entry's sense order. The row's `sense_label` is that synset's definition, and it belongs to the `en` entry of the synset's part of speech.
  - Terms with no synset scoring ≥ 2 are "unattached". They go to the `en` entry of the headword with the most senses (ties: noun, verb, adj, adv, other), with `sense_label` NULL, in Moby's order.
  - A Moby headword with no `en` entry is skipped and counted in the import stats.
  - Measured on 20 test words, this puts walk → stroll, saunter, amble, trudge, traipse, slink under "use one's feet to advance", and sad → melancholy, mournful, doleful, sorrowful under "experiencing or showing sorrow".
- **Moby and parts of speech:** if a Moby term `x` is a known word (an OEWN lemma or an `en` entry), only synsets of a part of speech that `x` has are candidates for it. An unattached term goes to the headword's `en` entry with the most senses among those whose part of speech `x` has; if `x` is unknown or none matches, it goes to the headword's entry with the most senses, as above.
- **Moby tie details [decision, CP8 review]:** a Moby headword matches OEWN lemmas and entries by exact spelling first, and by fold only if there is no exact match. Candidate synsets across parts of speech are ordered by their entry's sense count (most first), then noun, verb, adj, adv, then sense order. Unattached ties after the part-of-speech rule go to the lowest `etym_no`, then the lowest entry id. A Moby file that is present but yields no headword or no pair is an error (a saved error page, not a thesaurus), and a leading UTF-8 BOM is ignored.
- **Keep rule:** an English kaikki entry is also kept if it has any relation of the new kinds or is a Moby headword. This keeps many rare words (about 345k `en` entries in all); rare, archaic and literary words are wanted, since the app is used to write narrative.
- **Deduplication:** within one entry, a term appears at most once among the non-antonym kinds, and never equals the headword (folded comparison). Spelling variants count as the same term: the comparison key is the fold with hyphens, spaces, apostrophes and periods removed, a final `our` → `or`, `ise`/`yse` → `ize`/`yze` and `isation` → `ization`, a final `tre` → `ter`, `ae`/`oe` → `e`; the first spelling in row order is kept (jewelry/jewellery shows once). If it occurs more than once, an occurrence in a meaning group beats one in an unlabelled group: Wiktionary rows with neither a matched sense nor a label, and the unattached Moby group. Otherwise only its first occurrence in row order (below) is kept. Example: Wiktionary lists stroll, saunter and amble as unlabelled hyponyms of `walk`; they belong under the OEWN sense "use one's feet to advance", where Moby attaches them. Within a meaning group the kind precedence is `syn` (oewn, wikt) > `similar` > `narrower` > `syn` (moby, attached) > `sibling` > `broader` > `related`. Antonyms are deduplicated separately, with the same rule.
- **Row order** (`relations.ord`, the display order). Deduplication runs first, on the base order: meaning groups (sense-attached rows, then Wiktionary label groups, then OEWN synset groups in sense order), then the unlabelled Wiktionary group, then the unattached Moby group; within a group, kind in the precedence above, then source order (oewn, wikt). Then the order is refined **[decision, CP8 review]**:
  - **Groups:** meaning groups with a core size of 3 or more come first, then the others, each set in its base order. The core size is the number of oewn/wikt terms (not Moby) in the group's Synonyms (`syn`, `similar`) and More specific tiers after deduplication. Then the unlabelled Wiktionary group, then the unattached Moby group. (Size buckets were tried and dropped: they put sad's and cold's main senses fifth.) The loader shows groups in `ord` order and never re-sorts them.
  - **Terms within a tier,** a stable sort by: offensive last; then, only in the unlabelled Wiktionary group and in every Related tier, compounds of the headword last (the folded term contains the folded headword and is longer); then terms "endorsed by Moby" first (`x` is in the headword's Moby list, or the headword is in `x`'s); then by Moby overlap, highest first: `|L(h) ∩ L(x)| / sqrt(|L(h)|·|L(x)|)`, where `L(w)` is the folded Moby list of `w` (0 if either is not a Moby headword); then the base order. In the Synonyms tier the three blocks (syn oewn/wikt, then similar, then attached Moby) stay in that order and each is sorted on its own; attached Moby terms sort by offensive last, attachment score (highest first), overlap, then Moby order. (Overlap first was tried and gave no better tops.)
  - **The unattached Moby group:** offensive last, then terms whose part of speech does not match the entry (known words only), then overlap, then Moby order.
  - Measured effect: walk's "More specific" starts traipse, stroll, saunter, waddle, amble instead of tramp down, trample.
- **Offensive terms:** a fixed list of about 35 unambiguous slurs (in the importer; words that are slurs only in some senses, such as coon or gyp, are not on it) sets bit 0 of `relations.flags`. They are kept, because a writer may need them, but sorted last and marked.
- **Display:**
  - In the Synonyms direction, each meaning group shows these tiers in order: **Synonyms** (`syn` from oewn/wikt, then `similar`, then attached Moby `syn`), **More specific**, **Same kind**, **More general**, **Related**, **Antonyms**. The unattached Moby group comes last, titled "More from Moby Thesaurus (all senses)".
  - A Synonyms tier that holds only attached Moby terms is titled **Close in meaning** instead (those are thesaurus neighbours, not WordNet or Wiktionary synonyms).
  - Each tier shows its first 15 terms, then a "+N more" link that expands the tier; the link never breaks across lines. A Same kind tier starts folded (no terms shown, only "+N more") when its group has no Synonyms/Close in meaning tier and no More specific tier. Every term stays clickable.
  - Offensive terms are shown with "(offensive)" after them, in the GUI, the plain text and the CLI.
  - The ES→EN and EN→ES directions show only `syn` and `ant` from oewn and wikt, as before.
  - Copy as plain text and `dict-cli` print every tier, without truncation.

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
- Bundled fonts, all checked for Latin-1, Latin Extended-A, IPA and the Greek letters IPA uses (`ñ ü ¿ ¡ ɲ ʎ ɾ β θ`). They are subsets kept in `crates/app/assets/fonts/`, with licenses and provenance in `FONTS.md` there.
  - **Default: DejaVu Sans Mono.**
  - Options: Fixedsys Excelsior, GNU Unifont, Cozette (pixel fonts), and Iosevka Term.
  - The chosen font is persisted. Only that font is loaded, and switching takes effect without a restart.
  - Pixel fonts are drawn only at whole multiples of their grid size (16 px; 13 px for Cozette), so for them text size steps through those multiples.
- Text size is adjustable (Ctrl/Cmd +/−) and persisted.
- Accessibility uses AccessKit through eframe's `accesskit` feature. The search box, the results list and the entry sections all get labels.
- Window size, position and theme are persisted with eframe's `persistence` feature. History and favorites stay in `user.db`.

## Checkpoints (each with acceptance criteria)

0. **Scaffold.** Workspace, local CI, `xtask fetch`, `sources.toml`.
   - Local CI is `cargo xtask ci`, run on the dev Mac. There is no GitHub Actions. It runs:
     - `cargo fmt --check`
     - `cargo clippy --workspace --all-targets -- -D warnings`
     - `cargo test --workspace`
     - a Windows cross-check: `cargo clippy --target x86_64-pc-windows-gnu`. This needs `mingw-w64` for the bundled SQLite C build. It catches Windows-only compile errors but does not run anything.
   - Behavior on Windows is checked by hand on a Windows machine at GUI milestones.
   *Done when:* `cargo xtask ci` passes, including the Windows cross-check, and `xtask fetch` downloads the dumps and records their SHA-256 and metadata in `data/raw/manifest.toml`.
1. **Importer: ES→EN.** Stream-parse the Spanish (`lang_code == "es"`) entries of the raw dump into entries, senses, examples, forms, and gloss translations. Folding (`dict_core::fold`) is built here, because the importer needs it for `word_fold`/`form_fold`.
   *Done when:*
   - the row counts are within the expected range and are logged to `meta`. Ranges, from the 2026-10-30 dump (814k Spanish lines, 85% of them form-only): `es` entries 100k–135k, senses 120k–180k, examples 5k–10k (usage examples only; quotations are dropped, see "Data sources → Examples": 6.9k kept, 13k dropped), forms 1.5M–2.6M logical rows (`stats.forms.flat_rows`: 1.67M usable lemma `forms` rows plus 731k `form_of`/`alt_of` links, before deduplication)
   - `importer --sample canción` prints the entry
   - `fui` resolves to `ir` and `ser`
   - the full import takes under 10 minutes on a dev machine
2. **Importer: EN→ES and synonyms.** Stream the English (`lang_code == "en"`) entries of the raw dump: keep entries that have Spanish translations or syn/ant data, or that appear in OEWN, and add OEWN. Merge duplicates as specified.
   - OEWN is parsed as a stream (WN-LMF XML). Its `DOCTYPE` names an external DTD URL, which must never be fetched. Synonyms of a word are the other members of each of its synsets, labelled with the synset definition. Antonyms come from `SenseRelation relType="antonym"`. OEWN parts of speech map n→noun, v→verb, a/s→adj, r→adv. An English headword counts as "in OEWN" only if OEWN has the same lemma *and* mapped pos. An OEWN lemma with no kept kaikki headword of that pos gets a minimal `en` entry, with one sense per synset (the definition as gloss) and IPA from OEWN, so the Synonyms view covers it.
   - Expected ranges, from the 2026-10-30 dump: 182k English headwords have Spanish translations or syn/ant, and OEWN adds some. `en` entries 180k–280k; `wikt-translations` rows 130k–150k; relations 0.8M–1.8M; `en` examples 70k–110k (usage examples only).
   *Done when:* `dog` → `perro` (attached to the right sense), `happy` has OEWN synonyms that are labelled by source, and the DB size is recorded.
3. **Search core and CLI.** Folding, ranking tiers, prefix scan, FTS fallback, lemma resolution. `dict-cli query --dir es-en <q>`.
   - Carried over from checkpoints 1–2:
     - **Chained form_of resolution:** see "Lemma resolution".
     - **Compact `forms` storage, without losing anything:** store each tag set once, referenced by id. Today it is 196 MB of the 500 MB DB.
     - **Merging lemma labels in the display:** `fui` shows two near-identical tag sets, one from the form entry and one from the lemma's table.
     - **Mapping kaikki pos `name` (proper noun) to OEWN `n`:** without it, "Paris" gets a separate OEWN-only noun entry.
   *Done when:*
   - golden tests pass for the ranking cases (`ano`/`año`, `cancion`, `fui`, `once`, an empty query, a query with no hits)
   - the benchmark meets the lookup target
4. **GUI v1.** Search box, results list, entry view, direction toggle, and a missing-DB screen.
   *Spike first:* measure idle memory and cold start of a minimal eframe window (`glow`) with the bundled font loaded, on both OSes. If it is over budget, try `wgpu` or trim the font atlas before building further. *(Done: glow ~120 ms / 102–112 MB, wgpu ~110 ms / 130–139 MB on an M4; glow kept, wgpu dropped, target raised to 120 MB. Results in `bench/results.csv`, harness `cargo xtask gui-bench`.)*
   *Entry view:* clickable words are laid out with `ui.horizontal_wrapped`, one link per word. Long entries are virtualized with `ScrollArea::show_rows` or by laying out only the senses that are visible.
   *Done when:* the cold-start and memory targets are met with the real DB.
5. **Navigation.** Clickable words, back and forward, history, favorites, copy the entry as plain text.
   - `user.db` API: `dict_core::user` (`UserDb`, `WordKey`; `OPENDICT_USER_DB` overrides the path). Migrations use `PRAGMA user_version`. A `user.db` from a newer program version is refused and never modified, and the app then runs with in-memory history and favorites and says so.
   - Back/forward is an in-memory stack of visited entries, each with its query and direction. Visiting a new entry after going back drops the forward part. Clicking a word in an entry pushes a new visit. Typing in the search box does not push a visit; opening a result does (selecting a result with the mouse or Enter, or the auto-selected first hit once typing pauses for ~500 ms).
   - History and favorites are panels or lists reachable from the main window. Each item reopens its entry through `Dict::find_entries`. Items whose word is gone after a DB rebuild stay listed, greyed out.
   *Done when:*
   - the back/forward, history-cap, duplicate-collapsing and favorites-survive-rebuild cases are covered by tests (the rebuild case uses two fixture DBs with different entry ids)
   - a corrupt or newer `user.db` never stops the app from starting
   - the idle memory and cold start targets still hold
6. **Polish.**
   - Full keyboard use: the search box is always reachable with Ctrl/Cmd+L, ↑/↓ move through results, and Enter opens an entry. Ctrl/Cmd+Shift+←/→ switch to the previous/next direction (Synonyms, ES→EN, EN→ES, wrapping around), focus the search box with its text selected, and search its query in the new direction.
   - A global hotkey shows and focuses the app. The default is Ctrl+Alt+D on Windows and ⌥⌘D on macOS, and it can be changed.
   - Light and dark themes that follow the OS by default.
   - The About & Licenses screen, which includes the license of every bundled font.
   - A font picker, offering the bundled fonts listed under "retro look".
   - *Carried over from the CP4 review (done in CP6, except shipping the license files, which moved to Packaging):*
     - Text size: turn off egui's built-in `zoom_with_keyboard`, which scales by any factor and may persist it. Handle Ctrl/Cmd +/− in the app, so pixel fonts keep their grid steps.
     - Pixel fonts on Windows at 125 % scaling: 16 pt becomes 20 px. The grid rule must work in physical pixels, using `pixels_per_point`.
     - Ship the font license texts. OFL and MIT require it: show them in About and put the files in the zip or bundle.
     - Scripted runs (gui-bench, screenshots, reviews) must not touch the user's real eframe storage. Add a way to turn persistence off or redirect it (e.g. an `OPENDICT_STATE_DIR` env var).
     - Shortcuts on non-US keyboard layouts: Cmd+[ / Cmd+] were not verified on a Latin American layout, where `[` is not on a base key. Check `Key::OpenBracket` delivery and offer a layout-independent alternative.
     - On macOS, Alt+←/→ rarely navigates, because the search box usually has focus and text. Revisit the rule.
     - A valid SQLite file with `user_version` 0 but unrelated tables at the `user.db` path would be migrated in place. Consider refusing a non-empty schema with `user_version` 0.
7. **In-app database update.** An "Update database" button, which is the only way the app ever goes online.
   - The download and kaikki filter code moves from `xtask` into the `updater` crate. `xtask fetch` then calls `updater`.
   - The button asks for confirmation and shows the download size (about 3 GB) and the expected time. The update then runs in the background with progress and can be cancelled: download → filter → import into `dict.db.tmp` in the platform data dir → atomic swap → reopen. The old DB stays in use until the swap. A failure or cancel leaves it untouched. **[decision, final review]** Before the swap the new DB is opened and must have entries in both languages and translations in both directions; the import fails on an empty dump. The new file is fsynced before the rename. `<data dir>/update.lock` lets only one window update at a time; a second one is refused without touching anything.
   - On Windows, a rename over a `dict.db` that is still open fails. The app must close its connection before the swap and retry or reopen after it.
   - The downloaded dump is not kept: it is filtered while streaming, and the filtered file is deleted after the import.
   *Done when:* the update completes on macOS and Windows with the real sources, a cancel at any stage leaves the old DB working, and the offline CI check still passes (`updater` pruned).

8. **Richer English synonyms.** Implement "Synonyms view": the new relation kinds from OEWN and Wiktionary, and the Moby Thesaurus as a new source with sense attachment.
   - `moby` is added to `data/sources.toml`, so `xtask fetch` and the in-app update download it like the other sources. The importer reads it from the data dir, rejects a file whose last line does not end in a newline (truncation), accepts CRLF and LF, and skips empty terms (Moby lines can end with a comma). The fixtures crate gets a Moby generator.
   - The import stats record rows per relation kind and source, attached and unattached Moby terms, and skipped Moby headwords.
   *Done when:*
   - in the Synonyms view, `necklace` (noun) lists chain, strand, choker, collar, bead, bracelet and bangle, and its Moby group includes locket and torque
   - `walk` (verb) lists stroll, saunter, amble and trudge under "use one's feet to advance"
   - `look` (verb) lists gaze, stare, glance and peek
   - `sword` lists rapier, cutlass, saber and broadsword
   - `smile` (verb) lists grin, beam, smirk and simper
   - `sad` lists melancholy and doleful under a sorrow sense (a Wiktionary sense or an OEWN synset whose gloss mentions sorrow), not in an unlabelled group
   - the headword never appears in its own lists, and a term appears at most once per entry outside the antonyms
   - the full import stays under 15 minutes, and its peak RSS is recorded (no limit, see "Architecture")
   - the DB size is recorded (the first CP8 build was 710 MB: 181 MB of it was synset definitions repeated on every row, which `rel_labels` removes), and `meta.schema_version` is 3
   - the lookup, cold-start and idle-memory targets still hold with the new DB

## Performance targets (and how they are measured)

All targets are measured on a reference machine, which is recorded in the CSV (e.g. an M1 MacBook Air and a mid-range Windows laptop), using release builds and the full DB.

| Metric | Target | Definition |
|---|---|---|
| Lookup | p95 < 10 ms | warm (DB pages cached; second run of the query set), full pipeline: fold → rank → load entry |
| Autocomplete | p95 < 5 ms | prefix query returning the top 20 |
| Cold start | < 300 ms | process spawn → first frame with the search box focused, after OS file cache warm-up |
| Idle memory | < 120 MB | macOS `footprint` phys_footprint / Windows private working set, 10 s after start, one entry shown. Judged on the p95 of the runs, like cold start; `gui-bench` exits non-zero on a miss. **[decision, CP4 spike]** This is the total and includes GPU driver memory: on macOS an empty glow window already costs ~60 MB of driver memory (wgpu ~100 MB), so the original 50 MB was unreachable with egui. The spike measured 102–112 MB with no DB. |
| Import | < 15 min | full rebuild from all raw dumps |

- SQLite settings in the app: `cache_size` of about 8 MB, `mmap_size=0` (so the memory measurement stays honest), `temp_store=memory`.
- Benchmark CSV columns: `timestamp,git_sha,machine,os,metric,query,direction,iterations,p50_ms,p95_ms,max_ms,value`.
- `xtask bench` runs a fixed query set of 1,000 queries (mixed: exact, accent-folded, inflected, prefix, miss).

## Testing
- Fixture JSONL and WN-LMF files are produced by **generators** in `xtask` and `dict-core` test helpers, not written by hand. They cover the kaikki quirks: `form_of` entries, multiple etymologies, translations without a `sense`, missing fields, and unknown fields that must be ignored.
- Golden tests for search ranking run against a small generated DB.
- Property tests (`proptest`) for folding: folding is idempotent, and its output never contains combining marks.
- A smoke test that does an import, then a query, then checks the result, running against a 1% sample of the real dumps. It is opt-in (`cargo run --release -p xtask -- smoke`) and is not part of `cargo xtask ci`, because it needs the downloaded dumps.

## Packaging (v0 minimum)
- macOS: an `.app` bundle, ad-hoc signed. Notarization is out of scope for v0. **[done]** `cargo xtask bundle` builds `target/dist/makis-opendict.app` (universal, `dev.makis.opendict`, macOS 13+, with the pixel-art app icon from `cargo xtask icon`) and `makis-opendict-<version>-macos-universal.zip` with a `READ ME FIRST.txt`. Third-party notices: `cargo about generate -m crates/app/Cargo.toml -c about.toml about.hbs -o crates/app/assets/THIRD-PARTY-NOTICES.txt` (committed; regenerate after dependency changes). eframe's `default_fonts` feature is off, since the app loads only its own fonts.
- Windows: a portable `.zip` containing `app.exe`. An MSI installer is out of scope for v0.
- `dict.db` is not embedded in the binary. **[decision, packaging]** On macOS it ships inside the `.app` (`Contents/Resources/dict.db`, opened read-only and immutable from there) in a drag-to-install `.dmg` made by `cargo xtask dmg --db <path>`, so the app works without any download. The data dir comes before the bundled copy, so an in-app update (written to the data dir) takes over from it. The plain zip without a DB stays available.
- *Carried over from the CP6 review (do these when packaging is built):*
  - Put the font license files (`crates/app/assets/fonts/licenses/`, `FONTS.md`) into the `.app` and the zip.
  - Generate the third-party crate notices with `cargo-about`, and list them on the About screen (see "Licensing of the stack").
  - Third-party notices must include ring (Apache-2.0 AND ISC, both texts) and webpki-roots (CDLA-Permissive-2.0, which `cargo-about`'s accepted list must name).
  - macOS App Translocation: a quarantined `.app` run from where it was downloaded runs from a random read-only path, so "the folder that contains the .app" won't find `dict.db`. Document "move the app before first launch", or detect translocation and say so on the missing-DB screen.

## Later (not v0)
- Update: a remaining-time estimate from the measured download rate. kaikki.org serves only about 5–8 Mbit/s, so a full update takes about an hour.
- Update: remove leftovers of a killed update (filtered dump, `.part`, `dict.db.new.tmp`) at app start, not only when the next update starts.
- Update: `rustls-platform-verifier` instead of the root store `webpki-roots` embeds at build time, so an old binary's certificates don't go stale.
- Tatoeba example sentences (CC-BY 2.0 FR)
- "Did you mean" suggestions for misspellings (trigram or edit-distance)
- Spanish synonyms view (the data is already present in the ES entries)
- Further synonym sources measured in the CP8 research and not adopted (yet): the Spanish wordnet of the Multilingual Central Repository via OMW (`omw-es`, CC BY 3.0, linked by `ili`) and the LibreOffice Spanish thesaurus (`th_es_v2.dat`)
- Notarization, an MSI installer, auto-update
