//! English entries for the richer relation kinds (SPEC "Synonyms view"), to import with
//! [`crate::wordnet::relations_lexicon`] and [`crate::moby::moby_corpus`]. Not part of
//! [`super::fixture_lines`].

use serde_json::{Value, json};

use super::{entry, related, sense};

/// - `necklace` (noun, senses "A piece of jewelry worn around the neck." and "A chain of
///   linked things, such as islands."): on sense 1 a `coordinate_terms` (`pendant`) and
///   `related` (`neckline`); entry-level `hyponyms`
///   (`choker`, plus the namespace links `Thesaurus:necklace` and `Category:Jewelry`),
///   `hypernyms` (`jewelry`, labelled "jewelry worn around the neck", which the matcher puts on
///   the sense), `coordinate_terms` (`bracelet`, the leading-colon link `:ring`, and `torc`
///   under the unmatched label "zzz unrelated label"), `related` (`neck`, `Appendix:Jewelry`),
///   `derived` (`necklacing`, never imported) and a `synonyms` item equal to the headword
///   (`Necklace`).
/// - `traipse` (verb): no translations or relations; kept only because it is a Moby headword.
/// - `zzword` (noun): nothing to keep it.
/// - `kindparent` (noun): a Wiktionary `hyponyms` item `kind01`, also an OEWN hyponym.
pub fn relations_corpus() -> Vec<Value> {
    vec![
        entry("en", "necklace", "noun")
            .sense(
                sense(["A piece of jewelry worn around the neck."])
                    .field("coordinate_terms", json!([related("pendant").build()]))
                    .field("related", json!([related("neckline").build()])),
            )
            .sense(sense(["A chain of linked things, such as islands."]))
            .field(
                "hyponyms",
                json!([
                    related("choker").build(),
                    related("Thesaurus:necklace").build(),
                    related("Category:Jewelry").build(),
                ]),
            )
            .field(
                "hypernyms",
                json!([related("jewelry")
                    .sense("jewelry worn around the neck")
                    .build()]),
            )
            .field(
                "coordinate_terms",
                json!([
                    related("bracelet").build(),
                    related(":ring").build(),
                    related("torc").sense("zzz unrelated label").build(),
                ]),
            )
            .field(
                "related",
                json!([related("neck").build(), related("Appendix:Jewelry").build()]),
            )
            .field("derived", json!([related("necklacing").build()]))
            .synonym(related("Necklace"))
            .build(),
        entry("en", "traipse", "verb")
            .sense(sense(["To walk about aimlessly."]))
            .build(),
        entry("en", "zzword", "noun")
            .sense(sense(["Gibberish."]))
            .build(),
        entry("en", "kindparent", "noun")
            .sense(sense(["A made-up parent category."]))
            .field("hyponyms", json!([related("kind01").build()]))
            .build(),
    ]
}
