//! Offensive terms (SPEC "Synonyms view" → "Offensive terms"): a fixed list of unambiguous
//! slurs. A relation row whose term is on it keeps its place in the data but is sorted last in
//! its tier and written with `relations.flags` bit [`dict_core::REL_FLAG_OFFENSIVE`].
//!
//! Only words that are slurs in every sense are listed. Words that are slurs in some senses
//! only are left out, because flagging them would mislabel their ordinary senses: coon
//! (raccoon), gyp (to cheat; a college servant), fag (a cigarette), chink (a gap), retard (to
//! slow), spook (a ghost), spade, dyke (an embankment), faggot (a bundle of sticks), homo,
//! queer, poof, kraut (sauerkraut), tranny (a transmission, a transistor radio), chinaman (the
//! cricket delivery), gook (gunk, goo), kaffir (sorghum), abo (ABO, the blood groups; Åbo,
//! which folds alike), dink, nip, guinea, mick, paddy, cracker, redneck, gringo, coolie, sambo.
//!
//! Matching is on the folded term ([`dict_core::fold`]), as a whole: the listed spelling or its
//! plural (`+s`, `y` → `ies`). Multiword slurs are listed as such.

/// The list, folded. Sorted, so lookups can binary-search it.
const SLURS: &[&str] = &[
    "beaner",
    "bohunk",
    "boong",
    "chinky",
    "dago",
    "darkie",
    "darky",
    "gippo",
    "gyppo",
    "half-breed",
    "halfbreed",
    "honky",
    "hymie",
    "injun",
    "jap",
    "jigaboo",
    "jiggaboo",
    "kike",
    "kyke",
    "negress",
    "nigga",
    "nigger",
    "niggra",
    "nigra",
    "paki",
    "piccaninny",
    "pickaninny",
    "pikey",
    "polack",
    "poofter",
    "raghead",
    "redskin",
    "sand nigger",
    "sheeny",
    "shemale",
    "slant-eye",
    "slopehead",
    "spic",
    "squaw",
    "taig",
    "towelhead",
    "wetback",
    "whitey",
    "wog",
    "wop",
    "yid",
    "zipperhead",
];

fn listed(s: &str) -> bool {
    SLURS.binary_search(&s).is_ok()
}

/// Whether a folded term is an offensive term (a listed slur or its plural).
pub(crate) fn is_offensive(folded: &str) -> bool {
    listed(folded)
        || folded.strip_suffix('s').is_some_and(listed)
        || folded
            .strip_suffix("ies")
            .is_some_and(|stem| listed(&format!("{stem}y")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_sorted_folded_and_unique() {
        for w in SLURS.windows(2) {
            assert!(w[0] < w[1], "{} >= {}", w[0], w[1]);
        }
        for s in SLURS {
            assert_eq!(dict_core::fold(s), *s);
        }
    }

    #[test]
    fn matches_whole_folded_terms_and_plurals() {
        assert!(is_offensive("nigger"));
        assert!(is_offensive("niggers"));
        assert!(is_offensive("wops"));
        assert!(is_offensive("pickaninnies"));
        assert!(!is_offensive("japes"));
        assert!(is_offensive("sand nigger"));
        assert!(is_offensive(&dict_core::fold("Kike")));
        // Not substrings, and not the words left off the list.
        assert!(!is_offensive("spice"));
        assert!(!is_offensive("japan"));
        assert!(!is_offensive("coon"));
        assert!(!is_offensive("gyp"));
        assert!(!is_offensive("chink"));
        assert!(!is_offensive("retard"));
        assert!(!is_offensive("spook"));
        assert!(!is_offensive("tranny"));
        assert!(!is_offensive("abode"));
        assert!(!is_offensive("gook"));
        assert!(!is_offensive("abo"));
    }
}
