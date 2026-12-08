//! English entries for the quality rules of the Synonyms view (SPEC "Synonyms view": "Not a
//! term", "Moby and parts of speech", "Moby tie details", "Deduplication", "Row order",
//! "Offensive terms"), to import with [`crate::wordnet::quality_lexicon`] and
//! [`crate::moby::quality_moby`]. Not part of [`super::fixture_lines`].

use serde_json::{Value, json};

use super::{entry, related, sense};

fn items(words: &[&str]) -> Value {
    Value::Array(words.iter().map(|w| related(w).build()).collect())
}

/// - `lamp` (noun), two lines of the same entry (merged):
///   - line 1, sense 1 "A device for giving light.": sense-level `synonyms` (lantern),
///     `antonyms` (darkness) and `hypernyms` (light source): thin (2 terms besides the
///     antonym);
///   - line 1, sense 2 "A source of wisdom.": `synonyms` sage, oracle, guide: rich;
///   - line 1, entry level: `synonyms` that are not terms (`4:20`, a real term lost to the colon
///     rule; `—`; `“a lamp”`; `red · green`; a 61-character phrase); unlabelled `hyponyms`
///     lamplight, torch, lampion (two compounds of the headword); `related` glow, labelled
///     "antonym(s) of “darkness”" (so treated as unlabelled);
///   - line 2, sense 3 "A beacon.": sense-level `synonyms` (beacon) and `hyponyms` (hurricane
///     lamp); entry-level `hypernyms` (device, unlabelled).
/// - `foreigner` (noun): sense-level synonyms wop (offensive), alien, outsider.
/// - `ornament` (noun): synonyms jewelry, jewellery (a spelling variant), trinket.
/// - `colour` (noun): synonyms hue, color (a variant of the headword), tint.
/// - `fast`: adj (2 senses), verb (1), noun (1); kept as Moby headwords.
/// - `famine` (noun, synonym dearth) and `swiftly` (adv, synonym quickly): known words for
///   the Moby part-of-speech rules.
/// - `Rose` (name, 1 sense) and `rose` (noun, 2 senses); `señora` (noun); `AM` (noun) and `am`
///   (verb); `tide` (noun) etymology 2 then etymology 1; `hush` `phrase` then `intj`: Moby
///   headword matching.
pub fn quality_corpus() -> Vec<Value> {
    let long = "a very long phrase that is really a whole sentence of prose o";
    debug_assert_eq!(long.chars().count(), 61);
    vec![
        entry("en", "lamp", "noun")
            .sense(
                sense(["A device for giving light."])
                    .synonyms(["lantern"])
                    .antonyms(["darkness"])
                    .field("hypernyms", items(&["light source"])),
            )
            .sense(sense(["A source of wisdom."]).synonyms(["sage", "oracle", "guide"]))
            .field(
                "synonyms",
                items(&["4:20", "—", "“a lamp”", "red · green", long]),
            )
            .field("hyponyms", items(&["lamplight", "torch", "lampion"]))
            .field(
                "related",
                json!([related("glow").sense("antonym(s) of “darkness”").build()]),
            )
            .build(),
        entry("en", "lamp", "noun")
            .sense(
                sense(["A beacon."])
                    .synonyms(["beacon"])
                    .field("hyponyms", items(&["hurricane lamp"])),
            )
            .field("hypernyms", items(&["device"]))
            .build(),
        entry("en", "foreigner", "noun")
            .sense(sense(["A person from another country."]).synonyms(["wop", "alien", "outsider"]))
            .build(),
        entry("en", "ornament", "noun")
            .sense(sense(["A decoration."]).synonyms(["jewelry", "jewellery", "trinket"]))
            .build(),
        entry("en", "colour", "noun")
            .sense(sense(["A hue."]).synonyms(["hue", "color", "tint"]))
            .build(),
        entry("en", "fast", "adj")
            .sense(sense(["Moving quickly."]))
            .sense(sense(["Firmly fixed."]))
            .build(),
        entry("en", "fast", "verb")
            .sense(sense(["To abstain from food."]))
            .build(),
        entry("en", "fast", "noun")
            .sense(sense(["A period of fasting."]))
            .build(),
        entry("en", "famine", "noun")
            .sense(sense(["A scarcity of food."]).synonyms(["dearth"]))
            .build(),
        entry("en", "swiftly", "adv")
            .sense(sense(["In a swift manner."]).synonyms(["quickly"]))
            .build(),
        entry("en", "Rose", "name")
            .sense(sense(["A female given name."]))
            .build(),
        entry("en", "rose", "noun")
            .sense(sense(["A flowering shrub."]))
            .sense(sense(["A pinkish colour."]))
            .build(),
        entry("en", "señora", "noun")
            .sense(sense(["A Spanish lady."]))
            .build(),
        entry("en", "AM", "noun")
            .sense(sense(["Amplitude modulation."]))
            .build(),
        entry("en", "am", "verb")
            .sense(sense(["First-person singular of be."]))
            .build(),
        entry("en", "tide", "noun")
            .etymology(2)
            .sense(sense(["A time or season."]))
            .build(),
        entry("en", "tide", "noun")
            .etymology(1)
            .sense(sense(["The rise and fall of the sea."]))
            .build(),
        entry("en", "hush", "phrase")
            .sense(sense(["Be quiet."]))
            .build(),
        entry("en", "hush", "intj")
            .sense(sense(["Be quiet!"]))
            .build(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpus_shape() {
        let c = quality_corpus();
        assert_eq!(c.len(), 19);
        assert_eq!(c[0]["synonyms"].as_array().unwrap().len(), 5);
        assert_eq!(
            c[0]["synonyms"][4]["word"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            61
        );
        assert_eq!(c[0]["related"][0]["sense"], "antonym(s) of “darkness”");
    }
}
