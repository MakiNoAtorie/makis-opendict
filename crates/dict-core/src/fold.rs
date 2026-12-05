//! Text folding used for search: NFD, drop combining marks, lowercase.

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// Folds `s` for diacritic- and case-insensitive matching.
///
/// NFD-decompose, drop combining marks, lowercase (full Unicode). Punctuation and
/// non-combining modifier letters are kept: `canción` -> `cancion`, `¿Qué?` -> `¿que?`.
///
/// The output never contains combining marks and `fold(fold(s)) == fold(s)`.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    // Set when lowercasing produced a char that NFD would change or that is a
    // combining mark (e.g. U+0130 lowercases to `i` + U+0307). Rare; needs another pass.
    let mut dirty = false;
    for c in s.nfd() {
        if is_combining_mark(c) {
            continue;
        }
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
            continue;
        }
        for l in c.to_lowercase() {
            if l != c && (is_combining_mark(l) || !is_nfd_stable(l)) {
                dirty = true;
            }
            out.push(l);
        }
    }
    if dirty { fold(&out) } else { out }
}

/// The spelling of an English term as the EN→ES reverse index keeps it: trimmed, trailing
/// `.`, `:`, `!`, `?` removed, inner whitespace collapsed, then a leading `to` (verbs) and
/// one leading article (`a`, `an`, `the`) stripped, case ignored. A prefix that is the
/// only word stays (`to`, `a`). Case and diacritics are kept: `"To  Work."` → `"Work"`.
///
/// The importer stores [`reverse_key`] of each gloss term and the query side looks up
/// [`reverse_key`] of the query, so both go through this one function.
pub fn reverse_term(s: &str) -> String {
    let words: Vec<&str> = s
        .trim()
        .trim_end_matches(['.', ':', '!', '?'])
        .split_whitespace()
        .collect();
    let mut words = words.as_slice();
    if words.len() > 1 && words[0].eq_ignore_ascii_case("to") {
        words = &words[1..];
    }
    if words.len() > 1
        && ["a", "an", "the"]
            .iter()
            .any(|a| words[0].eq_ignore_ascii_case(a))
    {
        words = &words[1..];
    }
    words.join(" ")
}

/// The key of the EN→ES reverse index (`translations.term_fold` for `source='gloss'`):
/// `fold(reverse_term(s))`, so `"to sing"`, `"Sing"` and `"the sing."` all give `"sing"`.
pub fn reverse_key(s: &str) -> String {
    fold(&reverse_term(s))
}

/// True if `c` is unchanged by NFD.
fn is_nfd_stable(c: char) -> bool {
    let mut it = std::iter::once(c).nfd();
    it.next() == Some(c) && it.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn examples() {
        assert_eq!(fold("canción"), "cancion");
        assert_eq!(fold("ñ"), "n");
        assert_eq!(fold("Ü"), "u");
        assert_eq!(fold("¿Qué?"), "¿que?");
    }

    #[test]
    fn ano_and_año_collide() {
        assert_eq!(fold("año"), "ano");
        assert_eq!(fold("ano"), "ano");
        assert_eq!(fold("AÑO"), "ano");
    }

    #[test]
    fn empty_and_ascii() {
        assert_eq!(fold(""), "");
        assert_eq!(fold("Hello, World 123!"), "hello, world 123!");
        assert_eq!(fold("already lower"), "already lower");
    }

    #[test]
    fn reverse_term_and_key() {
        assert_eq!(reverse_term("to sing"), "sing");
        assert_eq!(reverse_term("To Work."), "Work");
        assert_eq!(reverse_term("The sun"), "sun");
        assert_eq!(reverse_term("AN apple"), "apple");
        assert_eq!(reverse_term("to the  moon!"), "moon");
        assert_eq!(reverse_term("  big   dog  "), "big dog");
        // A prefix alone is a word; only one `to` and one article are stripped.
        assert_eq!(reverse_term("to"), "to");
        assert_eq!(reverse_term("The"), "The");
        assert_eq!(reverse_term("to to"), "to");
        assert_eq!(reverse_term("a a b"), "a b");
        assert_eq!(reverse_term("toe"), "toe");
        assert_eq!(reverse_term(""), "");
        assert_eq!(reverse_key("To Sing"), "sing");
        assert_eq!(reverse_key("the Café."), "cafe");
    }

    #[test]
    fn ipa_keeps_modifier_letters() {
        assert_eq!(fold("/ˈfwi/"), "/ˈfwi/");
    }

    #[test]
    fn precomposed_and_decomposed_agree() {
        assert_eq!(fold("e\u{301}"), fold("é"));
        assert_eq!(fold("n\u{303}"), "n");
    }

    #[test]
    fn lowercase_that_yields_combining_mark() {
        // U+0130 lowercases to 'i' + U+0307 (combining dot above).
        let f = fold("\u{130}");
        assert_eq!(f, "i");
        assert_eq!(fold(&f), f);
    }

    /// Strings drawn mostly from ASCII, Latin-1, Latin Extended-A, combining marks and
    /// Latin Extended Additional, with a sprinkle of arbitrary chars.
    fn latin_biased() -> impl Strategy<Value = String> {
        let ch = prop_oneof![
            4 => proptest::char::range('\u{20}', '\u{7e}'),
            3 => proptest::char::range('\u{c0}', '\u{ff}'),
            3 => proptest::char::range('\u{100}', '\u{17f}'),
            3 => proptest::char::range('\u{300}', '\u{36f}'),
            1 => proptest::char::range('\u{1e00}', '\u{1eff}'),
            1 => proptest::char::any(),
        ];
        proptest::collection::vec(ch, 0..24).prop_map(|v| v.into_iter().collect())
    }

    proptest! {
        #[test]
        fn idempotent_arbitrary(s in "\\PC*") {
            let f = fold(&s);
            prop_assert_eq!(fold(&f), f);
        }

        #[test]
        fn no_combining_marks_arbitrary(s in "\\PC*") {
            prop_assert!(!fold(&s).chars().any(is_combining_mark));
        }

        #[test]
        fn reverse_key_folds_reverse_term(s in "[ a-zA-Z.!]{0,30}") {
            let t = reverse_term(&s);
            prop_assert_eq!(t.trim(), t.as_str());
            prop_assert!(!t.contains("  "));
            prop_assert_eq!(reverse_key(&s), fold(&t));
        }

        #[test]
        fn idempotent_latin_biased(s in latin_biased()) {
            let f = fold(&s);
            prop_assert_eq!(fold(&f), f);
        }

        #[test]
        fn no_combining_marks_latin_biased(s in latin_biased()) {
            prop_assert!(!fold(&s).chars().any(is_combining_mark));
        }
    }
}
