//! Matching Wiktionary translation-table labels (and `sense` labels of entry-level synonyms)
//! to the senses of an English entry.
//!
//! A label is a short paraphrase of a sense ("animal", "male canine", "contented, joyous",
//! "pursue with the intent to catch"), almost never the gloss itself. Translation tables follow
//! sense order, so the labels of one entry are matched together:
//!
//! 1. **Score** every (label, sense) pair, see [`score`]:
//!    - *exact*: the label's words equal the gloss's words (after dropping a leading `to`/article
//!      and punctuation), compared with the child gloss and with the full parent + child text;
//!    - *containment*: the label's word sequence (≥ 2 content words) occurs in the gloss;
//!    - *overlap*: the share of the label's content words (folded, stopwords removed, lightly
//!      stemmed) found in the gloss. A gloss word right after `this`/`such`/`its`/... ("the meat
//!      of *this animal*") only refers back to another sense, so it counts a quarter. (`that`
//!      and `those` are left out: they mostly open a relative clause, "a tool that *cuts*".)
//!
//!    Scores under [`MIN_SCORE`] count as 0.
//! 2. **Align** monotonically: a DP picks, for the labels in order, senses that never go
//!    backwards, maximizing the total score. Ties prefer earlier senses.
//! 3. **Fill**: a label with no positive score for any sense takes the earliest sense the order
//!    allows (one after its previous matched neighbour, capped at the next one) if it lies
//!    before the first matched label or between two matched labels. After the last matched
//!    label it stays unmatched, as does a label that scored somewhere but lost to the order.
//!    In an entry with a single sense every label takes that sense.
//!
//! The label text has its "— see also …" tail and a leading "synonym(s)/antonym(s) of" removed
//! before scoring; the stored label is the original.

use dict_core::fold;

/// Scores are fixed-point (×1000) so the DP and its tie-breaks are exact and deterministic.
type Score = i64;

const SCALE: Score = 1000;
/// Minimum score for a pair to count as a match (half the label's content words).
pub(crate) const MIN_SCORE: Score = SCALE / 2;
const CONTAINMENT: Score = SCALE * 3 / 2;
const EXACT: Score = SCALE * 2;
/// Weight of a gloss word that only refers back to another sense ("of this animal").
const ANAPHOR_WEIGHT: Score = SCALE / 4;

/// How a label got its sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MatchKind {
    /// The label equals the gloss.
    Exact,
    /// Matched by containment or word overlap.
    Confident,
    /// No match of its own; placed by the order of its matched neighbours.
    OrderFilled,
    /// The entry has one sense.
    SingleSense,
    /// No sense (`sense_id NULL`).
    Unmatched,
}

impl MatchKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Confident => "confident",
            Self::OrderFilled => "order_filled",
            Self::SingleSense => "single_sense",
            Self::Unmatched => "unmatched",
        }
    }
}

const STOPWORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "to",
    "of",
    "or",
    "and",
    "in",
    "on",
    "at",
    "by",
    "for",
    "with",
    "from",
    "as",
    "into",
    "onto",
    "be",
    "is",
    "are",
    "was",
    "being",
    "been",
    "it",
    "its",
    "this",
    "that",
    "these",
    "those",
    "such",
    "which",
    "who",
    "whom",
    "whose",
    "what",
    "one",
    "ones",
    "someone",
    "something",
    "somebody",
    "any",
    "some",
    "used",
    "etc",
    "eg",
    "ie",
    "not",
    "no",
    "very",
    "other",
    "another",
    "especially",
    "usually",
    "often",
    "also",
    "see",
    "e",
    "g",
    "s",
    "sb",
    "sth",
];

/// Words after which a gloss word only refers back to another sense. Not `that`/`those`:
/// they mostly open a relative clause ("a tool that cuts wood"), where the next word is the
/// sense's own verb.
const ANAPHORS: &[&str] = &["this", "these", "such", "its", "their", "said"];

fn is_stopword(w: &str) -> bool {
    STOPWORDS.contains(&w)
}

/// Folded words: split on anything that is not alphanumeric.
fn words(text: &str) -> Vec<String> {
    fold(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A light stemmer: plural and common verb/noun suffixes, keeping at least 4 characters.
///
/// A final silent `e` is dropped from the result too, so the base form meets its inflections,
/// whose suffix already ate the `e`: `place`/`places`, `create`/`created`/`creating`,
/// `pursue`/`pursuing` all give one stem. It is dropped only when 4 characters remain, which
/// keeps short words apart (`hate`/`hat`, `care`/`car`, `rate`/`rat`, `tone`/`ton`). The cost
/// is a few merges of longer pairs (`plane`/`plan`), which the suffix rules already make for
/// their inflections (`planed`, `planning`); a label scores against one entry's few senses,
/// so a stray shared stem there is rare and at worst adds overlap to one more sense.
fn stem(w: &str) -> String {
    const SUFFIXES: &[(&str, &str)] = &[
        ("ments", ""),
        ("ment", ""),
        ("ings", ""),
        ("ing", ""),
        ("ies", "y"),
        ("ied", "y"),
        ("ed", ""),
        ("es", ""),
        ("s", ""),
    ];
    if w.ends_with("ss") {
        return w.to_owned();
    }
    let mut out = w.to_owned();
    for (suf, rep) in SUFFIXES {
        // A plain plural `s` may leave 3 characters (`dogs`); the rest must leave 4.
        let min = if *suf == "s" { 3 } else { 4 };
        if let Some(base) = w.strip_suffix(suf)
            && base.chars().count() + rep.len() >= min
        {
            out = format!("{base}{rep}");
            break;
        }
    }
    if out.ends_with('e') && out.chars().count() > 4 {
        out.pop();
    }
    out
}

/// Drops a leading `to` (verbs) and one article, as in "to pursue" / "a dog".
fn strip_lead(mut w: &[String]) -> &[String] {
    if w.first().is_some_and(|x| x == "to") {
        w = &w[1..];
    }
    if w.first()
        .is_some_and(|x| x == "a" || x == "an" || x == "the")
    {
        w = &w[1..];
    }
    w
}

/// The label text that is scored: no "see also" tail, no "synonym(s) of" prefix.
fn clean_label(label: &str) -> &str {
    // ASCII-only lowercasing keeps byte offsets equal to the original's (full lowercasing
    // changes the length of `İ`, `K`, ...), so the index is valid in `label`.
    let lower = label.to_ascii_lowercase();
    let end = lower.find("see also").unwrap_or(label.len());
    let mut s = label[..end].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, '—' | '–' | '-' | ';' | ',' | ':' | '(')
    });
    for prefix in [
        "synonym(s) of",
        "antonym(s) of",
        "synonyms of",
        "antonyms of",
    ] {
        if s.len() >= prefix.len()
            && s.is_char_boundary(prefix.len())
            && s[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            s = &s[prefix.len()..];
            break;
        }
    }
    s.trim()
}

/// A label prepared for scoring.
#[derive(Debug)]
pub(crate) struct Label {
    words: Vec<String>,
    content: Vec<String>,
}

impl Label {
    pub fn new(label: &str) -> Self {
        let words = words(clean_label(label));
        let mut content: Vec<String> = words
            .iter()
            .filter(|w| !is_stopword(w))
            .map(|w| stem(w))
            .collect();
        content.sort_unstable();
        content.dedup();
        Self {
            words: strip_lead(&words).to_vec(),
            content,
        }
    }
}

/// A sense prepared for scoring.
#[derive(Debug)]
pub(crate) struct SenseText {
    /// Words of the stored gloss and of the full text (parent + child), without lead.
    gloss_words: Vec<String>,
    full_words: Vec<String>,
    /// Stemmed content word -> weight (max over occurrences).
    weights: Vec<(String, Score)>,
}

impl SenseText {
    /// `gloss` is the stored gloss (the child); `full` the parent and child glosses joined.
    pub fn new(gloss: &str, full: &str) -> Self {
        let full_words = words(full);
        let mut weights: Vec<(String, Score)> = Vec::new();
        for (i, w) in full_words.iter().enumerate() {
            if is_stopword(w) {
                continue;
            }
            let weight = if i > 0 && ANAPHORS.contains(&full_words[i - 1].as_str()) {
                ANAPHOR_WEIGHT
            } else {
                SCALE
            };
            let s = stem(w);
            match weights.iter_mut().find(|(t, _)| *t == s) {
                Some((_, x)) => *x = (*x).max(weight),
                None => weights.push((s, weight)),
            }
        }
        Self {
            gloss_words: strip_lead(&words(gloss)).to_vec(),
            full_words: strip_lead(&full_words).to_vec(),
            weights,
        }
    }

    fn weight(&self, token: &str) -> Score {
        self.weights
            .iter()
            .find(|(t, _)| t == token)
            .map_or(0, |(_, w)| *w)
    }
}

fn contains_seq(hay: &[String], needle: &[String]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// The score of a label for a sense, and whether it is an exact match.
pub(crate) fn score(label: &Label, sense: &SenseText) -> (Score, bool) {
    if label.words.is_empty() {
        return (0, false);
    }
    if label.words == sense.gloss_words || label.words == sense.full_words {
        return (EXACT, true);
    }
    if label.content.len() >= 2 && contains_seq(&sense.full_words, &label.words) {
        return (CONTAINMENT, false);
    }
    if label.content.is_empty() {
        return (0, false);
    }
    let total: Score = label.content.iter().map(|t| sense.weight(t)).sum();
    let s = total / label.content.len() as Score;
    (if s >= MIN_SCORE { s } else { 0 }, false)
}

/// Aligns `labels` (in table order) to `senses` (in entry order). Returns one
/// `(sense index, kind)` per label.
pub(crate) fn align(labels: &[Label], senses: &[SenseText]) -> Vec<(Option<usize>, MatchKind)> {
    let (m, n) = (labels.len(), senses.len());
    if n == 0 {
        return vec![(None, MatchKind::Unmatched); m];
    }
    let scores: Vec<Vec<(Score, bool)>> = labels
        .iter()
        .map(|l| senses.iter().map(|s| score(l, s)).collect())
        .collect();

    // f[i][j]: best total for labels[..i] with every assigned sense < j.
    let mut f = vec![vec![0 as Score; n + 1]; m + 1];
    for i in 1..=m {
        for j in 0..=n {
            let mut best = f[i - 1][j];
            if j > 0 {
                best = best.max(f[i][j - 1]);
                let s = scores[i - 1][j - 1].0;
                if s > 0 {
                    best = best.max(f[i - 1][j] + s);
                }
            }
            f[i][j] = best;
        }
    }
    let mut assigned: Vec<Option<usize>> = vec![None; m];
    let (mut i, mut j) = (m, n);
    while i > 0 {
        if j > 0 && f[i][j] == f[i][j - 1] {
            j -= 1;
        } else if j > 0
            && scores[i - 1][j - 1].0 > 0
            && f[i][j] == f[i - 1][j] + scores[i - 1][j - 1].0
        {
            assigned[i - 1] = Some(j - 1);
            i -= 1;
        } else {
            i -= 1;
        }
    }

    let mut out: Vec<(Option<usize>, MatchKind)> = assigned
        .iter()
        .enumerate()
        .map(|(i, a)| match a {
            Some(j) if scores[i][*j].1 => (Some(*j), MatchKind::Exact),
            Some(j) => (Some(*j), MatchKind::Confident),
            None => (None, MatchKind::Unmatched),
        })
        .collect();

    if n == 1 {
        for o in &mut out {
            if o.0.is_none() {
                *o = (Some(0), MatchKind::SingleSense);
            }
        }
        return out;
    }
    // Fill runs of labels with no positive score anywhere that have a matched label after
    // them. A label that scored somewhere but lost to the order stays unmatched.
    let scoreless: Vec<bool> = scores
        .iter()
        .map(|row| row.iter().all(|s| s.0 == 0))
        .collect();
    let mut prev: Option<usize> = None;
    let mut run: Vec<usize> = Vec::new();
    for i in 0..m {
        match assigned[i] {
            Some(q) => {
                let mut next = prev.map_or(0, |p| p + 1);
                for &k in &run {
                    let s = next.min(q);
                    out[k] = (Some(s), MatchKind::OrderFilled);
                    next = s + 1;
                }
                run.clear();
                prev = Some(q);
            }
            None if scoreless[i] => run.push(i),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sense(glosses: &[&str]) -> SenseText {
        SenseText::new(glosses.last().unwrap(), &glosses.join(" "))
    }

    fn run(labels: &[&str], senses: &[SenseText]) -> Vec<(Option<usize>, MatchKind)> {
        let labels: Vec<Label> = labels.iter().map(|l| Label::new(l)).collect();
        align(&labels, senses)
    }

    /// The fixture's `dog` noun.
    fn dog_fixture() -> Vec<SenseText> {
        vec![
            sense(&[
                "A furry mammal of the family Canidae:",
                "The tame kind that people keep as companions or for work.",
            ]),
            sense(&[
                "A furry mammal of the family Canidae:",
                "A male of this kind, or of a wild relative such as a wolf.",
            ]),
            sense(&["The flesh of this animal, prepared as food."]),
            sense(&["A person:", "A dreary, unattractive young woman."]),
            sense(&[
                "A person:",
                "A contemptible or morally reprehensible individual.",
            ]),
            sense(&["A hinged catch that grips a heavy object."]),
        ]
    }

    #[test]
    fn dog_fixture_labels() {
        use MatchKind::*;
        let r = run(
            &[
                "animal",
                "male canine",
                "dreary, unattractive young woman",
                "morally reprehensible person — see also scoundrel",
            ],
            &dog_fixture(),
        );
        assert_eq!(
            r,
            [
                (Some(0), OrderFilled),
                (Some(1), Confident),
                (Some(3), Exact),
                (Some(4), Confident),
            ]
        );
    }

    #[test]
    fn dog_real_labels() {
        // The 2026-10-30 dump's `dog` noun (first 9 senses) and its labels.
        let senses = vec![
            sense(&[
                "A mammal of the family Canidae:",
                "The species Canis familiaris (sometimes designated Canis lupus familiaris), domesticated for thousands of years and of highly variable appearance because of human breeding.",
            ]),
            sense(&[
                "A mammal of the family Canidae:",
                "Any member of the family Canidae, including domestic dogs, wolves, coyotes, jackals, and their relatives (extant and extinct).",
            ]),
            sense(&[
                "A mammal of the family Canidae:",
                "A male dog, wolf, or fox, as opposed to a bitch or vixen.",
            ]),
            sense(&["The meat of this animal, eaten as food."]),
            sense(&["A person:", "A dull, unattractive girl or woman."]),
            sense(&["A person:", "A man, guy, chap."]),
            sense(&[
                "A person:",
                "Someone who overeats or eats rapidly and noisily.",
            ]),
            sense(&[
                "A person:",
                "Someone who is cowardly, worthless, or morally reprehensible.",
            ]),
            sense(&["A person:", "A sexually aggressive man."]),
        ];
        let r = run(
            &[
                "animal",
                "male canine",
                "dull, unattractive girl or woman",
                "morally reprehensible person — see also scoundrel",
            ],
            &senses,
        );
        let got: Vec<Option<usize>> = r.iter().map(|x| x.0).collect();
        assert_eq!(got, [Some(0), Some(2), Some(4), Some(7)]);
        assert_eq!(r[0].1, MatchKind::OrderFilled);
    }

    #[test]
    fn exact_and_containment() {
        let senses = vec![
            sense(&["To pursue with the intent to catch."]),
            sense(&["To follow in an annoying or harassing way."]),
        ];
        let r = run(&["pursue with the intent to catch"], &senses);
        assert_eq!(r, [(Some(0), MatchKind::Exact)]);
        let happy = vec![
            sense(&["Feeling or showing pleasure and contentment."]),
            sense(&["Having good fortune; lucky or favoured by chance."]),
            sense(&["Pleased and willing to help or to agree."]),
            sense(&["Well chosen and fitting."]),
        ];
        let r = run(
            &[
                "pleasure and contentment",
                "good fortune",
                "willing to help",
            ],
            &happy,
        );
        let got: Vec<Option<usize>> = r.iter().map(|x| x.0).collect();
        assert_eq!(got, [Some(0), Some(1), Some(2)]);
        assert!(r.iter().all(|x| x.1 == MatchKind::Confident));
    }

    #[test]
    fn order_constraint_and_trailing_unmatched() {
        let senses = vec![
            sense(&["The colour of blood."]),
            sense(&["A person with left-wing politics."]),
            sense(&["A red wine."]),
        ];
        // "socialist or communist" matches nothing and comes after the last match: NULL.
        let r = run(&["colour", "socialist or communist"], &senses);
        assert_eq!(
            r,
            [
                (Some(0), MatchKind::Confident),
                (None, MatchKind::Unmatched)
            ]
        );
        // Between two matches it takes the next sense after the previous match.
        let r = run(&["colour", "socialist or communist", "wine"], &senses);
        assert_eq!(
            r,
            [
                (Some(0), MatchKind::Confident),
                (Some(1), MatchKind::OrderFilled),
                (Some(2), MatchKind::Confident)
            ]
        );
        // The order never goes backwards: "wine" before "colour of blood" can't take sense 2,
        // and since it scored somewhere it is not order-filled either.
        let r = run(&["wine", "colour of blood"], &senses);
        assert_eq!(
            r,
            [(None, MatchKind::Unmatched), (Some(0), MatchKind::Exact)]
        );
    }

    #[test]
    fn no_match_at_all_and_single_sense() {
        let two = vec![sense(&["One."]), sense(&["Two."])];
        assert_eq!(run(&["zebra"], &two), [(None, MatchKind::Unmatched)]);
        let one = vec![sense(&["A building where people live."])];
        assert_eq!(run(&["zebra"], &one), [(Some(0), MatchKind::SingleSense)]);
        assert_eq!(run(&["zebra"], &[]), [(None, MatchKind::Unmatched)]);
    }

    #[test]
    fn helpers() {
        assert_eq!(
            clean_label("morally reprehensible person — see also scoundrel"),
            "morally reprehensible person"
        );
        assert_eq!(
            clean_label("antonym(s) of “having the colour of blood”"),
            "“having the colour of blood”"
        );
        assert_eq!(stem("embarrassed"), stem("embarrassment"));
        assert_eq!(stem("dogs"), "dog");
        assert_eq!(stem("glass"), "glass");
        assert_eq!(stem("red"), "red");
        assert_eq!(stem("berries"), "berry");
        // A label written with "see also" in non-ASCII case-changing text does not panic, and
        // the tail is still cut (`İ` lowercases to 3 bytes, `K` (Kelvin) to 1).
        assert_eq!(clean_label("İİİ — see also x"), "İİİ");
        assert_eq!(
            clean_label("\u{212A}\u{212A}; See also x"),
            "\u{212A}\u{212A}"
        );
        // Anaphoric words count a quarter.
        let s = sense(&["The meat of this animal."]);
        assert_eq!(s.weight("animal"), ANAPHOR_WEIGHT);
        assert_eq!(s.weight("meat"), SCALE);
    }

    #[test]
    fn stems_of_words_ending_in_e() {
        for group in [
            &["place", "places", "placed", "placing"][..],
            &["table", "tables"],
            &["create", "created", "creates", "creating"],
            &["pursue", "pursued", "pursues", "pursuing"],
            &["horse", "horses"],
            &["manage", "managed", "managing", "management"],
        ] {
            let stems: Vec<String> = group.iter().map(|w| stem(w)).collect();
            assert!(stems.iter().all(|s| *s == stems[0]), "{group:?}: {stems:?}");
        }
        // Short words keep their `e`, so they stay apart from their e-less neighbours.
        for (a, b) in [
            ("hate", "hat"),
            ("care", "car"),
            ("rate", "rat"),
            ("tone", "ton"),
        ] {
            assert_ne!(stem(a), stem(b));
        }
        assert_eq!(stem("tree"), stem("trees"));
        assert_eq!(stem("line"), stem("lines"));
    }

    #[test]
    fn label_matches_inflected_gloss_word() {
        let senses = vec![
            sense(&["Any of several places where people gather."]),
            sense(&["A unit of length."]),
        ];
        assert_eq!(run(&["place"], &senses), [(Some(0), MatchKind::Confident)]);
        let senses = vec![
            sense(&["A piece of furniture."]),
            sense(&["Something created by hand."]),
        ];
        assert_eq!(run(&["create"], &senses), [(Some(1), MatchKind::Confident)]);
    }

    #[test]
    fn relative_clause_verb_counts_fully() {
        // "that" opens a relative clause here: "cuts" is the sense's own word, not an anaphor.
        let s = sense(&["A tool that cuts wood."]);
        assert_eq!(s.weight("cut"), SCALE);
        let senses = vec![
            sense(&["A tool that cuts wood."]),
            sense(&["A unit of length."]),
        ];
        assert_eq!(run(&["cut"], &senses), [(Some(0), MatchKind::Confident)]);
    }
}
