//! Generators for Moby Thesaurus II text, shaped like `moby-thesaurus.txt`: one line per
//! headword, `headword,term,term,...`, CRLF line ends, ASCII (except [`quality_moby`], which
//! has a few non-ASCII terms to test the not-a-term rules).
//!
//! - [`line`]: one CRLF line.
//! - [`moby_corpus`]: a curated thesaurus that goes with [`crate::wordnet::relations_lexicon`]
//!   and [`crate::kaikki::relations_corpus`], covering sense attachment (scores, ties, the
//!   threshold), unattached terms, a headword with no English entry, and the file quirks.
//! - [`quality_moby`]: a thesaurus for the quality rules (parts of speech, headword matching,
//!   not-a-term terms), with [`crate::wordnet::quality_lexicon`] and
//!   [`crate::kaikki::quality_corpus`].
//! - [`write_moby`]: writes the text as is.
//!
//! ```
//! let text = fixtures::moby::line("walk", &["stroll", "amble"]);
//! assert_eq!(text, "walk,stroll,amble\r\n");
//! ```

use std::io;
use std::path::Path;

/// One line: `headword,term,...` and CRLF.
pub fn line(headword: &str, terms: &[&str]) -> String {
    let mut s = headword.to_owned();
    for t in terms {
        s.push(',');
        s.push_str(t);
    }
    s.push_str("\r\n");
    s
}

/// A deterministic thesaurus. With [`crate::wordnet::relations_lexicon`] (where `walk`,
/// `sad` and friends are OEWN-only entries) the importer attaches:
///
/// - `walk`: candidates are verb sense 1 "use one's feet to advance" (N: travel, go, move,
///   locomote, stroll, saunter, amble, mosey, trudge, slog), verb sense 2 "accompany or
///   escort" (N: accompany, escort), noun sense 1 "the act of traveling by foot" (N: walking,
///   locomotion, travel, stroll, saunter, hike, hiking, tramp, run, running). Scores: `stroll`,
///   `saunter`, `amble` 5 / - / 4,4,2; `traipse` 4 / - / 2; `trudge` 3 / - / 1; `perambulate`
///   2 / - / 2 (a tie: verb sense 1, the first candidate); `escort` - / 3 / -; `hike` and
///   `tramp` 0-1 / - / 4; `march` - / - / 2; `ramble` 1 / - / 1 and `ambulate` 0 (both
///   unattached, on the verb, the `walk` entry with the most senses).
/// - `sad`: sense 1 "experiencing or showing sorrow" (N: sorrowful, doleful, melancholy,
///   melancholic) gets `melancholy`, `doleful`, `sorrowful` (4 each), `mournful` (3),
///   `unhappy` (2); sense 2 gets `deplorable` (3); `blue`, `lamentable` and `pathetic` score 1
///   and are unattached.
/// - `traipse`: a kaikki entry kept only because it is a Moby headword; no OEWN, so all its
///   terms are unattached.
/// - `zyzzyva`: no English entry at all, skipped.
///
/// Quirks: CRLF line ends, one LF line (`tramp`), trailing commas (`walk`, `sad`), an empty
/// term in the middle (`stroll`), the headword in its own list (`walk`) and a case variant of a
/// term (`Saunter` in `walk`).
pub fn moby_corpus() -> String {
    let mut s = String::new();
    s.push_str(
        "walk,stroll,saunter,amble,trudge,traipse,perambulate,escort,hike,tramp,march,ramble,\
         ambulate,walk,Saunter,\r\n",
    );
    s.push_str("stroll,walk,saunter,,amble,ramble,promenade,traipse,perambulate\r\n");
    s.push_str(&line("saunter", &["stroll", "amble", "traipse"]));
    s.push_str(&line(
        "amble",
        &["stroll", "saunter", "traipse", "mosey", "perambulate"],
    ));
    s.push_str(&line("trudge", &["slog", "plod", "tramp", "traipse"]));
    s.push_str(&line("hike", &["tramp", "trek", "march", "perambulate"]));
    s.push_str("tramp,hike,trudge,march\n");
    s.push_str(&line("traipse", &["trudge", "wander", "gad"]));
    s.push_str(
        "sad,melancholy,mournful,doleful,sorrowful,blue,unhappy,deplorable,lamentable,pathetic,\r\n",
    );
    s.push_str(&line(
        "sorrowful",
        &["sad", "mournful", "doleful", "unhappy"],
    ));
    s.push_str(&line("doleful", &["mournful", "sorrowful", "melancholy"]));
    s.push_str(&line(
        "deplorable",
        &["lamentable", "pathetic", "regrettable"],
    ));
    s.push_str(&line("melancholy", &["mournful", "blue", "unhappy"]));
    s.push_str(&line("zyzzyva", &["weevil", "beetle"]));
    s
}

/// A thesaurus for the quality rules, to import with [`crate::wordnet::quality_lexicon`] and
/// [`crate::kaikki::quality_corpus`]:
///
/// - `fast`: `quick` (in the adjective synset, score 4), `speedy` (listed by rapid, quick and
///   swift, 3) and `brisk` (listed by rapid and quick, 2) attach to the adjective; `speedy`
///   comes first, by its higher score, though `brisk` has the higher Moby overlap with `fast`
///   (`brisk` is a headword with no entry, skipped). `famine` scores 2 on the verb synset (listed by abstain and
///   starve) but is a known noun only, so it is unattached and goes to the `fast` noun entry.
///   `swiftly` (a known adverb; `fast` has no adverb entry) and `zoomy` (unknown) go to the
///   adjective, the entry with the most senses, where `swiftly` comes last (part-of-speech
///   mismatch).
/// - `Rose`: spelled exactly like the `Rose` name entry, not the `rose` noun with more senses.
/// - `senora`: no exact match; it folds like the `señora` entry.
/// - `AM` and `am`: fold alike; each goes to the entry spelled like it.
/// - `tide`: two noun entries with one sense; the terms go to etymology 1 (listed second).
/// - `hush`: `intj` and `phrase` entries (same rank, same etymology): the lowest entry id,
///   `intj`.
/// - `lamp`: `—` and `“light”` are not terms; `glim` is unattached.
pub fn quality_moby() -> String {
    [
        line(
            "fast",
            &["quick", "speedy", "famine", "swiftly", "zoomy", "brisk"],
        ),
        line("rapid", &["speedy", "quick", "brisk"]),
        line("quick", &["speedy", "rapid", "brisk"]),
        line("swift", &["speedy"]),
        line("brisk", &["quick", "zoomy", "swiftly"]),
        line("starve", &["famine"]),
        line("abstain", &["famine"]),
        line("Rose", &["Rosie", "Rosa"]),
        line("senora", &["lady", "madam"]),
        line("AM", &["radio", "morning"]),
        line("am", &["be", "exist"]),
        line("tide", &["current"]),
        line("hush", &["quiet"]),
        line("lamp", &["—", "lantern", "“light”", "beacon", "glim"]),
    ]
    .concat()
}

/// Write `text` to `path` byte for byte.
pub fn write_moby(text: &str, path: &Path) -> io::Result<()> {
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpus_shape() {
        let c = moby_corpus();
        assert!(c.ends_with("\r\n"));
        assert!(c.is_ascii());
        assert!(c.contains("ambulate,walk,Saunter,\r\n"));
        assert!(c.contains("\ntramp,hike,trudge,march\ntraipse,"));
        assert_eq!(c.lines().count(), 14);
        // Every line has a headword and at least one term.
        for l in c.lines() {
            let mut parts = l.trim_end_matches('\r').split(',');
            assert!(!parts.next().unwrap().is_empty());
            assert!(parts.any(|t| !t.is_empty()), "{l}");
        }
    }
}
