//! Grammatical tags (kaikki's normalized tags): short English labels, merging of near-duplicate
//! tag sets, and a natural ordering for inflection tables.
//!
//! Tags are grouped into *dimensions* (person, gender, number, tense, mood, voice, non-finite
//! form, degree). Tags outside every dimension (`misspelling`, `obsolete`, `diminutive`, ...)
//! are *flags*.

use std::cmp::Ordering;
use std::collections::HashSet;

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
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = String::new();
    for (_, _, label) in parts {
        if !seen.insert(label.clone()) {
            continue;
        }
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
/// 2. Sets that are *compatible* (no dimension, such as person, number, tense or mood, has
///    two different values, and the other tags such as `misspelling` or `obsolete` are
///    identical) are replaced by their union, but only when that is unambiguous: a group of
///    sets that are all compatible with each other and with no set outside the group. So
///    `{first-person, indicative, preterite}` and `{first-person, preterite, singular}` become
///    `{first-person, indicative, preterite, singular}`, while `cantamos`' present and
///    preterite readings stay apart. A set compatible with two readings that conflict
///    (`{plural}` next to `{first-person, present}` and `{third-person, preterite}`) could
///    belong to either, so all three are kept.
///
/// Repeats until nothing changes. The result does not depend on the input order, except for
/// the order of the output sets: each output set is sorted and deduplicated, and the sets keep
/// the order in which they (or the first of their merged parts) first appeared.
pub fn merge_tag_sets(input: Vec<Vec<String>>) -> Vec<Vec<String>> {
    // (first input position, sorted set)
    let mut sets: Vec<(usize, Vec<String>)> = Vec::with_capacity(input.len());
    for (i, mut s) in input.into_iter().enumerate() {
        s.sort();
        s.dedup();
        // Exact duplicates.
        if !sets.iter().any(|(_, t)| *t == s) {
            sets.push((i, s));
        }
    }
    loop {
        let n = sets.len();
        // 1. Drop strict subsets (exact duplicates are already gone).
        let subsets: Vec<bool> = (0..n)
            .map(|i| (0..n).any(|j| i != j && is_subset(&sets[i].1, &sets[j].1)))
            .collect();
        if subsets.iter().any(|&b| b) {
            let mut k = 0;
            sets.retain(|_| {
                k += 1;
                !subsets[k - 1]
            });
            continue;
        }
        // 2. Merge each connected group of the compatibility graph that is a clique.
        let edge = |i: usize, j: usize| compatible(&sets[i].1, &sets[j].1);
        let mut group: Vec<usize> = (0..n).collect();
        for i in 0..n {
            for j in i + 1..n {
                if edge(i, j) {
                    let (gi, gj) = (group[i], group[j]);
                    for g in group.iter_mut() {
                        if *g == gj {
                            *g = gi;
                        }
                    }
                }
            }
        }
        let mut merged = false;
        let mut out: Vec<(usize, Vec<String>)> = Vec::with_capacity(n);
        let mut done = vec![false; n];
        for i in 0..n {
            if done[i] {
                continue;
            }
            let members: Vec<usize> = (0..n).filter(|&j| group[j] == group[i]).collect();
            let clique = members
                .iter()
                .all(|&a| members.iter().all(|&b| a == b || edge(a, b)));
            if members.len() > 1 && clique {
                let mut u: Vec<String> = Vec::new();
                for &m in &members {
                    u.extend(sets[m].1.iter().cloned());
                    done[m] = true;
                }
                u.sort();
                u.dedup();
                let first = members.iter().map(|&m| sets[m].0).min().unwrap_or(i);
                out.push((first, u));
                merged = true;
            } else {
                out.push(sets[i].clone());
                done[i] = true;
            }
        }
        if !merged {
            break;
        }
        // A union can equal another set already present.
        out.sort_by_key(|(i, _)| *i);
        sets.clear();
        for (i, s) in out {
            if !sets.iter().any(|(_, t)| *t == s) {
                sets.push((i, s));
            }
        }
    }
    sets.sort_by_key(|(i, _)| *i);
    sets.into_iter().map(|(_, s)| s).collect()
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
        // Repeats that are not next to each other after sorting.
        assert_eq!(
            describe_tags(&v("obsolete alternative obsolete")),
            "obsolete alternative"
        );
        assert_eq!(
            describe_tags(&v("plural obsolete plural misspelling obsolete")),
            "pl. obsolete misspelling"
        );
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
    fn merge_leaves_ambiguous_sets_apart() {
        // `{plural}` fits both readings, which conflict: no union is made.
        let sets = vec![
            v("plural"),
            v("first-person present"),
            v("preterite third-person"),
        ];
        assert_eq!(merge_tag_sets(sets.clone()), sets);
        let rev: Vec<Vec<String>> = sets.iter().rev().cloned().collect();
        assert_eq!(merge_tag_sets(rev.clone()), rev);
        // A clique merges even when it is several sets.
        assert_eq!(
            merge_tag_sets(vec![
                v("first-person"),
                v("misspelling"),
                v("preterite"),
                v("indicative singular"),
            ]),
            vec![
                v("first-person indicative preterite singular"),
                v("misspelling")
            ]
        );
    }

    /// Calls `f` on every permutation of `items` (Heap's algorithm).
    fn permutations<T: Clone>(items: &mut [T], k: usize, f: &mut impl FnMut(&[T])) {
        if k <= 1 {
            f(items);
            return;
        }
        for i in 0..k - 1 {
            permutations(items, k - 1, f);
            if k.is_multiple_of(2) {
                items.swap(i, k - 1);
            } else {
                items.swap(0, k - 1);
            }
        }
        permutations(items, k - 1, f);
    }

    #[test]
    fn merge_is_order_independent() {
        let cases = [
            vec![
                v("plural"),
                v("first-person present"),
                v("preterite third-person"),
                v("first-person indicative present"),
                v("first-person preterite singular"),
                v("first-person indicative preterite"),
                v("misspelling singular"),
            ],
            vec![
                v("first-person indicative preterite"),
                v("first-person preterite singular"),
                v("first-person indicative plural present"),
                v("first-person indicative plural preterite"),
                v("feminine plural"),
                v("plural"),
                v("gerund"),
            ],
        ];
        for case in cases {
            let canon = |mut sets: Vec<Vec<String>>| {
                sets.sort();
                sets
            };
            let want = canon(merge_tag_sets(case.clone()));
            let mut items = case.clone();
            let n = items.len();
            let mut count = 0;
            permutations(&mut items, n, &mut |p| {
                count += 1;
                assert_eq!(canon(merge_tag_sets(p.to_vec())), want, "{p:?}");
            });
            assert_eq!(count, (1..=n).product::<usize>());
        }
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
