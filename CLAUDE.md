# makis-opendict

Offline Spanish↔English dictionary and English synonyms. Rust, egui/eframe, SQLite with FTS5.
**`SPEC.md` is the source of truth.** Read it before you start any task.

## Workflow

### Roles
- **Orchestrator:** the main Opus session. It plans each checkpoint, splits it into tasks, writes the briefs, merges the results, commits, and runs the retrospectives. It does not need to re-check every agent's change.
- **Sonnet agents, effort `high`:** focused, well-scoped tasks. Examples: `xtask ci`, `xtask fetch`, fixture generators, CLI wiring, benchmark output, theme, About screen, hotkey wiring.
- **Opus agents, effort `medium`:** complex or design-heavy tasks. Examples: importer parsing, search ranking and lemma resolution, GUI architecture.
- **Milestone reviewer:** one Opus agent, run after each checkpoint (see below).
- **Final review:** before release, a swarm of Sonnet agents (as many as needed) reviews the whole codebase.

There is no cap on the number of agents running at once. The orchestrator uses as many as the work allows.

### Rules for implementation agents
- Work only within the scope of your brief. If something outside it is broken or unclear, report it; do not fix it.
- Before you hand off, self-review your diff and make sure the crates you touched compile (`cargo check -p <crate>`). **Do not run the full test suite**: the milestone reviewer does that.
- Write tests for new logic. Running the full suite is the milestone reviewer's job, not yours.
- Your handoff lists:
  - the files you changed
  - what is done
  - what is not done or uncertain
  - any deviation from `SPEC.md`, and why
- Do not commit. The orchestrator commits.
- Read **Conventions** and **Lessons learned** below before you start.

### Parallel work
- Tasks run in parallel only if they touch separate crates or files. Each parallel agent gets its own git worktree (`isolation: "worktree"`).
- Changes to `Cargo.toml` and `Cargo.lock` at the workspace root belong to the orchestrator, or to a single designated agent per round.

### Milestone review (after each checkpoint)
- The reviewer starts with fresh context. It gets `SPEC.md`, this file, and the checkpoint's diff, but not the orchestrator's summaries.
- It runs the whole gate:
  - `cargo xtask ci`, the local CI: fmt, clippy, tests and the Windows cross-check. There is no GitHub CI.
  - the checkpoint's "done when" criteria
- It fixes every problem it finds: bugs, deviations from the spec, inconsistencies, missing tests.
- It does **not** redesign. If something needs a design change, it reports a note to the orchestrator instead.
- Its report includes the gate commands it ran and their output.

### Data
- The orchestrator downloads the real dumps once, into `data/raw/` (gitignored). Agents do not download them again.
- Agents work against generated fixtures. The real dumps are used only for the full-import "done when" checks.

### GUI milestones
Agents measure memory and startup time with scripts. The user checks the visual result.

### Commits
- One commit per checkpoint, made after the milestone review passes. It is pushed directly to `main`; there are no pull requests.
- Commit message: `Checkpoint N: <title>`.

### Retrospective (after each milestone review)
The orchestrator looks at what went wrong: problems the reviewer had to fix, agents that drifted from their brief, briefs that were unclear. It records the fix in **Lessons learned** below and adjusts how it writes briefs. Lessons that turn out to be wrong or stale are corrected or removed.

## Conventions
- **Toolchain:** Rust 1.100.1 is pinned in `rust-toolchain.toml`, edition 2024. If `cargo` isn't on PATH, prefix commands with `PATH="$HOME/.cargo/bin:$PATH"` (sourcing `~/.cargo/env` does not work in the agent sandbox).
- **Dependencies:** versions live only in the root `[workspace.dependencies]`. Crates use `foo = { workspace = true }`. Cargo 1.100 warns about unused dependencies, so add a dep only when code uses it.
- **Lints:** every crate has `[lints] workspace = true` (`unsafe_code` forbidden, clippy `all` warns, and CI turns warnings into errors).
- **Errors:** `anyhow` in binaries (`importer`, `dict-cli`, `app`, `xtask`); typed `thiserror` errors in `dict-core`'s public API.
- **Data files:** the importer reads `data/raw/kaikki-es-en.jsonl.gz` (pre-filtered by `xtask fetch`) and `data/raw/english-wordnet-2025.xml.gz`. Provenance is in `data/raw/manifest.toml`.
- **eframe 0.38:** `eframe::App` requires `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame)`; there is no `update` any more.

## Lessons learned
_(Added by the retrospectives. Keep each lesson to one line: the problem and the rule that prevents it.)_
- An unreachable URL (en-word.net) went into `sources.toml` unverified. Rule: check every external URL with a real request before it goes into config or a brief.
- The spec changed mid-checkpoint and the running agent didn't learn of it (importer lib+bin). Rule: when SPEC.md changes, message every running agent whose scope it touches.
- Fetch could leave a manifest describing a file that wasn't there. Rule: briefs for file-writing tools must state the failure invariants (what must hold on crash, error and partial write).
- Agent worktrees are created from `origin/main`, not from local commits, so they missed the prep commit. Rule: briefs for worktree agents name the base commit and start with `git merge --ff-only <sha>`.
- The fixture brief left out one quirk from SPEC "Testing" (translations without a `sense`), so the reviewer had to add it. Rule: when a brief covers SPEC-listed test cases, copy the SPEC list into the brief verbatim.
- The orchestrator handed code to the reviewer without running `cargo fmt`, and the gate failed. It happened again in CP6, after a post-merge edit. Rule: everyone (orchestrator included) runs `cargo fmt --all` before handing off, and again after any edit made after merging.
- A truncated WordNet XML was accepted silently, because the parser hit EOF without an error. Rule: every parser checks that its input really ended (closing root tag, gzip trailer, expected terminator) and has a truncation test.
- Works well: two agents changed the same data layer in parallel without conflict, because the orchestrator first committed a contract module (`dict_core::forms`) with fixed signatures. Rule: before parallel work on a shared layer, pin its interface in code.
- Test fixture DBs leak temp dirs (`$TMPDIR/importer-test-*`, `dict-cli-golden-*`). Rule: new tests put scratch files under `env!("CARGO_TARGET_TMPDIR")` or clean them up. The existing ones get fixed when their files are next touched.
- The CP4 brief told the GUI agent to call `locate_db(None)`, which contradicted SPEC's `--db` rule, and the reviewer had to add the flag. Rule: check every concrete API instruction in a brief against the SPEC sections it touches.
- Works well: a spike with numbers before the build exposed an unreachable budget (50 MB idle under macOS GPU-driver memory) early, so the user could reset it before any GUI code existed. Rule: put a measured spike before any checkpoint with a hard numeric target on unfamiliar tech.
- The CP5 reviewer's hand-run GUI wrote to the user's real eframe settings (zoom, direction, window size), and synthetic key events could reach other apps. Rule: briefs for agents that run the GUI require temp `OPENDICT_USER_DB` and app storage, input sent only to the app's own window, and any real user file backed up before the run and checked after it.
- The CP5 contract-first split (pinned `dict_core::user`, two worktree agents, GUI tests `#[ignore]`d until the merge) merged cleanly and all tests passed on the first run. Rule: keep using it for cross-crate features.
- The CP7 dialog said "2–8 minutes" because the brief assumed the user's line was the limit, but kaikki.org serves about 5–8 Mbit/s (about an hour). Rule: before a time estimate goes into the UI, measure the real server's throughput, not only that the URL is reachable.
- `cargo xtask` runs a debug build, which is too slow for multi-GB data. Rule: run real-data jobs with `cargo run --release -p xtask -- ...`.
- In the final-review fixes, two agents edited the same golden test for different findings, and one agent's changed output left the other's expectation stale. Rule: findings that touch the same test file go to one agent, or the later brief names the other agent's change in behaviour.
- A brief prescribed a new field in `UpdateOutcome`, but the app builds it with struct literals, and a new meta key (`built_at`) needed plumbing in files owned by other agents. Rule: before a brief adds a cross-crate field or value, grep its construction sites, and give the producer, plumbing and tests to one agent (or pin them first).
- The packaging brief dictated READ ME text with a wrong button name and an outdated Gatekeeper step (right-click → Open no longer works on macOS 15+). Rule: user-facing text in a brief is checked against the app's real UI strings and the current OS behaviour before it goes in.
- Cargo does not rebuild when only `MACOSX_DEPLOYMENT_TARGET` changes, so a stale binary can carry the wrong minimum macOS. Rule: build scripts verify the property of the output (`vtool -show-build`), not just the env they set.
- The CP8 prep commit added a source to `data/sources.toml` and broke the updater's integration tests, because the orchestrator ran only `--lib` tests. Rule: after editing a shared file (`sources.toml`, schema, a pinned type), run the full tests (unit and integration) of every crate that uses it before handing it to agents.
- In CP8, eight correctness reviewers found no bugs, while one reviewer judging the output as the user would found the real problems (buried good words, wrong-sense lists, bad group order). Rule: a review of a user-facing data feature includes a quality audit from the user's point of view, on rendered samples of real data.
- A CP8 ranking tweak (size buckets) fixed two words and broke two others. Rule: a ranking change is judged on before/after renders of a fixed panel of words before it is adopted, and the SPEC records what was tried and dropped.
