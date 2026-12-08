//! Rules on relation terms shared by every source (SPEC "Synonyms view"): what is not a term,
//! and the spelling-variant key used to deduplicate.

/// Longest term kept, in characters; longer ones are prose fragments.
pub(crate) const MAX_TERM_CHARS: usize = 60;

/// Which "not a term" rule `term` (already trimmed) breaks, if any (SPEC "Not a term"):
/// - `markup`: it contains `:` or a markup character (`[ ] < > { }`): namespace links
///   (`Thesaurus:`, `Category:`, `w:`, `mul:`), notes ("NB: ..."), wiki markup. A handful of
///   real terms such as `4:20` are lost with them;
/// - `no_alnum`: it has no letter or digit (`—`, `=`, `?`);
/// - `quotes`: it contains `“`, `”` or ` · ` (quoted glosses and lists pasted as one item);
/// - `too_long`: it is longer than [`MAX_TERM_CHARS`] characters.
pub(crate) fn not_a_term(term: &str) -> Option<&'static str> {
    if term.contains([':', '[', ']', '<', '>', '{', '}']) {
        Some("markup")
    } else if !term.chars().any(char::is_alphanumeric) {
        Some("no_alnum")
    } else if term.contains(['“', '”']) || term.contains(" · ") {
        Some("quotes")
    } else if term.chars().count() > MAX_TERM_CHARS {
        Some("too_long")
    } else {
        None
    }
}

/// The names of the [`not_a_term`] rules, for the stats.
pub(crate) const NOT_A_TERM_RULES: [&str; 4] = ["markup", "no_alnum", "quotes", "too_long"];

/// The spelling-variant key of an already folded term (SPEC "Deduplication"): terms with equal
/// keys count as the same term (jewelry/jewellery, odor/odour, post-mortem/postmortem).
///
/// From the fold: hyphens, spaces, apostrophes and periods are removed; `ae` and `oe` become
/// `e`; `isation`/`ysation` becomes `ization`/`yzation`; then a final `our` becomes `or`, a
/// final `ise`/`yse` becomes `ize`/`yze`, a final `tre` becomes `ter`, and a final `ewellery`
/// becomes `ewelry`.
///
/// The `our`, `ise`, `yse` and `tre` rules need at least two letters before the suffix, so short words keep
/// their spelling (four/for, hour, rise, wise). `ae`/`oe` is not replaced at the very end of the
/// word, where it is no variant (canoe/cane, shoe/she, aloe/ale, woe/we).
pub(crate) fn variant_key(folded: &str) -> String {
    let mut s: String = folded
        .chars()
        .filter(|c| !matches!(c, '-' | '‐' | ' ' | '\'' | '’' | '.'))
        .collect();
    // `ae`/`oe` -> `e`, except as the last two letters.
    if s.len() > 2 && (s.contains("ae") || s.contains("oe")) {
        let mut out = String::with_capacity(s.len());
        let b = s.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if i + 2 < b.len() && (b[i] == b'a' || b[i] == b'o') && b[i + 1] == b'e' {
                out.push('e');
                i += 2;
            } else {
                // Copy one whole char.
                let ch = s[i..].chars().next().expect("in bounds");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        s = out;
    }
    if s.contains("isation") || s.contains("ysation") {
        s = s
            .replace("isation", "ization")
            .replace("ysation", "yzation");
    }
    // (suffix, replacement, shortest stem).
    for (from, to, min) in [
        ("our", "or", 2),
        ("ise", "ize", 2),
        ("yse", "yze", 2),
        ("tre", "ter", 2),
        ("ewellery", "ewelry", 1),
    ] {
        if let Some(stem) = s.strip_suffix(from)
            && stem.chars().count() >= min
        {
            s = format!("{stem}{to}");
            break;
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use dict_core::fold;

    #[test]
    fn not_a_term_rules() {
        assert_eq!(not_a_term("Thesaurus:dog"), Some("markup"));
        assert_eq!(not_a_term("see Thesaurus:dog"), Some("markup"));
        assert_eq!(not_a_term("mul:MWI"), Some("markup"));
        assert_eq!(not_a_term("binder[Appendix:Glossary"), Some("markup"));
        assert_eq!(not_a_term("<i>x</i>"), Some("markup"));
        assert_eq!(not_a_term("{{l|en|dog}}"), Some("markup"));
        // A real term with a colon is lost too (documented in SPEC).
        assert_eq!(not_a_term("4:20"), Some("markup"));
        for t in ["—", "–", "-", "?", "…", "=", "· ·"] {
            assert_eq!(not_a_term(t), Some("no_alnum"), "{t}");
        }
        assert_eq!(not_a_term("“a dog”"), Some("quotes"));
        assert_eq!(not_a_term("dog”"), Some("quotes"));
        assert_eq!(not_a_term("cat · dog · cow"), Some("quotes"));
        let long = "a ".repeat(30) + "b";
        assert_eq!(long.chars().count(), 61);
        assert_eq!(not_a_term(&long), Some("too_long"));
        assert_eq!(not_a_term(&long[2..]), None);
        // Accented letters, digits, apostrophes and hyphens are fine.
        for t in [
            "hound",
            "o'clock",
            "3D",
            "x-ray",
            "señora",
            "café au lait",
            "ça",
            "Σ",
        ] {
            assert_eq!(not_a_term(t), None, "{t}");
        }
        // `·` without spaces is part of a word (Catalan l·l).
        assert_eq!(not_a_term("col·lecció"), None);
    }

    fn same(a: &str, b: &str) -> bool {
        variant_key(&fold(a)) == variant_key(&fold(b))
    }

    #[test]
    fn spelling_variants_share_a_key() {
        for (a, b) in [
            ("jewelry", "jewellery"),
            ("odor", "odour"),
            ("colour", "color"),
            ("post-mortem", "postmortem"),
            ("post mortem", "postmortem"),
            ("optimise", "optimize"),
            ("analyse", "analyze"),
            ("organisation", "organization"),
            ("centre", "center"),
            ("encyclopaedia", "encyclopedia"),
            ("foetus", "fetus"),
            ("Bull's-eye", "bulls eye"),
            ("T.B.", "TB"),
            ("Café", "cafe"),
        ] {
            assert!(same(a, b), "{a} / {b}");
        }
    }

    #[test]
    fn distinct_words_keep_distinct_keys() {
        for (a, b) in [
            ("four", "for"),
            ("hour", "hor"),
            ("rise", "rize"),
            ("canoe", "cane"),
            ("shoe", "she"),
            ("aloe", "ale"),
            ("woe", "we"),
            ("walk", "stroll"),
            ("cent", "centre"),
        ] {
            assert!(!same(a, b), "{a} / {b}");
        }
    }
}
