//! Grammatical tags (kaikki's normalized tags): short English labels, merging of near-duplicate
//! tag sets, and a natural ordering for inflection tables.
//!
//! Tags are grouped into *dimensions* (person, gender, number, tense, mood, voice, non-finite
//! form, degree). Tags outside every dimension (`misspelling`, `obsolete`, `diminutive`, ...)
//! are *flags*.

use std::cmp::Ordering;

/// A tag's dimension. The declaration order is the order [`describe_tags`] renders them in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Dim {
    Person,
    Gender,
    Number,
    Tense,
    Aspect,
    Mood,
    Voice,
    NonFinite,
    Degree,
}

/// `(tag, dimension, rank within the dimension, label)`. The rank orders inflection-table rows
/// (present before preterite, singular before plural, ...).
const KNOWN: &[(&str, Dim, u8, &str)] = &[
    ("first-person", Dim::Person, 1, "1st pers."),
    ("second-person", Dim::Person, 2, "2nd pers."),
    ("third-person", Dim::Person, 3, "3rd pers."),
    ("masculine", Dim::Gender, 1, "masc."),
    ("feminine", Dim::Gender, 2, "fem."),
    ("neuter", Dim::Gender, 3, "neut."),
    ("singular", Dim::Number, 1, "sing."),
    ("plural", Dim::Number, 2, "pl."),
    ("present", Dim::Tense, 1, "present"),
    ("preterite", Dim::Tense, 2, "preterite"),
    ("past", Dim::Tense, 3, "past"),
    ("imperfect", Dim::Tense, 4, "imperfect"),
    ("perfect", Dim::Tense, 5, "perfect"),
    ("pluperfect", Dim::Tense, 6, "pluperfect"),
    ("future", Dim::Tense, 7, "future"),
    ("conditional", Dim::Tense, 8, "conditional"),
    ("progressive", Dim::Aspect, 1, "progressive"),
    ("indicative", Dim::Mood, 1, "indicative"),
    ("subjunctive", Dim::Mood, 2, "subjunctive"),
    ("imperative", Dim::Mood, 3, "imperative"),
    ("active", Dim::Voice, 1, "active"),
    ("passive", Dim::Voice, 2, "passive"),
    ("infinitive", Dim::NonFinite, 1, "infinitive"),
    ("gerund", Dim::NonFinite, 2, "gerund"),
    ("participle", Dim::NonFinite, 3, "participle"),
    ("comparative", Dim::Degree, 1, "comparative"),
    ("superlative", Dim::Degree, 2, "superlative"),
];

fn known(tag: &str) -> Option<(Dim, u8, &'static str)> {
    KNOWN
        .iter()
        .find(|k| k.0 == tag)
        .map(|&(_, d, r, l)| (d, r, l))
}

/// A tag being rendered: its `(dimension, rank)` if known, input index, label.
type Part = (Option<(Dim, u8)>, usize, String);

/// Renders a tag set as a short English label in a natural order: person, gender, number,
/// tense, aspect, mood, voice, non-finite form, degree, then any other tags (hyphens become
/// spaces) in their given order.
///
/// `["first-person", "indicative", "preterite", "singular"]` → `"1st pers. sing. preterite
/// indicative"`; `["participle", "past"]` → `"past participle"`. An empty set gives `""`.
/// For a form→lemma label, append `" of"` (see [`describe_form_of`]).
pub fn describe_tags<S: AsRef<str>>(tags: &[S]) -> String {
    let mut parts: Vec<Part> = tags
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let t = t.as_ref();
            match known(t) {
                Some((d, r, l)) => (Some((d, r)), i, l.to_owned()),
                None => (None, i, t.replace('-', " ")),
            }
        })
        .collect();
    // Known tags first, by dimension; unknown ones after, in input order.
    parts.sort_by(|a, b| match (a.0, b.0) {
        (Some(x), Some(y)) => x.cmp(&y).then(a.1.cmp(&b.1)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.1.cmp(&b.1),
    });
    parts.dedup_by(|a, b| a.2 == b.2);
    let mut out = String::new();
    for (_, _, label) in parts {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&label);
    }
    out
}

/// The label of an inflected form pointing at its lemma: `describe_tags(tags) + " of"`,
/// e.g. `"1st pers. sing. preterite indicative of"`. An empty set gives `"form of"`.
pub fn describe_form_of<S: AsRef<str>>(tags: &[S]) -> String {
    let d = describe_tags(tags);
    if d.is_empty() {
        "form of".to_owned()
    } else {
        format!("{d} of")
    }
}

/// True if `a` and `b` can describe the same form: no dimension has two different values,
/// and both have exactly the same flags (non-dimension tags such as `misspelling`).
fn compatible(a: &[String], b: &[String]) -> bool {
    fn flags(s: &[String]) -> impl Iterator<Item = &String> {
        s.iter().filter(|t| known(t).is_none())
    }
    if !flags(a).eq(flags(b)) {
        return false;
    }
    for x in a {
        let Some((dx, _, _)) = known(x) else { continue };
        for y in b {
            if let Some((dy, _, _)) = known(y)
                && dx == dy
                && x != y
                && !a.contains(y)
                && !b.contains(x)
            {
                return false;
            }
        }
    }
    true
}

fn is_subset(small: &[String], big: &[String]) -> bool {
    small.iter().all(|t| big.contains(t))
}

/// Merges near-duplicate tag sets that describe one (form, lemma) pair.
///
/// 1. A set that is a subset of another is dropped: `{plural}` vs `{feminine, plural}`.
/// 2. Two sets that are *compatible* are replaced by their union: no dimension (person,
///    number, tense, mood, ...) has two different values and the other tags (`misspelling`,
///    `obsolete`, `gerund` is a dimension value, ...) are identical. So
///    `{first-person, indicative, preterite}` and `{first-person, preterite, singular}` become
///    `{first-person, indicative, preterite, singular}`, while `cantamos`' present and
///    preterite readings stay apart.
///
/// Repeats until nothing changes. Each output set is sorted and deduplicated; the sets keep
/// the order in which they first appeared.
pub fn merge_tag_sets(sets: Vec<Vec<String>>) -> Vec<Vec<String>> {
    let mut sets: Vec<Vec<String>> = sets
        .into_iter()
        .map(|mut s| {
            s.sort();
            s.dedup();
            s
        })
        .collect();
    // Exact duplicates.
    let mut i = 0;
    while i < sets.len() {
        if sets[..i].contains(&sets[i]) {
            sets.remove(i);
        } else {
            i += 1;
        }
    }
    'outer: loop {
        for i in 0..sets.len() {
            for j in 0..sets.len() {
                if i == j {
                    continue;
                }
                if is_subset(&sets[j], &sets[i]) {
                    sets.remove(j);
                    continue 'outer;
                }
                if compatible(&sets[i], &sets[j]) {
                    let other = sets.remove(j);
                    let keep = if j < i { i - 1 } else { i };
                    let merged = &mut sets[keep];
                    merged.extend(other);
                    merged.sort();
                    merged.dedup();
                    continue 'outer;
                }
            }
        }
        break;
    }
    sets
}

/// Sort key for inflection-table rows: non-finite forms first, then by mood, tense, number,
/// person, gender, degree; sets with unknown tags after those, the empty set last.
pub(crate) fn table_order(tags: &[String]) -> impl Ord + use<> {
    let mut rank = [0u8; 9];
    let mut flags: Vec<String> = Vec::new();
    for t in tags {
        match known(t) {
            Some((d, r, _)) => {
                let slot = &mut rank[d as usize];
                if *slot == 0 || r < *slot {
                    *slot = r;
                }
            }
            None => flags.push(t.clone()),
        }
    }
    // Non-finite forms (participles, gerund, infinitive) lead the table.
    let nonfinite = match rank[Dim::NonFinite as usize] {
        0 => u8::MAX,
        r => r,
    };
    // A finite form with no mood tag sorts with the indicative.
    let mood = rank[Dim::Mood as usize].max(1);
    (
        tags.is_empty(),
        !flags.is_empty(),
        nonfinite,
        mood,
        rank[Dim::Tense as usize],
        rank[Dim::Aspect as usize],
        rank[Dim::Voice as usize],
        rank[Dim::Number as usize],
        rank[Dim::Person as usize],
        rank[Dim::Gender as usize],
        rank[Dim::Degree as usize],
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn describe_natural_order() {
        assert_eq!(
            describe_tags(&v("first-person indicative preterite singular")),
            "1st pers. sing. preterite indicative"
        );
        assert_eq!(describe_tags(&v("participle past")), "past participle");
        assert_eq!(
            describe_tags(&v("indicative present singular third-person")),
            "3rd pers. sing. present indicative"
        );
        assert_eq!(describe_tags(&v("feminine plural")), "fem. pl.");
        assert_eq!(describe_tags(&v("masculine plural")), "masc. pl.");
        assert_eq!(describe_tags(&v("comparative")), "comparative");
        assert_eq!(
            describe_tags(&v("imperative second-person singular")),
            "2nd pers. sing. imperative"
        );
    }

    #[test]
    fn describe_unknown_tags_and_empty() {
        assert_eq!(describe_tags::<&str>(&[]), "");
        assert_eq!(
            describe_tags(&v("alternative obsolete")),
            "alternative obsolete"
        );
        assert_eq!(
            describe_tags(&v("plural vos-form misspelling")),
            "pl. vos form misspelling"
        );
        assert_eq!(describe_tags(&v("plural plural")), "pl.");
    }

    #[test]
    fn describe_form_of_label() {
        assert_eq!(
            describe_form_of(&v("first-person indicative preterite singular")),
            "1st pers. sing. preterite indicative of"
        );
        assert_eq!(describe_form_of::<&str>(&[]), "form of");
    }

    #[test]
    fn merge_drops_subsets() {
        assert_eq!(
            merge_tag_sets(vec![v("feminine plural"), v("plural")]),
            vec![v("feminine plural")]
        );
        assert_eq!(
            merge_tag_sets(vec![
                v("first-person preterite singular"),
                v("first-person indicative preterite singular")
            ]),
            vec![v("first-person indicative preterite singular")]
        );
        assert_eq!(
            merge_tag_sets(vec![v("participle"), v("participle present")]),
            vec![v("participle present")]
        );
    }

    #[test]
    fn merge_unions_compatible_sets() {
        // The `fui` → `ir` case in the fixtures: form_of tags vs the lemma's table.
        assert_eq!(
            merge_tag_sets(vec![
                v("first-person indicative preterite"),
                v("first-person preterite singular")
            ]),
            vec![v("first-person indicative preterite singular")]
        );
    }

    #[test]
    fn merge_keeps_conflicting_sets() {
        let cantamos = vec![
            v("first-person indicative plural present"),
            v("first-person indicative plural preterite"),
        ];
        assert_eq!(merge_tag_sets(cantamos.clone()), cantamos);
        let casa = vec![
            v("imperative second-person singular"),
            v("indicative present singular"),
        ];
        assert_eq!(merge_tag_sets(casa.clone()), casa);
        // Different flags never merge.
        let flags = vec![v("plural"), v("misspelling")];
        assert_eq!(merge_tag_sets(flags.clone()), flags);
        let running = vec![v("gerund"), v("participle present")];
        assert_eq!(merge_tag_sets(running.clone()), running);
    }

    #[test]
    fn merge_dedups_and_sorts() {
        assert_eq!(
            merge_tag_sets(vec![v("singular plural"), v("plural singular")]),
            vec![v("plural singular")]
        );
        assert_eq!(merge_tag_sets(vec![]), Vec::<Vec<String>>::new());
        assert_eq!(merge_tag_sets(vec![vec![]]), vec![Vec::<String>::new()]);
    }

    #[test]
    fn table_order_puts_nonfinite_first_then_present() {
        let mut rows = [
            v("first-person indicative preterite singular"),
            v("first-person indicative present singular"),
            v("participle past"),
            v("indicative present singular third-person"),
            v("first-person indicative plural present"),
        ];
        rows.sort_by_key(|r| table_order(r));
        assert_eq!(
            rows,
            [
                v("participle past"),
                v("first-person indicative present singular"),
                v("indicative present singular third-person"),
                v("first-person indicative plural present"),
                v("first-person indicative preterite singular"),
            ]
        );
    }
}
