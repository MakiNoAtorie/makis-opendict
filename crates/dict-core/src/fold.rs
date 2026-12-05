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
