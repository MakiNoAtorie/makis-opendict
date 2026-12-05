//! The curated English corpus. All text is invented, but the shapes (and the difficulty of
//! matching translation labels to sense glosses) mirror the real English entries.

use serde_json::{Value, json};

use super::{EntryBuilder, SenseBuilder, entry, example, form_sense, related, sense, translation};

fn en(word: &str, pos: &str) -> EntryBuilder {
    entry("en", word, pos)
}

/// A form-only English sense: like [`form_sense`], with `#English` link anchors.
fn en_form_sense(description: &str, lemma: &str, tags: [&str; 1]) -> SenseBuilder {
    form_sense(description, lemma, tags)
        .field("links", json!([[lemma, format!("{lemma}#English")]]))
}

/// A deterministic corpus of English entries, in a fixed order. English headwords are kept by
/// the importer only if they have Spanish translations, synonyms/antonyms or an OEWN entry.
///
/// Translation `sense` values are short translation-table labels, NOT sense glosses. How they
/// relate to the glosses of the entry:
/// - `dog` (noun, etymology 1) is the hard case, as in the real data. Its six senses have
///   one- and two-element glosses ("A furry mammal of the family Canidae:" + detail, then a
///   meat sense, two "A person:" senses and a sense without translations). Labels, in order:
///   `animal` (appears only in the third sense, "The flesh of this animal ..."; it belongs to
///   the FIRST sense) with `perro` and `chucho`; `male canine` (shares only "male" with the
///   second sense) with `perro`; `dreary, unattractive young woman` (a substring of the fourth
///   gloss) with `vaca`; `morally reprehensible person — see also scoundrel` (word overlap
///   with the fifth gloss) with `perro`.
/// - `dog` (verb, etymology 1): `follow closely in order to seize` is a substring of the
///   first gloss; `perseguir`. Sense-level synonyms `chase` and `chase after` also come from
///   OEWN.
/// - `happy` (adj): labels `pleasure and contentment` (`feliz`, `alegre`, `contento`),
///   `good fortune` (`afortunado`) and `willing to help` (`dispuesto`) are substrings of the
///   glosses of senses 1, 2 and 3. Sense-level synonyms and antonym `unhappy`, plus
///   entry-level Thesaurus synonyms and antonyms (some with a `sense` label).
/// - `happy` (noun): no translations, no syn/ant. OEWN has `happy` only as `a`/`s`, so it is
///   kept only if the importer matches OEWN by lemma alone. `glad` (adj) is the same but OEWN
///   has it as `a`: kept if the importer matches by lemma and part of speech.
///
/// Also: `red` (adj and noun, both etymology 1), `once` (adv and conj), `sale` (noun, etymology
/// 1 with data and etymology 2 without, which is dropped), `house` (noun twice with the same
/// word/pos/etymology, to be merged, and verb etymology 2), `sing` (verb), `run` (verb) and
/// `bank` (noun, etymologies 1 and 2); form-only `ran`, `running` and `dogs`; `gizmo`, an
/// entry with nothing the importer keeps (no OEWN match either).
///
/// Quirks: a translation with no `sense` (`house`: `hogar`), a translation with no `word` but a
/// `note` and `alt` (`sing`), translation `tags`, `note` and `roman`, a sense-level
/// `translations` array (`house`), synonyms with `source`, `sense`, `tags` and `topics`
/// (none has the free-text `extra`: the importer's `RawRelated` does not read it), and unknown fields at entry, sense, translation and synonym level on `dog`
/// (`x_unknown_*`).
pub fn english_corpus() -> Vec<Value> {
    let mut v: Vec<EntryBuilder> = Vec::new();

    // --- dog (noun): translation labels never equal a gloss --------------------------------------
    v.push(
        en("dog", "noun")
            .etymology(1)
            .etymology_text("From an older word of unknown origin.")
            .head_template("en-noun", "dog (plural dogs)")
            .form("dogs", ["plural"])
            .ipa("/dɒɡ/")
            .ipa("/dɔɡ/")
            .sense(
                sense([
                    "A furry mammal of the family Canidae:",
                    "The tame kind that people keep as companions or for work.",
                ])
                .example(example("The dog barked all night."))
                .field("x_unknown_sense", json!({"nested": [1, {"deep": null}]})),
            )
            .sense(
                sense([
                    "A furry mammal of the family Canidae:",
                    "A male of this kind, or of a wild relative such as a wolf.",
                ])
                .synonym(related("hound").tags(["informal"])),
            )
            .sense(sense(["The flesh of this animal, prepared as food."]))
            .sense(sense(["A person:", "A dreary, unattractive young woman."]).tags(["slang"]))
            .sense(
                sense([
                    "A person:",
                    "A contemptible or morally reprehensible individual.",
                ])
                .tags(["derogatory"]),
            )
            .sense(sense(["A hinged catch that grips a heavy object."]))
            .translation(translation("perro").sense("animal").tags(["masculine"]))
            .translation(
                translation("chucho")
                    .sense("animal")
                    .tags(["colloquial", "masculine"]),
            )
            .translation(
                translation("perro")
                    .sense("male canine")
                    .tags(["masculine"]),
            )
            .translation(
                translation("vaca")
                    .sense("dreary, unattractive young woman")
                    .tags(["feminine"]),
            )
            .translation(
                translation("perro")
                    .sense("morally reprehensible person — see also scoundrel")
                    .tags(["masculine"])
                    .field("x_unknown_translation", json!({"anything": [true, 3]})),
            )
            .synonym(related("pooch").sense("animal"))
            .synonym(related("canine").source("Thesaurus:dog"))
            .synonym(
                related("mutt")
                    .tags(["informal"])
                    .field("x_unknown_synonym", json!(["ignored", 1])),
            )
            .field("x_unknown_entry", json!({"anything": ["goes", 42]})),
    );

    // --- dog (verb) ----------------------------------------------------------------------------
    v.push(
        en("dog", "verb")
            .etymology(1)
            .head_template("en-verb", "dog (third-person singular simple present dogs)")
            .form("dogs", ["present", "singular", "third-person"])
            .form("dogged", ["participle", "past"])
            .form("dogging", ["participle", "present"])
            .ipa("/dɒɡ/")
            .sense(
                sense(["To follow closely in order to seize."])
                    .synonyms(["chase", "chase after"])
                    .tags(["transitive"]),
            )
            .sense(sense(["To trouble someone for a long time."]).tags(["transitive"]))
            .translation(translation("perseguir").sense("follow closely in order to seize")),
    );
    v.push(
        en("dogs", "noun")
            .head_template("head", "dogs")
            .sense(en_form_sense("plural of", "dog", ["plural"]))
            .ipa("/dɒɡz/"),
    );

    // --- happy ---------------------------------------------------------------------------------
    v.push(
        en("happy", "adj")
            .head_template(
                "en-adj",
                "happy (comparative happier, superlative happiest)",
            )
            .form("happier", ["comparative"])
            .form("happiest", ["superlative"])
            .ipa("/ˈhæpi/")
            .sense(
                sense(["Feeling or showing pleasure and contentment."])
                    .example(example("She gave a happy laugh."))
                    .synonyms(["cheerful", "content"])
                    .antonyms(["unhappy"]),
            )
            .sense(
                sense(["Having good fortune; lucky or favoured by chance."])
                    .raw_tags(["of events"])
                    .synonyms(["fortunate", "lucky"])
                    .antonym(related("unlucky").tags(["rare"])),
            )
            .sense(sense(["Pleased and willing to help or to agree."]).synonym(related("glad")))
            .sense(sense(["Well chosen and fitting."]).raw_tags(["of a remark"]))
            .translation(translation("feliz").sense("pleasure and contentment"))
            .translation(translation("alegre").sense("pleasure and contentment"))
            .translation(translation("contento").sense("pleasure and contentment"))
            .translation(translation("afortunado").sense("good fortune"))
            .translation(translation("dispuesto").sense("willing to help"))
            .synonym(related("joyful").source("Thesaurus:happy"))
            .synonym(
                related("blithe")
                    .source("Thesaurus:happy")
                    .tags(["literary"])
                    .sense("pleasure and contentment"),
            )
            .synonym(
                related("merry")
                    .source("Thesaurus:happy")
                    .sense("pleasure and contentment"),
            )
            .synonym(related("keen").sense("willing to help"))
            .antonym(related("dejected").source("Thesaurus:happy"))
            .antonym(
                related("glum")
                    .source("Thesaurus:happy")
                    .sense("pleasure and contentment"),
            ),
    );
    v.push(
        en("happy", "noun")
            .head_template("en-noun", "happy (plural happies)")
            .ipa("/ˈhæpi/")
            .sense(sense(["A feeling of cheerfulness."]).tags(["informal"])),
    );
    v.push(
        en("glad", "adj")
            .head_template("en-adj", "glad (comparative gladder, superlative gladdest)")
            .form("gladder", ["comparative"])
            .ipa("/ɡlæd/")
            .sense(sense(["Pleased and grateful."])),
    );

    // --- red -----------------------------------------------------------------------------------
    v.push(
        en("red", "adj")
            .etymology(1)
            .head_template("en-adj", "red (comparative redder, superlative reddest)")
            .form("redder", ["comparative"])
            .form("reddest", ["superlative"])
            .ipa("/ɹɛd/")
            .sense(
                sense(["Having the colour of blood or ripe tomatoes."])
                    .example(example("A red door.")),
            )
            .sense(sense(["Flushed with embarrassment or anger."]).raw_tags(["of the face"]))
            .translation(translation("rojo").sense("colour of blood"))
            .translation(translation("colorado").sense("colour of blood"))
            .translation(translation("colorado").sense("embarrassed"))
            .synonym(related("scarlet").topics(["color"]))
            .synonym(related("crimson").topics(["color"]))
            .antonym(
                related("nonred")
                    .sense("antonym(s) of “having the colour of blood or ripe tomatoes”"),
            ),
    );
    v.push(
        en("red", "noun")
            .etymology(1)
            .head_template("en-noun", "red (plural reds)")
            .form("reds", ["plural"])
            .ipa("/ɹɛd/")
            .sense(sense(["The colour of blood or ripe tomatoes."]))
            .sense(sense(["A person with left-wing politics."]).tags(["derogatory"]))
            .translation(translation("rojo").sense("colour").tags(["masculine"]))
            .translation(
                translation("rojo")
                    .sense("socialist or communist")
                    .tags(["masculine"]),
            )
            .synonym(related("carmine").source("Thesaurus:red"))
            .synonym(related("crimson").source("Thesaurus:red")),
    );

    // --- once ----------------------------------------------------------------------------------
    v.push(
        en("once", "adv")
            .etymology(1)
            .head_template("head", "once")
            .ipa("/wʌns/")
            .sense(
                sense(["One time only."])
                    .qualifier("with a number")
                    .synonyms(["one time"]),
            )
            .sense(sense(["At some time in the past; formerly."]).topics(["time"]))
            .translation(translation("una vez").sense("one time only"))
            .translation(translation("antiguamente").sense("formerly"))
            .translation(translation("en otro tiempo").sense("formerly"))
            .synonym(related("formerly").sense("formerly"))
            .synonym(related("erstwhile").source("Thesaurus:once"))
            .antonym(related("often").source("Thesaurus:once")),
    );
    v.push(
        en("once", "conj")
            .etymology(1)
            .head_template("head", "once")
            .sense(sense(["As soon as."]).synonyms(["immediately"]))
            .translation(translation("tan pronto como").sense("as soon as"))
            .translation(translation("una vez que").sense("as soon as")),
    );

    // --- sale: etymology 1 has data, etymology 2 has none and is dropped -------------------------
    v.push(
        en("sale", "noun")
            .etymology(1)
            .head_template("en-noun", "sale (plural sales)")
            .form("sales", ["plural"])
            .ipa("/seɪl/")
            .sense(sense(["The exchange of goods for money."]))
            .sense(sense(["A period of reduced prices."]).tags(["retail"]))
            .translation(
                translation("venta")
                    .sense("exchange of goods for money")
                    .tags(["feminine"]),
            )
            .translation(
                translation("liquidación")
                    .sense("reduced prices")
                    .tags(["feminine"]),
            )
            .translation(
                translation("rebajas")
                    .sense("reduced prices")
                    .tags(["feminine", "plural"]),
            )
            .synonym(related("selling").source("Thesaurus:sale"))
            .antonym(related("purchase").source("Thesaurus:sale")),
    );
    v.push(
        en("sale", "noun")
            .etymology(2)
            .head_template("en-noun", "sale (plural sales)")
            .sense(sense(["Alternative form of sallow, a kind of willow."]).alt_of("sallow")),
    );

    // --- house: duplicate noun entry (same word/pos/etymology), plus a verb -----------------------
    v.push(
        en("house", "noun")
            .etymology(1)
            .head_template("en-noun", "house (plural houses)")
            .form("houses", ["plural"])
            .ipa("/haʊs/")
            .sense(
                sense(["A building where people live."])
                    .example(example("They bought a house by the sea."))
                    .translation(translation("hogar").sense("a building where people live")),
            )
            .translation(
                translation("casa")
                    .sense("where people live")
                    .tags(["feminine"]),
            )
            .translation(
                translation("vivienda")
                    .sense("where people live")
                    .tags(["feminine"]),
            )
            // A translation with no `sense` (a kaikki quirk).
            .translation(translation("hogar").tags(["masculine"]))
            .synonym(related("home").sense("where people live"))
            .synonym(related("dwelling").sense("where people live")),
    );
    v.push(
        en("house", "noun")
            .etymology(1)
            .head_template("en-noun", "house (plural houses)")
            .form("houses", ["plural"])
            .ipa("/haʊs/")
            .sense(sense(["An assembly that makes laws."]).tags(["government"]))
            .translation(
                translation("casa")
                    .sense("where people live")
                    .tags(["feminine"]),
            )
            .translation(
                translation("cámara")
                    .sense("assembly that makes laws")
                    .tags(["feminine"]),
            ),
    );
    v.push(
        en("house", "verb")
            .etymology(2)
            .head_template(
                "en-verb",
                "house (third-person singular simple present houses)",
            )
            .form("houses", ["present", "singular", "third-person"])
            .ipa("/haʊz/")
            .sense(sense(["To provide a place to live for."]).tags(["transitive"]))
            .sense(sense(["To keep or store inside something."]).tags(["transitive"]))
            .translation(translation("alojar").sense("provide a place to live"))
            .translation(translation("almacenar").sense("keep or store")),
    );

    // --- sing: a translation with no `word`, only a note and an alternative ------------------------
    v.push(
        en("sing", "verb")
            .head_template("en-verb", "sing (past tense sang, past participle sung)")
            .form("sang", ["past"])
            .form("sung", ["participle", "past"])
            .form("singing", ["participle", "present"])
            .ipa("/sɪŋ/")
            .sense(
                sense(["To make musical sounds with the voice."])
                    .example(example("They sing every morning.")),
            )
            .sense(sense(["To confess under questioning."]).tags(["slang"]))
            .translation(translation("cantar").sense("make musical sounds with the voice"))
            .translation(
                translation("entonar")
                    .sense("make musical sounds with the voice")
                    .note("a song"),
            )
            .translation(
                translation("cantar")
                    .sense("slang: to confess")
                    .tags(["slang"]),
            )
            .translation(
                translation("x")
                    .no_word()
                    .sense("make musical sounds with the voice")
                    .note("of a bird")
                    .alt("trinar"),
            )
            .antonym(related("hush").source("Thesaurus:sing")),
    );

    // --- run: forms, a roman field ---------------------------------------------------------------
    v.push(
        en("run", "verb")
            .head_template("en-verb", "run (third-person singular simple present runs)")
            .form("ran", ["past"])
            .form("run", ["participle", "past"])
            .form("running", ["participle", "present"])
            .form("runs", ["present", "singular", "third-person"])
            .ipa("/ɹʌn/")
            .sense(sense(["To move quickly on foot."]).synonyms(["sprint"]))
            .sense(sense(["To operate or function."]).raw_tags(["of a machine"]))
            .translation(translation("correr").sense("move quickly on foot"))
            .translation(
                translation("apeonar")
                    .sense("move quickly on foot")
                    .note("of a bird")
                    .roman("apeonar"),
            )
            .translation(translation("funcionar").sense("operate or function"))
            .synonym(related("gallop").source("Thesaurus:run"))
            .synonym(related("dash").source("Thesaurus:run")),
    );
    v.push(
        en("ran", "verb")
            .head_template("head", "ran")
            .sense(en_form_sense("simple past of", "run", ["past"])),
    );
    v.push(
        en("running", "verb")
            .head_template("head", "running")
            .sense(en_form_sense(
                "present participle of",
                "run",
                ["participle"],
            ))
            .sense(en_form_sense("gerund of", "run", ["gerund"])),
    );

    // --- bank: two etymologies of the same part of speech ---------------------------------------
    v.push(
        en("bank", "noun")
            .etymology(1)
            .head_template("en-noun", "bank (plural banks)")
            .form("banks", ["plural"])
            .ipa("/bæŋk/")
            .sense(sense(["An institution that keeps and lends money."]))
            .translation(
                translation("banco")
                    .sense("institution")
                    .tags(["masculine"]),
            )
            .translation(translation("banca").sense("institution").tags(["feminine"])),
    );
    v.push(
        en("bank", "noun")
            .etymology(2)
            .head_template("en-noun", "bank (plural banks)")
            .form("banks", ["plural"])
            .ipa("/bæŋk/")
            .sense(sense(["The sloping land beside a river."]))
            .translation(
                translation("orilla")
                    .sense("land beside a river")
                    .tags(["feminine"]),
            )
            .translation(
                translation("ribera")
                    .sense("land beside a river")
                    .tags(["feminine"]),
            ),
    );

    // --- nothing the importer keeps ----------------------------------------------------------------
    v.push(
        en("gizmo", "noun")
            .head_template("en-noun", "gizmo (plural gizmos)")
            .form("gizmos", ["plural"])
            .sense(sense(["A small device whose name one has forgotten."]).tags(["informal"])),
    );

    v.into_iter().map(EntryBuilder::build).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<'a>(c: &'a [Value], word: &str, pos: &str, etym: Option<&str>) -> &'a Value {
        c.iter()
            .find(|e| {
                e["word"] == word
                    && e["pos"] == pos
                    && etym.is_none_or(|n| e["etymology_number"] == n)
            })
            .unwrap_or_else(|| panic!("{word} {pos} missing"))
    }

    fn translations(e: &Value) -> Vec<(&str, Option<&str>)> {
        e["translations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["word"].as_str().unwrap_or(""), t["sense"].as_str()))
            .collect()
    }

    fn gloss_text(sense: &Value) -> String {
        sense["glosses"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }

    #[test]
    fn corpus_is_deterministic_and_english() {
        let c = english_corpus();
        assert_eq!(c, english_corpus());
        assert!(c.len() > 20);
        for e in &c {
            for k in [
                "word",
                "lang",
                "lang_code",
                "pos",
                "senses",
                "head_templates",
            ] {
                assert!(e.get(k).is_some(), "{} lacks {k}", e["word"]);
            }
            assert_eq!(e["lang_code"], "en");
            assert_eq!(e["lang"], "English");
        }
    }

    #[test]
    fn dog_translation_labels_are_hard_to_match() {
        let c = english_corpus();
        let dog = find(&c, "dog", "noun", Some("1"));
        let senses = dog["senses"].as_array().unwrap();
        assert!(senses.len() >= 5);
        assert!(
            senses[..2]
                .iter()
                .all(|s| s["glosses"].as_array().unwrap().len() == 2)
        );
        // "animal" belongs to the first sense but occurs only in the third one's gloss.
        let animal: Vec<usize> = (0..senses.len())
            .filter(|&i| gloss_text(&senses[i]).contains("animal"))
            .collect();
        assert_eq!(animal, [2]);
        // "male canine" shares only the word "male" with the second sense.
        let male: Vec<usize> = (0..senses.len())
            .filter(|&i| gloss_text(&senses[i]).contains("male"))
            .collect();
        assert_eq!(male, [1]);
        assert!(!gloss_text(&senses[1]).contains("canine"));
        let labels: Vec<&str> = translations(dog).iter().filter_map(|t| t.1).collect();
        assert_eq!(
            labels,
            [
                "animal",
                "animal",
                "male canine",
                "dreary, unattractive young woman",
                "morally reprehensible person — see also scoundrel"
            ]
        );
        // No label equals a whole gloss.
        for l in &labels {
            assert!(senses.iter().all(|s| gloss_text(s) != l.to_lowercase()));
        }
        // One label is a substring of its gloss, as in the real data.
        assert!(gloss_text(&senses[3]).contains("dreary, unattractive young woman"));
    }

    #[test]
    fn dog_verb_and_happy_labels_are_gloss_substrings() {
        let c = english_corpus();
        let dogv = find(&c, "dog", "verb", None);
        assert_eq!(
            translations(dogv),
            [("perseguir", Some("follow closely in order to seize"))]
        );
        assert!(gloss_text(&dogv["senses"][0]).contains("follow closely in order to seize"));
        let happy = find(&c, "happy", "adj", None);
        let by_label = |l: &str| {
            happy["senses"]
                .as_array()
                .unwrap()
                .iter()
                .position(|s| gloss_text(s).contains(l))
        };
        assert_eq!(by_label("pleasure and contentment"), Some(0));
        assert_eq!(by_label("good fortune"), Some(1));
        assert_eq!(by_label("willing to help"), Some(2));
        let labels: Vec<_> = translations(happy);
        assert!(labels.contains(&("feliz", Some("pleasure and contentment"))));
        assert!(labels.contains(&("afortunado", Some("good fortune"))));
        // Sense-level synonyms and the antonym, entry-level Thesaurus items with a sense label.
        assert_eq!(happy["senses"][0]["antonyms"], json!([{"word": "unhappy"}]));
        let syn = happy["synonyms"].as_array().unwrap();
        assert!(syn.iter().all(|s| s["word"].is_string()));
        assert!(
            syn.iter()
                .any(|s| s["source"] == "Thesaurus:happy" && s.get("sense").is_some())
        );
        assert!(
            syn.iter()
                .any(|s| s.get("source").is_none() && s.get("sense").is_some())
        );
    }

    #[test]
    fn happy_noun_and_glad_have_no_wiktionary_data() {
        let c = english_corpus();
        for (w, p) in [("happy", "noun"), ("glad", "adj"), ("gizmo", "noun")] {
            let e = find(&c, w, p, None);
            for k in ["translations", "synonyms", "antonyms"] {
                assert!(e.get(k).is_none(), "{w} {k}");
            }
        }
        assert!(
            find(&c, "sale", "noun", Some("2"))
                .get("translations")
                .is_none()
        );
    }

    #[test]
    fn corpus_covers_the_quirks() {
        let c = english_corpus();
        for (w, p) in [
            ("red", "adj"),
            ("red", "noun"),
            ("once", "adv"),
            ("once", "conj"),
            ("sale", "noun"),
            ("house", "noun"),
            ("house", "verb"),
            ("sing", "verb"),
            ("run", "verb"),
            ("bank", "noun"),
        ] {
            find(&c, w, p, None);
        }
        // Form-only entries, with `form_of` pointing at an English lemma.
        for (w, lemma) in [("ran", "run"), ("running", "run"), ("dogs", "dog")] {
            let e = find(&c, w, if w == "dogs" { "noun" } else { "verb" }, None);
            assert_eq!(e["senses"][0]["form_of"][0]["word"], lemma);
            assert!(c.iter().any(|x| x["word"] == lemma));
        }
        // Multiple etymologies, a duplicate word/pos/etymology.
        find(&c, "bank", "noun", Some("1"));
        find(&c, "bank", "noun", Some("2"));
        let houses: Vec<_> = c
            .iter()
            .filter(|e| e["word"] == "house" && e["pos"] == "noun")
            .collect();
        assert_eq!(houses.len(), 2);
        assert_eq!(houses[0]["etymology_number"], houses[1]["etymology_number"]);
        assert_ne!(houses[0]["senses"], houses[1]["senses"]);
        // Translations without a `sense`, without a `word`, with tags; sense-level translations.
        let all: Vec<&Value> = c
            .iter()
            .filter_map(|e| e["translations"].as_array())
            .flatten()
            .collect();
        assert!(all.iter().any(|t| t.get("sense").is_none()));
        assert!(
            all.iter()
                .any(|t| t.get("word").is_none() && t.get("note").is_some())
        );
        assert!(all.iter().any(|t| t["tags"] == json!(["masculine"])));
        assert!(all.iter().any(|t| t["tags"] == json!(["feminine"])));
        assert!(
            all.iter()
                .all(|t| t["code"] == "es" && t["lang_code"] == "es")
        );
        assert!(c.iter().any(|e| {
            e["senses"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s.get("translations").is_some())
        }));
        // Unknown fields at entry, sense, translation and synonym level.
        let dog = find(&c, "dog", "noun", Some("1"));
        assert!(dog.get("x_unknown_entry").is_some());
        assert!(dog["senses"][0].get("x_unknown_sense").is_some());
        assert!(
            dog["translations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.get("x_unknown_translation").is_some())
        );
        assert!(
            dog["synonyms"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t.get("x_unknown_synonym").is_some())
        );
        // Spanish translations sit inside English lines: a nested `lang_code` of "es".
        assert!(to_line_contains_nested_es(dog));
    }

    fn to_line_contains_nested_es(e: &Value) -> bool {
        let line = super::super::to_line(e);
        line.contains("\"lang_code\":\"es\"") && e["lang_code"] == "en"
    }
}
