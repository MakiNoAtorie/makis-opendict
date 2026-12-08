//! Command-line query tool over `dict_core` (and the target of the benchmarks).
//!
//! - `dict-cli query --dir es-en|en-es|syn <q>`: ranked hits, EN→ES reverse hits, then the
//!   top entry in full (the first hit, else the first reverse hit, as in the app).
//! - `dict-cli complete --dir … <prefix>`: autocomplete suggestions.
//! - `dict-cli entry <id>`: one entry in full. Entries print every relation tier ("Synonyms",
//!   "More specific", ...) of every meaning group, untruncated, in every direction.
//! - `dict-cli fulltext --dir … <q>`: gloss search.
//! - `dict-cli info`: schema version, sources, stats. `dict-cli plans`: query plans.
//!
//! Every command takes `--db <path>` (else `OPENDICT_DB`, the data dir, next to the
//! executable) and `--json`. A missing DB lists the places tried and exits with status 2.
//! A closed stdout (`dict-cli … | head`) is not an error.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use dict_core::{
    Completion, Dict, Direction, Entry, EntryId, EntrySummary, GroupAnchor, Hit, LookupResult,
    RelationGroup, ReverseHit, Tier,
};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(
    name = "dict-cli",
    about = "Query an offline Spanish-English dictionary"
)]
struct Cli {
    /// Path to dict.db (default: OPENDICT_DB, the data dir, or next to the executable).
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ranked lookup, then the top entry in full.
    Query {
        /// es-en, en-es or syn.
        #[arg(long, default_value = "es-en")]
        dir: Direction,
        /// Most hits printed.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        query: String,
    },
    /// Prefix autocomplete.
    Complete {
        #[arg(long, default_value = "es-en")]
        dir: Direction,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        prefix: String,
    },
    /// One entry by id.
    Entry { id: i64 },
    /// Full-text search in glosses.
    Fulltext {
        #[arg(long, default_value = "es-en")]
        dir: Direction,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        query: String,
    },
    /// Schema version, data sources and import stats.
    Info,
    /// EXPLAIN QUERY PLAN of the search queries (debugging).
    Plans,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let loc = dict_core::locate_db(cli.db.as_deref());
    let Some(path) = loc.found else {
        eprintln!("dict-cli: no dictionary database found. Tried:");
        for c in &loc.tried {
            eprintln!("  {} ({})", c.path.display(), c.source.describe());
        }
        eprintln!("Build one with `importer build --data data/raw --out <path>`.");
        return ExitCode::from(2);
    };
    match run(&cli, &path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dict-cli: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: &Cli, path: &std::path::Path) -> anyhow::Result<()> {
    let dict = Dict::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut out = String::new();
    match &cli.cmd {
        Cmd::Query { dir, limit, query } => {
            let res = dict.lookup(query, *dir)?;
            let top = res.first_entry().map(|e| dict.entry(e.id)).transpose()?;
            if cli.json {
                out = json!({
                    "query": res.query,
                    "direction": res.direction.as_str(),
                    "hits": res.hits.iter().take(*limit).map(hit_json).collect::<Vec<_>>(),
                    "reverse": res.reverse.iter().take(*limit).map(reverse_json).collect::<Vec<_>>(),
                    "entry": top.as_ref().map(entry_json),
                })
                .to_string();
            } else {
                write_lookup(&mut out, &res, *limit);
                if let Some(e) = top {
                    out.push('\n');
                    out.push_str(&e.to_plain_text());
                }
            }
        }
        Cmd::Complete { dir, limit, prefix } => {
            let c = dict.complete(prefix, *dir, *limit)?;
            if cli.json {
                out = Value::Array(c.iter().map(completion_json).collect()).to_string();
            } else {
                for c in &c {
                    match &c.form {
                        Some(f) => out.push_str(&format!("{}  (← {f})\n", c.word)),
                        None => out.push_str(&format!("{}\n", c.word)),
                    }
                }
            }
        }
        Cmd::Entry { id } => {
            let e = dict.entry(EntryId(*id))?;
            out = if cli.json {
                entry_json(&e).to_string()
            } else {
                e.to_plain_text()
            };
        }
        Cmd::Fulltext { dir, limit, query } => {
            let hits = dict.fulltext(query, *dir, *limit)?;
            if cli.json {
                out = Value::Array(hits.iter().map(hit_json).collect()).to_string();
            } else {
                for (i, h) in hits.iter().enumerate() {
                    write_hit(&mut out, i + 1, h);
                }
            }
        }
        Cmd::Info => {
            let m = dict.meta();
            if cli.json {
                out = json!({
                    "path": dict.path().display().to_string(),
                    "schema_version": m.schema_version,
                    "meta": m.rows(),
                })
                .to_string();
            } else {
                out.push_str(&format!(
                    "{}\nschema version {}\n",
                    dict.path().display(),
                    m.schema_version
                ));
                for s in m.sources() {
                    out.push_str(&format!(
                        "source {}: {} [{}]\n",
                        s.id,
                        s.name().unwrap_or("?"),
                        s.license().unwrap_or("?")
                    ));
                }
                for (k, v) in m.stats() {
                    out.push_str(&format!("  {k} = {v}\n"));
                }
            }
        }
        Cmd::Plans => {
            let plans = dict.query_plans()?;
            if cli.json {
                out = Value::Array(
                    plans
                        .iter()
                        .map(|(name, plan)| json!({ "name": name, "plan": plan }))
                        .collect(),
                )
                .to_string();
            } else {
                for (name, plan) in plans {
                    out.push_str(&format!("{name}:\n"));
                    for l in plan {
                        out.push_str(&format!("  {l}\n"));
                    }
                }
            }
        }
    }
    if cli.json {
        out.push('\n');
    }
    write_out(&mut io::stdout().lock(), out.as_bytes())?;
    Ok(())
}

/// Writes `bytes` and flushes. A reader that went away (`| head`) is not an error: there is
/// nobody left to tell.
fn write_out(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    match w.write_all(bytes).and_then(|()| w.flush()) {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        r => r,
    }
}

fn write_lookup(out: &mut String, res: &LookupResult, limit: usize) {
    out.push_str(&format!(
        "query {:?} ({}): {} hit(s)\n",
        res.query,
        res.direction.as_str(),
        res.hits.len()
    ));
    for (i, h) in res.hits.iter().take(limit).enumerate() {
        write_hit(out, i + 1, h);
    }
    if res.hits.len() > limit {
        out.push_str(&format!("  … {} more\n", res.hits.len() - limit));
    }
    if res.direction == Direction::EnEs {
        out.push_str(&format!(
            "reverse (Spanish glosses): {} hit(s)\n",
            res.reverse.len()
        ));
        for (i, r) in res.reverse.iter().take(limit).enumerate() {
            let senses: Vec<String> = r.senses.iter().map(u32::to_string).collect();
            out.push_str(&format!(
                "  {:>2}. {}  [id {}] sense {}\n",
                i + 1,
                r.entry.heading(),
                r.entry.id,
                senses.join(", ")
            ));
        }
    }
}

fn write_hit(out: &mut String, n: usize, h: &Hit) {
    out.push_str(&format!(
        "  {n:>2}. [{:<8}] {}  [id {}]",
        h.tier.as_str(),
        h.entry.heading(),
        h.entry.id
    ));
    if h.tier == Tier::Form {
        out.push_str(&format!("  {}", form_label(h)));
    }
    if let Some(s) = &h.snippet {
        out.push_str(&format!("  “{s}”"));
    }
    out.push('\n');
}

/// `fui: 1st pers. sing. preterite indicative of ir`, one per form, joined with `"; "` (the
/// app's results list uses the same text). A form without tags gives `form of`.
fn form_label(h: &Hit) -> String {
    h.forms
        .iter()
        .map(|f| format!("{}: {} {}", f.form, f.label(), h.entry.word))
        .collect::<Vec<_>>()
        .join("; ")
}

fn summary_json(s: &EntrySummary) -> Value {
    json!({
        "id": s.id.0, "lang": s.lang.as_str(), "word": s.word, "pos": s.pos,
        "etym_no": s.etym_no, "n_senses": s.n_senses,
    })
}

fn hit_json(h: &Hit) -> Value {
    json!({
        "tier": h.tier.as_str(),
        "entry": summary_json(&h.entry),
        "forms": h.forms.iter().map(|f| json!({
            "form": f.form, "tag_sets": f.tag_sets, "label": f.label(),
        })).collect::<Vec<_>>(),
        "snippet": h.snippet,
    })
}

fn reverse_json(r: &ReverseHit) -> Value {
    json!({ "entry": summary_json(&r.entry), "senses": r.senses })
}

fn completion_json(c: &Completion) -> Value {
    json!({ "word": c.word, "form": c.form })
}

fn entry_json(e: &Entry) -> Value {
    let tr = |t: &dict_core::Translation| json!({"term": t.term, "lang": t.lang.as_str(), "tags": t.tags, "label": t.label});
    json!({
        "entry": summary_json(&e.summary),
        "ipa": e.ipa,
        "senses": e.senses.iter().map(|s| json!({
            "number": s.number,
            "gloss": s.gloss,
            "tags": s.tags,
            "examples": s.examples.iter().map(|x| json!({"text": x.text, "translation": x.translation})).collect::<Vec<_>>(),
            "translations": s.translations.iter().map(tr).collect::<Vec<_>>(),
            "gloss_terms": s.gloss_terms,
        })).collect::<Vec<_>>(),
        "unmatched_translations": e.unmatched_translations.iter().map(|g| json!({
            "label": g.label, "translations": g.translations.iter().map(tr).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "relation_groups": e.relation_groups.iter().map(relation_group_json).collect::<Vec<_>>(),
        "inflections": e.inflections.iter().map(|i| json!({
            "tags": i.tags, "label": i.label, "forms": i.forms,
        })).collect::<Vec<_>>(),
    })
}

/// A meaning group, every tier: `{"anchor": "sense" | "wikt" | "wordnet" | "moby",
/// "sense": n (sense groups), "title", "label", "tiers": [{"tier": kind, "heading", "terms":
/// [{"term", "kind", "source", "offensive"?}]}]}`. The heading is "Close in meaning" for a
/// Synonyms tier of only attached Moby terms.
fn relation_group_json(g: &RelationGroup) -> Value {
    let (anchor, sense) = match g.anchor {
        GroupAnchor::Sense(n) => ("sense", Some(n)),
        GroupAnchor::Wiktionary => ("wikt", None),
        GroupAnchor::WordNet => ("wordnet", None),
        GroupAnchor::MobyUnattached => ("moby", None),
    };
    json!({
        "anchor": anchor,
        "sense": sense,
        "title": g.title(),
        "label": g.label,
        "tiers": g.tiers.iter().map(|t| json!({
            "tier": t.kind.as_str(),
            "heading": g.tier_heading(t),
            "terms": t.terms.iter().map(relation_term_json).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// `{"term", "kind", "source"}`, plus `"offensive": true` for an offensive term.
fn relation_term_json(r: &dict_core::RelatedTerm) -> Value {
    let mut v = json!({"term": r.term, "kind": r.kind.as_str(), "source": r.source.as_str()});
    if r.offensive {
        v["offensive"] = Value::Bool(true);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict_core::{FormMatch, Lang};

    /// A writer whose reader has gone away.
    struct ClosedPipe;

    impl Write for ClosedPipe {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    /// A writer that fails for another reason.
    struct Full;

    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_is_success_other_errors_are_not() {
        assert!(write_out(&mut ClosedPipe, b"hello\n").is_ok());
        assert!(write_out(&mut Full, b"hello\n").is_err());
        let mut buf = Vec::new();
        write_out(&mut buf, b"hello\n").unwrap();
        assert_eq!(buf, b"hello\n");
    }

    #[test]
    fn form_label_matches_the_app() {
        let tags = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let h = Hit {
            entry: EntrySummary {
                id: EntryId(1),
                lang: Lang::Es,
                word: "ir".into(),
                pos: "verb".into(),
                etym_no: 0,
                n_senses: 3,
            },
            tier: Tier::Form,
            forms: vec![
                FormMatch {
                    form: "fui".into(),
                    tag_sets: vec![tags("first-person indicative preterite singular")],
                },
                FormMatch {
                    form: "fuí".into(),
                    tag_sets: vec![],
                },
            ],
            snippet: None,
        };
        assert_eq!(
            form_label(&h),
            "fui: 1st pers. sing. preterite indicative of ir; fuí: form of ir"
        );
    }
}
