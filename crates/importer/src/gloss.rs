//! Sense gloss selection and the English-term extraction behind the EN→ES secondary source
//! (`translations` rows with `source='gloss'`).
//!
//! # Which gloss string a sense stores
//! kaikki gives subsenses as `glosses: [parent, child]` (rarely three levels). The child is the
//! actual meaning (`["medium (space ...)", "medium (substances ...)"]`, `["to be going to ...",
//! "used to express the near future"]`), so a sense stores the **last** element. When the
//! parent is only a heading that ends in `:` (`["Any plant of a number of species:", "Lemna
//! gibba"]`, `["places in Peru:", "a city, ..."]`) the child does not stand on its own, so the
//! stored gloss is `"<parent> <child>"`. Blank elements are ignored.
//!
//! # English terms from a gloss
//! Terms come from the last gloss element only (the specific meaning, not a heading):
//! 1. drop bracketed parts, `(...)` and `[...]`, nesting-aware (an unclosed bracket drops the
//!    rest);
//! 2. split on `;` and `,` (but not on a comma between two digits: `1,000`);
//! 3. trim; strip trailing `.`, `:`, `!`, `?`; collapse inner whitespace;
//! 4. strip a leading `to ` (verbs), then one leading article `a `/`an `/`the `, case
//!    ignored (`To work`, `The sun`). Steps 3–4 are [`dict_core::reverse_term`], which the
//!    query side also applies, so `to sing` finds the term `sing`;
//! 5. keep the term if it is non-empty, has at most 3 words, and has none of `: " “ ” = …`
//!    (those mark explanations or quoted material, not a translation);
//! 6. deduplicate within the sense by the key `reverse_key(chunk)` (= `fold(term)`), keeping
//!    the first spelling. The key is what `term_fold` stores.
//!
//! Skipped edge cases (accepted noise): descriptive glosses that happen to be ≤ 3 words
//! ("used in plural"), proper nouns pulled out of place glosses ("a city, ..., Peru" gives
//! `Peru`), "or" alternatives inside one chunk ("suit or match" stays one term), and
//! case: the term keeps its spelling (`May`), only `term_fold` is lowercased.

use dict_core::{fold, reverse_key, reverse_term};

/// The gloss string stored for a sense, or `None` if no element has text.
pub(crate) fn sense_gloss(glosses: &[String]) -> Option<String> {
    let parts: Vec<&str> = glosses
        .iter()
        .map(|g| g.trim())
        .filter(|g| !g.is_empty())
        .collect();
    let (&last, rest) = parts.split_last()?;
    match rest.last() {
        Some(parent) if parent.ends_with(':') => Some(format!("{parent} {last}")),
        _ => Some(last.to_owned()),
    }
}

/// The text the term heuristic runs on: the last non-blank gloss element.
pub(crate) fn term_source(glosses: &[String]) -> Option<&str> {
    glosses.iter().map(|g| g.trim()).rfind(|g| !g.is_empty())
}

/// Short English terms extracted from a gloss: `(term, reverse_key(term))`, deduplicated by
/// key.
pub(crate) fn gloss_terms(gloss: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for chunk in split_chunks(&strip_brackets(gloss)) {
        let Some(term) = clean_term(chunk) else {
            continue;
        };
        let f = reverse_key(chunk);
        debug_assert_eq!(f, fold(&term));
        if !out.iter().any(|(_, g)| *g == f) {
            out.push((term, f));
        }
    }
    out
}

/// Splits on `;` and on `,`, except a comma with an ASCII digit on both sides (`1,000`).
fn split_chunks(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let split = match c {
            ';' => true,
            ',' => {
                let next = it.peek().map(|&(_, n)| n);
                !(prev.is_some_and(|p| p.is_ascii_digit())
                    && next.is_some_and(|n| n.is_ascii_digit()))
            }
            _ => false,
        };
        if split {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
        }
        prev = Some(c);
    }
    out.push(&s[start..]);
    out
}

fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' if depth > 0 => depth -= 1,
            ')' | ']' => {}
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// The term of one chunk ([`reverse_term`]), if it passes the length and character filters.
fn clean_term(chunk: &str) -> Option<String> {
    let term = reverse_term(chunk);
    let n = term.split(' ').filter(|w| !w.is_empty()).count();
    if n == 0 || n > 3 {
        return None;
    }
    if term.contains([':', '"', '“', '”', '=', '…']) {
        return None;
    }
    Some(term)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(g: &str) -> Vec<String> {
        gloss_terms(g).into_iter().map(|(t, _)| t).collect()
    }

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn spec_examples() {
        assert_eq!(terms("dog; hound"), ["dog", "hound"]);
        assert_eq!(terms("to sing"), ["sing"]);
        assert_eq!(terms("year (period of 365 days)"), ["year"]);
    }

    #[test]
    fn articles_verbs_and_lists() {
        assert_eq!(terms("a being; organism"), ["being", "organism"]);
        assert_eq!(terms("to fit; to suit"), ["fit", "suit"]);
        assert_eq!(terms("an apple, the moon"), ["apple", "moon"]);
        assert_eq!(
            terms("to work, to function, to go (well or poorly)"),
            ["work", "function", "go"]
        );
        assert_eq!(terms("bank (financial institution)"), ["bank"]);
        assert_eq!(terms("May"), ["May"]);
        // `to` / an article alone is a word, not a prefix
        assert_eq!(terms("to"), ["to"]);
        assert_eq!(terms("a"), ["a"]);
    }

    #[test]
    fn prefixes_are_stripped_whatever_the_case() {
        assert_eq!(terms("To work; The sun"), ["work", "sun"]);
        assert_eq!(terms("An Apple, A dog"), ["Apple", "dog"]);
        let t = gloss_terms("The Sun");
        assert_eq!(t[0], ("Sun".to_owned(), "sun".to_owned()));
        // Same key as the query side computes.
        assert_eq!(t[0].1, dict_core::reverse_key("the sun"));
        assert_eq!(terms("To"), ["To"]);
    }

    #[test]
    fn commas_inside_numbers_do_not_split() {
        assert_eq!(terms("number 1,000"), ["number 1,000"]);
        assert_eq!(terms("1,000, thousand"), ["1,000", "thousand"]);
        assert_eq!(terms("a,b"), ["a", "b"]);
        assert_eq!(terms("1, 000"), ["1", "000"]);
        assert_eq!(terms("x,1"), ["x", "1"]);
    }

    #[test]
    fn long_or_explanatory_chunks_are_dropped() {
        assert!(terms("used to describe the manner in which someone behaves").is_empty());
        assert_eq!(
            terms("to be suitable or apt for its purpose, to match or suit well (of clothing)"),
            Vec::<String>::new()
        );
        assert!(terms("only used in: se va").is_empty());
        assert!(terms("“quoted” thing").is_empty());
        assert!(terms("").is_empty());
        assert!(terms(" ; , ").is_empty());
        assert!(terms("(only a parenthesis)").is_empty());
    }

    #[test]
    fn brackets_nested_and_unbalanced() {
        assert_eq!(terms("eye (of a needle (sewing)), hole"), ["eye", "hole"]);
        assert_eq!(terms("eye [of a needle; sewing]"), ["eye"]);
        assert_eq!(terms("eye (unclosed; rest"), ["eye"]);
        assert_eq!(terms("eye) stray"), ["eye stray"]);
    }

    #[test]
    fn dedup_by_fold_and_trailing_punctuation() {
        assert_eq!(terms("Café; cafe; café."), ["Café"]);
        let t = gloss_terms("Café");
        assert_eq!(t[0].1, "cafe");
        assert_eq!(terms("hello!"), ["hello"]);
        assert_eq!(terms("  big   dog  "), ["big dog"]);
    }

    proptest::proptest! {
        #[test]
        fn terms_respect_the_invariants(g in "[ a-zA-Záñ();,.:\\[\\]]{0,60}") {
            let t = gloss_terms(&g);
            let mut folds: Vec<&str> = t.iter().map(|(_, f)| f.as_str()).collect();
            for (term, f) in &t {
                let n = term.split_whitespace().count();
                proptest::prop_assert!((1..=3).contains(&n), "{term:?}");
                proptest::prop_assert!(!term.contains(['(', ')', '[', ']', ';', ',', ':']));
                proptest::prop_assert_eq!(term.trim(), term.as_str());
                proptest::prop_assert_eq!(&fold(term), f);
            }
            folds.sort_unstable();
            folds.dedup();
            proptest::prop_assert_eq!(folds.len(), t.len());
        }
    }

    #[test]
    fn sense_gloss_rule() {
        assert_eq!(sense_gloss(&v(&["house"])).as_deref(), Some("house"));
        assert_eq!(
            sense_gloss(&v(&["to be going to", "used to express the near future"])).as_deref(),
            Some("used to express the near future")
        );
        assert_eq!(
            sense_gloss(&v(&["Any plant of a number of species:", "Lemna gibba"])).as_deref(),
            Some("Any plant of a number of species: Lemna gibba")
        );
        assert_eq!(sense_gloss(&v(&["a", "b", "c"])).as_deref(), Some("c"));
        assert_eq!(
            sense_gloss(&v(&["parent:", "  "])).as_deref(),
            Some("parent:")
        );
        assert_eq!(sense_gloss(&v(&["", " "])), None);
        assert_eq!(sense_gloss(&[]), None);
        assert_eq!(
            term_source(&v(&["Any plant:", "Lemna gibba", " "])),
            Some("Lemna gibba")
        );
    }
}
