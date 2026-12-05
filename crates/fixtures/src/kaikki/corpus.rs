//! The curated Spanish corpus and the noise lines. All text is invented. The English corpus is
//! in `english.rs`.

use serde_json::{Value, json};

use super::{EntryBuilder, empty_sense, entry, example, form_sense, sense, to_line};

fn es(word: &str, pos: &str) -> EntryBuilder {
    entry("es", word, pos)
}

const NO_TAGS: [&str; 0] = [];

/// A deterministic corpus of Spanish entries (see the list below), in a fixed order.
///
/// Lemmas with full `forms` arrays (including the junk rows): `ir`, `ser` (verb and noun),
/// `cantar` (verb and noun), `casa` (noun, etymology 1), `casar`, `niño`, `canción`, `año`,
/// `ano`, `perro`, `hablar`, `rojo`, `hola`, `pingüino`, `canto`, `mayo`.
///
/// Form-only entries: `fui` and `fue` (two senses each: `ir` and `ser`), `hablo`, `cantamos`
/// (two senses, same lemma), `cantó`, `canto` (verb form, besides the noun), `canciones`,
/// `anos`, `años`, `casa` (etymology 2, verb form of `casar`), `banco` (etymology 2).
///
/// Others: `alt_of` entries `may` and `asconder` (`cancion` is a misspelling alt_of `canción`);
/// mixed entries `abdominales` and `os`; `banco` with etymology 1 and 2; `once` as numeral
/// (etymology 1) and noun (etymology 2); `angular` and `seco` (no-gloss senses); `fantasma`
/// (no `senses` key); `llama` twice (same word/pos/etymology, different senses); `perro`
/// carries unknown fields at entry, sense and example level (`x_unknown_*`).
///
/// Words spelled the same as English ones: `once` (above), `red` (noun, "net"; English `red` is
/// a colour), and `sale` (form of the verb `salir`, which has its own lemma entry; English
/// `sale` is a noun).
pub fn spanish_corpus() -> Vec<Value> {
    let mut v: Vec<EntryBuilder> = Vec::new();

    // --- ir ---------------------------------------------------------------------------------
    v.push(
        es("ir", "verb")
            .etymology_text("Inherited from an older Latin verb meaning to go.")
            .head_template(
                "es-verb",
                "ir (first-person singular present voy, first-person singular preterite fui)",
            )
            .form("voy", ["first-person", "present", "singular"])
            .form("fui", ["first-person", "preterite", "singular"])
            .form("ido", ["participle", "past"])
            .junk_forms()
            .sense(
                sense(["to go (away from the speaker)"])
                    .raw_gloss("(intransitive) to go (away from the speaker)")
                    .tags(["intransitive"])
                    .example(
                        example("Nos gusta ir al cine.").english("We like going to the cinema."),
                    ),
            )
            .sense(
                sense([
                    "to be going to (followed by a and an infinitive)",
                    "used to express the near future",
                ])
                .tags(["auxiliary"])
                .example(example("Voy a leer un rato.").english("I am going to read for a while.")),
            )
            .sense(
                sense(["to fit; to suit"])
                    .tags(["reflexive"])
                    .qualifier("clothing"),
            )
            .ipa("/iɾ/")
            .ipa("[iɾ]")
            .rhymes("-iɾ")
            .field(
                "inflection_templates",
                json!([{"args": {"nocomb": "1"}, "name": "es-conj"}]),
            )
            .field("derived", json!([{"word": "ir y venir"}, {"word": "irse"}]))
            .field("related", json!([{"word": "ida"}, {"word": "yendo"}])),
    );

    // --- ser (verb + noun, no etymology numbers, same etymology text) -------------------------
    v.push(
        es("ser", "verb")
            .etymology_text("Merger of two older Latin verbs meaning to be and to sit.")
            .head_template("es-verb", "ser (first-person singular present soy)")
            .form("soy", ["first-person", "present", "singular"])
            .form("fui", ["first-person", "preterite", "singular"])
            .form("sido", ["participle", "past"])
            .junk_forms()
            .sense(
                sense(["to be (an essential or permanent quality)"])
                    .example(example("Errar es humano.").english("To err is human.")),
            )
            .sense(sense(["to be (to take place)"]).tags(["impersonal"]))
            .sense(sense([
                "to be (passive auxiliary)",
                "used with a past participle",
            ]))
            .ipa("/ˈseɾ/")
            .ipa("[ˈseɾ]")
            .rhymes("-eɾ"),
    );
    v.push(
        es("ser", "noun")
            .etymology_text("Merger of two older Latin verbs meaning to be and to sit.")
            .head_template("es-noun", "ser m (plural seres)")
            .form("seres", ["plural"])
            .sense(
                sense(["a being; organism"])
                    .tags(["masculine"])
                    .synonyms(["organismo"]),
            )
            .sense(
                sense(["nature; essence"])
                    .tags(["masculine"])
                    .synonyms(["esencia", "naturaleza"]),
            )
            .ipa("/ˈseɾ/")
            .ipa("[ˈseɾ]"),
    );

    // --- cantar (verb + noun) ---------------------------------------------------------------
    v.push(
        es("cantar", "verb")
            .etymology_text("Inherited from a Latin frequentative of a verb meaning to sing.")
            .head_template("es-verb", "cantar (first-person singular present canto)")
            .form("canto", ["first-person", "present", "singular"])
            .form("canté", ["first-person", "preterite", "singular"])
            .form("cantado", ["participle", "past"])
            .junk_forms()
            .sense(
                sense(["to sing"])
                    .raw_gloss("(transitive, intransitive) to sing")
                    .tags(["intransitive", "transitive"])
                    .example(
                        example("Voy a cantarme una canción.")
                            .english("I am going to sing myself a song."),
                    )
                    .example(example("Ella canta en el coro.")),
            )
            .sense(sense(["to confess under pressure"]).tags(["colloquial"]))
            .ipa("/kanˈtaɾ/")
            .ipa("[kãn̪ˈt̪aɾ]")
            .rhymes("-aɾ")
            .field(
                "inflection_templates",
                json!([{"args": {"nocomb": "1"}, "name": "es-conj"}]),
            ),
    );
    v.push(
        es("cantar", "noun")
            .etymology_text("Inherited from a Latin frequentative of a verb meaning to sing.")
            .head_template("es-noun", "cantar m (plural cantares)")
            .form("cantares", ["plural"])
            .sense(sense(["a traditional sung poem"]).tags(["masculine"]))
            .ipa("/kanˈtaɾ/"),
    );

    // --- casa (etymology 1 noun, etymology 2 verb form of casar) + casar -----------------------
    v.push(
        es("casa", "noun")
            .etymology(1)
            .etymology_text("From a Latin word for a small rustic dwelling.")
            .head_template("es-noun", "casa f (plural casas)")
            .form("casas", ["plural"])
            .junk_forms()
            .sense(sense(["house"]).tags(["feminine"]).synonyms(["hogar", "vivienda"]))
            .sense(
                sense(["home", "household"])
                    .tags(["feminine"])
                    .example(example("Bienvenidos a casa.").english("Welcome home.")),
            )
            .ipa("/ˈkasa/")
            .ipa("[ˈka.sa]")
            .rhymes("-asa")
            .homophone("(seseo merger) caza")
            .field("derived", json!([{"word": "casita"}, {"word": "casero"}]))
            .field(
                "descendants",
                json!([{"lang": "English", "lang_code": "en", "raw_tags": ["borrowed"], "word": "casa"}]),
            )
            .field("wikipedia", json!(["Casa"])),
    );
    v.push(
        es("casa", "verb")
            .etymology(2)
            .etymology_text("See the etymology of the corresponding lemma form.")
            .head_template("head", "casa")
            .sense(
                sense([
                    "inflection of casar:",
                    "third-person singular present indicative",
                ])
                .form_of("casar")
                .tags(["indicative", "present", "singular"]),
            )
            .sense(
                sense(["inflection of casar:", "second-person singular imperative"])
                    .form_of("casar")
                    .tags(["imperative", "second-person", "singular"]),
            )
            .ipa("/ˈkasa/")
            .ipa("[ˈka.sa]"),
    );
    v.push(
        es("casar", "verb")
            .form("caso", ["first-person", "present", "singular"])
            .form("casé", ["first-person", "preterite", "singular"])
            .form("casado", ["participle", "past"])
            .junk_forms()
            .sense(sense(["to marry (officiate a wedding)"]).tags(["transitive"]))
            .sense(sense(["to get married"]).tags(["reflexive"]))
            .ipa("/kaˈsaɾ/"),
    );

    // --- niño, canción, año/ano, accent and folding cases -------------------------------------
    v.push(
        es("niño", "noun")
            .etymology_text("From an older Spanish word, of uncertain origin.")
            .head_template("es-noun", "niño m (plural niños, feminine niña)")
            .form("niños", ["plural"])
            .form("niña", ["feminine"])
            .form("niñas", ["feminine", "plural"])
            .form("niñito", ["diminutive"])
            .form("-", NO_TAGS)
            .junk_forms()
            .sense(
                sense(["child; boy"])
                    .tags(["masculine"])
                    .synonyms(["chico", "chaval"])
                    .antonyms(["adulto"])
                    .example(
                        example("Un niño no puede decidir eso solo.")
                            .quotation("2024, Example Author, Example Newspaper, page 3:"),
                    ),
            )
            .sense(sense(["kid (young person)"]).tags(["masculine"]).qualifier("figurative"))
            .ipa("/ˈniɲo/")
            .ipa("[ˈni.ɲo]")
            .rhymes("-iɲo")
            .field(
                "synonyms",
                json!([{"source": "Thesaurus:niño", "word": "crío"}, {"source": "Thesaurus:niño", "tags": ["Chile", "colloquial"], "word": "cabro"}]),
            ),
    );
    v.push(
        es("canción", "noun")
            .etymology_text("Semi-learned borrowing from a Latin word for singing.")
            .head_template("es-noun", "canción f (plural canciones)")
            .form("canciones", ["plural"])
            .junk_forms()
            .sense(sense(["song"]).tags(["feminine"]))
            .sense(
                sense(["poem set to music"])
                    .tags(["feminine"])
                    .raw_gloss("(music) poem set to music"),
            )
            .ipa("/kanˈθjon/")
            .ipa("[kãn̟ˈθjõn]")
            .ipa("/kanˈsjon/")
            .ipa("[kãnˈsjõn]"),
    );
    v.push(
        es("canciones", "noun")
            .head_template("head", "canciones")
            .sense(form_sense("plural of", "canción", ["feminine", "plural"]))
            .ipa("/kanˈθjones/"),
    );
    v.push(
        es("cancion", "noun")
            .head_template("head", "cancion")
            .sense(
                sense(["misspelling of canción"])
                    .alt_of("canción")
                    .tags(["misspelling"]),
            ),
    );
    v.push(
        es("año", "noun")
            .etymology_text("From a Latin word for year.")
            .head_template("es-noun", "año m (plural años)")
            .form("años", ["plural"])
            .junk_forms()
            .sense(
                sense(["year (period of 365 days)"])
                    .tags(["masculine"])
                    .example(
                        example("el año pasado")
                            .english("last year")
                            .tags(["collocation"]),
                    )
                    .example(
                        example("el año que viene")
                            .english("next year")
                            .tags(["collocation"]),
                    ),
            )
            .sense(
                sense(["year (of age)"])
                    .tags(["masculine", "plural-normally"])
                    .example(example("Tiene diez años.").english("He is ten years old.")),
            )
            .ipa("/ˈaɲo/")
            .ipa("[ˈa.ɲo]")
            .rhymes("-aɲo"),
    );
    v.push(
        es("años", "noun")
            .head_template("head", "años")
            .sense(form_sense("plural of", "año", ["masculine", "plural"]))
            .ipa("/ˈaɲos/"),
    );
    v.push(
        es("ano", "noun")
            .etymology_text("From a Latin word for a ring.")
            .head_template("es-noun", "ano m (plural anos)")
            .form("anos", ["plural"])
            .sense(
                sense(["anus"])
                    .tags(["masculine"])
                    .synonyms(["ojete"])
                    .example(example("Le duele el ano.").english("His anus hurts.")),
            )
            .ipa("/ˈano/")
            .ipa("[ˈa.no]")
            .rhymes("-ano"),
    );
    v.push(
        es("anos", "noun")
            .head_template("head", "anos")
            .sense(form_sense("plural of", "ano", ["masculine", "plural"])),
    );
    v.push(
        es("pingüino", "noun")
            .head_template("es-noun", "pingüino m (plural pingüinos)")
            .form("pingüinos", ["plural"])
            .sense(sense(["penguin"]).tags(["masculine"]))
            .ipa("/piŋˈɡwino/"),
    );
    v.push(
        es("canto", "noun")
            .etymology(1)
            .head_template("es-noun", "canto m (plural cantos)")
            .form("cantos", ["plural"])
            .sense(sense(["song; singing"]).tags(["masculine"]))
            .sense(sense(["edge; side"]).tags(["masculine"]))
            .ipa("/ˈkanto/"),
    );
    v.push(
        es("canto", "verb")
            .etymology(2)
            .head_template("head", "canto")
            .sense(form_sense(
                "first-person singular present indicative of",
                "cantar",
                ["indicative", "present", "first-person", "singular"],
            ))
            .ipa("/ˈkanto/"),
    );
    v.push(
        es("cantó", "verb")
            .head_template("head", "cantó")
            .sense(form_sense(
                "third-person singular preterite indicative of",
                "cantar",
                ["indicative", "preterite", "third-person", "singular"],
            )),
    );

    // --- form-only entries -------------------------------------------------------------------
    v.push(
        es("fui", "verb")
            .head_template("head", "fui")
            .form("fuí", ["alternative"])
            .sense(form_sense(
                "first-person singular preterite indicative of",
                "ir",
                ["first-person", "indicative", "preterite"],
            ))
            .sense(form_sense(
                "first-person singular preterite indicative of",
                "ser",
                ["first-person", "indicative", "preterite"],
            ))
            .ipa("/ˈfwi/")
            .ipa("[ˈfwi]")
            .rhymes("-i"),
    );
    v.push(
        es("fue", "verb")
            .head_template("head", "fue")
            .form("fué", ["alternative"])
            .sense(form_sense(
                "third-person singular preterite indicative of",
                "ir",
                ["indicative", "preterite", "singular"],
            ))
            .sense(form_sense(
                "third-person singular preterite indicative of",
                "ser",
                ["indicative", "preterite", "singular"],
            ))
            .ipa("/ˈfwe/")
            .ipa("[ˈfwe]")
            .rhymes("-e")
            .field("derived", json!([{"word": "fuera"}])),
    );
    v.push(
        es("hablar", "verb")
            .head_template("es-verb", "hablar (first-person singular present hablo)")
            .form("hablo", ["first-person", "present", "singular"])
            .form("hablé", ["first-person", "preterite", "singular"])
            .form("hablado", ["participle", "past"])
            .junk_forms()
            .sense(sense(["to speak; to talk"]).tags(["intransitive", "transitive"]))
            .ipa("/aˈβlaɾ/"),
    );
    v.push(
        es("hablo", "verb")
            .head_template("head", "hablo")
            .sense(form_sense(
                "first-person singular present indicative of",
                "hablar",
                ["first-person", "indicative", "present"],
            ))
            .ipa("/ˈablo/")
            .ipa("[ˈa.β̞lo]")
            .rhymes("-ablo"),
    );
    v.push(
        es("cantamos", "verb")
            .head_template("head", "cantamos")
            .sense(form_sense(
                "first-person plural present indicative of",
                "cantar",
                ["first-person", "indicative", "plural", "present"],
            ))
            .sense(form_sense(
                "first-person plural preterite indicative of",
                "cantar",
                ["first-person", "indicative", "plural", "preterite"],
            )),
    );

    // --- alt_of ------------------------------------------------------------------------------
    v.push(
        es("may", "noun").head_template("head", "may").sense(
            sense(["abbreviation of mayo"])
                .alt_of_extra("mayo", "abbreviation of mayo (“May”)")
                .tags(["abbreviation", "masculine"]),
        ),
    );
    v.push(
        es("asconder", "verb")
            .etymology_text("Obsolete spelling.")
            .head_template("es-verb", "asconder")
            .form("ascondo", ["first-person", "present", "singular"])
            .junk_forms()
            .sense(
                sense(["obsolete form of esconder"])
                    .alt_of("esconder")
                    .tags(["obsolete"]),
            )
            .ipa("/askonˈdeɾ/"),
    );
    v.push(
        es("mayo", "noun")
            .head_template("es-noun", "mayo m (plural mayos)")
            .form("mayos", ["plural"])
            .sense(sense(["May"]).tags(["masculine"]))
            .ipa("/ˈmaʝo/"),
    );

    // --- mixed entries (form_of senses next to real ones) -----------------------------------------
    v.push(
        es("abdominales", "noun")
            .head_template("es-noun", "abdominales m pl (plural only)")
            .sense(
                sense(["series of abdominal exercises"])
                    .raw_gloss("(sports) series of abdominal exercises")
                    .tags(["masculine", "plural", "plural-only"])
                    .topics(["hobbies", "sports"]),
            )
            .sense(form_sense(
                "plural of",
                "abdominal",
                ["masculine", "plural", "plural-only"],
            ))
            .ipa("/abdomiˈnales/"),
    );
    v.push(
        es("os", "pron")
            .etymology(2)
            .head_template("head", "os")
            .sense(
                sense(["dative of vosotros: to you, for you"])
                    .form_of_extra("vosotros", "to you, for you")
                    .tags(["dative"]),
            )
            .sense(
                sense(["accusative of vosotros: you"])
                    .form_of_extra("vosotros", "you")
                    .tags(["accusative"]),
            )
            .sense(
                sense(["yourselves"])
                    .tags(["reflexive"])
                    .example(example("Os veo mañana.").english("I will see you tomorrow.")),
            ),
    );

    // --- multiple etymologies: banco 1 (noun) and 2 (verb form), once 1 (num) and 2 (noun) ----
    v.push(
        es("banco", "noun")
            .etymology(1)
            .etymology_text("From a Germanic word for a bench.")
            .head_template("es-noun", "banco m (plural bancos)")
            .form("bancos", ["plural"])
            .sense(sense(["bank (financial institution)"]).tags(["masculine"]))
            .sense(sense(["bench"]).tags(["masculine"]).synonyms(["escaño"]))
            .sense(sense(["shoal; school of fish"]).tags(["masculine"]))
            .ipa("/ˈbanko/")
            .ipa("[ˈbãŋ.ko]"),
    );
    v.push(
        es("banco", "verb")
            .etymology(2)
            .head_template("head", "banco")
            .sense(form_sense(
                "first-person singular present indicative of",
                "bancar",
                ["first-person", "indicative", "present"],
            ))
            .ipa("/ˈbanko/")
            .ipa("[ˈbãŋ.ko]"),
    );
    v.push(
        es("once", "num")
            .etymology(1)
            .etymology_text("Inherited from an older form meaning eleven.")
            .head_template("head", "once")
            .form("onze", ["alternative", "obsolete"])
            .sense(sense(["eleven"]))
            .ipa("/ˈonθe/")
            .ipa("[ˈõn̟.θe]")
            .ipa("/ˈonse/")
            .ipa("[ˈõn.se]"),
    );
    v.push(
        es("once", "noun")
            .etymology(2)
            .etymology_text("Snacks were typically taken at eleven in the morning.")
            .head_template("es-noun", "once f pl (plural only)")
            .form("onze", ["alternative", "obsolete"])
            .sense(
                sense(["elevenses; afternoon snack"])
                    .raw_gloss("(Latin America) elevenses; afternoon snack")
                    .tags(["Latin-America", "feminine", "plural", "plural-only"])
                    .example(
                        example("tomar las once")
                            .english("to have elevenses")
                            .tags(["collocation"]),
                    ),
            )
            .ipa("/ˈonθe/")
            .ipa("[ˈõn̟.θe]"),
    );

    // --- no glosses / no senses key / missing sounds ---------------------------------------------
    v.push(
        es("angular", "verb")
            .etymology(2)
            .head_template("es-verb", "angular")
            .form("angulo", ["first-person", "present", "singular"])
            .junk_forms()
            .sense(empty_sense("(transitive)").tags(["transitive"]))
            .ipa("/anɡuˈlaɾ/"),
    );
    v.push(
        es("seco", "noun")
            .etymology(1)
            .head_template("es-noun", "seco m (plural secos)")
            .form("secos", ["plural"])
            .sense(
                empty_sense("(ropemaking)")
                    .tags(["masculine"])
                    .topics(["crafts"])
                    .example(
                        example("Un nuevo paso del seco por la cuerda.")
                            .quotation("1996, Example Book, page 12:"),
                    ),
            )
            .sense(sense(["dry land"]).tags(["masculine"])),
    );
    v.push(
        es("fantasma", "noun")
            .head_template("es-noun", "fantasma m (plural fantasmas)")
            .form("fantasmas", ["plural"])
            .without("senses"),
    );

    // --- duplicate entry: same word / pos / etymology twice, different senses ----------------------
    v.push(
        es("llama", "noun")
            .etymology(1)
            .head_template("es-noun", "llama f (plural llamas)")
            .form("llamas", ["plural"])
            .sense(sense(["flame"]).tags(["feminine"]))
            .ipa("/ˈʎama/"),
    );
    v.push(
        es("llama", "noun")
            .etymology(1)
            .head_template("es-noun", "llama f (plural llamas)")
            .form("llamas", ["plural"])
            .sense(sense(["llama (South American animal)"]).tags(["feminine"]))
            .ipa("/ˈʎama/"),
    );

    // --- unknown extra fields at entry, sense and example level (must be ignored) -------------------
    v.push(
        es("perro", "noun")
            .etymology_text("Of uncertain origin.")
            .head_template("es-noun", "perro m (plural perros, feminine perra)")
            .form("perros", ["plural"])
            .form("perra", ["feminine"])
            .junk_forms()
            .sense(
                sense(["dog; hound"])
                    .tags(["masculine"])
                    .synonyms(["can"])
                    .field("x_unknown_sense", json!({"nested": [1, 2, {"deep": null}]}))
                    .example(
                        example("El perro ladra.")
                            .english("The dog barks.")
                            .field("x_unknown_example", json!(["a", 1, true])),
                    ),
            )
            .sense(
                sense(["scoundrel"])
                    .tags(["colloquial", "masculine"])
                    .qualifier("figurative"),
            )
            .ipa("/ˈpero/")
            .ipa("[ˈpe.ɾo]")
            .field("x_unknown_entry", json!({"anything": ["goes", 42]}))
            .field("x_unknown_scalar", json!("ignored")),
    );

    // --- spelled like English words: red (net), sale (form of salir) ------------------------------
    v.push(
        es("red", "noun")
            .etymology_text("Inherited from a Latin word for a net.")
            .head_template("es-noun", "red f (plural redes)")
            .form("redes", ["plural"])
            .junk_forms()
            .sense(
                sense(["net (mesh of cords used for catching)"])
                    .tags(["feminine"])
                    .example(
                        example("Los pescadores echaron la red.")
                            .english("The fishermen cast the net."),
                    ),
            )
            .sense(sense(["network"]).tags(["feminine"]))
            .ipa("/ˈre(ð)/")
            .ipa("[ˈre̞ð]"),
    );
    v.push(
        es("salir", "verb")
            .head_template("es-verb", "salir (first-person singular present salgo)")
            .form(
                "salgo",
                ["first-person", "indicative", "present", "singular"],
            )
            .form(
                "sale",
                ["indicative", "present", "singular", "third-person"],
            )
            .form(
                "salió",
                ["indicative", "preterite", "singular", "third-person"],
            )
            .junk_forms()
            .sense(sense(["to go out; to leave"]).tags(["intransitive"]))
            .sense(sense(["to come out"]).tags(["intransitive"]))
            .ipa("/saˈliɾ/"),
    );
    v.push(
        es("sale", "verb")
            .head_template("head", "sale")
            .sense(form_sense(
                "third-person singular present indicative of",
                "salir",
                ["indicative", "present", "singular", "third-person"],
            ))
            .ipa("/ˈsale/"),
    );

    // --- other lemmas for gloss lookups --------------------------------------------------------------
    v.push(
        es("rojo", "adj")
            .head_template(
                "es-adj",
                "rojo (feminine roja, masculine plural rojos, feminine plural rojas)",
            )
            .form("roja", ["feminine"])
            .form("rojos", ["masculine", "plural"])
            .form("rojas", ["feminine", "plural"])
            .junk_forms()
            .sense(
                sense(["red (colour)"])
                    .example(example("Una manzana roja.").english("A red apple.")),
            )
            .sense(sense(["left-wing"]).tags(["politics"]))
            .ipa("/ˈroxo/"),
    );
    v.push(es("hola", "intj").head_template("head", "hola").sense(
        sense(["hello"]).example(example("¡Hola, amigos!").translation_only("Hello, friends!")),
    ));

    v.into_iter().map(EntryBuilder::build).collect()
}

/// Lines the importer must skip or count, in this order:
///
/// 1. a malformed JSON line (truncated; contains `"lang_code":"es"`)
/// 2. an empty line
/// 3. a French entry (`"lang_code":"fr"`)
///
/// English entries are not noise: see [`english_corpus`](super::english_corpus). Their Spanish
/// `translations` carry a nested `"lang_code":"es"`, which must not make the importer take an
/// English line for a Spanish one.
pub fn noise_lines() -> Vec<String> {
    let fr = entry("fr", "maison", "noun")
        .sense(sense(["house"]).tags(["feminine"]))
        .build();
    vec![
        r#"{"word":"casa","lang_code":"es","pos":"noun","senses":[{"glosses":["unterminated"#
            .to_owned(),
        String::new(),
        to_line(&fr),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn find<'a>(c: &'a [Value], word: &str, etym: Option<&str>) -> &'a Value {
        c.iter()
            .find(|e| e["word"] == word && etym.is_none_or(|n| e["etymology_number"] == n))
            .unwrap_or_else(|| panic!("{word} missing"))
    }

    #[test]
    fn corpus_is_deterministic_and_has_always_present_keys() {
        let c = spanish_corpus();
        assert_eq!(c, spanish_corpus());
        assert!(c.len() > 40);
        for e in &c {
            let obj = e.as_object().unwrap();
            for k in ["word", "lang", "lang_code", "pos", "head_templates"] {
                assert!(obj.contains_key(k), "{} lacks {k}", e["word"]);
            }
            assert_eq!(e["lang_code"], "es");
            assert_eq!(e["lang"], "Spanish");
            if e["word"] != "fantasma" {
                assert!(obj["senses"].is_array(), "{} lacks senses", e["word"]);
            }
        }
        assert!(find(&c, "fantasma", None).get("senses").is_none());
    }

    #[test]
    fn fui_has_two_form_of_senses() {
        let c = spanish_corpus();
        let fui = find(&c, "fui", None);
        let targets: Vec<_> = fui["senses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["form_of"][0]["word"].as_str().unwrap())
            .collect();
        assert_eq!(targets, ["ir", "ser"]);
    }

    #[test]
    fn corpus_covers_the_spec_cases() {
        let c = spanish_corpus();
        let words: BTreeSet<&str> = c.iter().map(|e| e["word"].as_str().unwrap()).collect();
        for w in [
            "ir",
            "ser",
            "cantar",
            "casa",
            "niño",
            "canción",
            "fui",
            "fue",
            "hablo",
            "cantamos",
            "canciones",
            "año",
            "ano",
            "cancion",
            "once",
            "banco",
            "perro",
        ] {
            assert!(words.contains(w), "{w}");
        }
        // alt_of, mixed, multiple etymologies
        assert!(c.iter().any(|e| e["senses"][0].get("alt_of").is_some()));
        let mixed = find(&c, "abdominales", None);
        let s = mixed["senses"].as_array().unwrap();
        assert!(s.iter().any(|x| x.get("form_of").is_some()));
        assert!(s.iter().any(|x| x.get("form_of").is_none()));
        find(&c, "banco", Some("1"));
        find(&c, "banco", Some("2"));
        // no-gloss sense, subsense, junk forms with each tag, empty-tag form
        assert!(c.iter().any(|e| {
            e["senses"]
                .as_array()
                .is_some_and(|s| s.iter().any(|x| x.get("glosses").is_none()))
        }));
        assert!(c.iter().any(|e| e["senses"].as_array().is_some_and(|s| {
            s.iter()
                .any(|x| x["glosses"].as_array().is_some_and(|g| g.len() == 2))
        })));
        let tags: BTreeSet<String> = c
            .iter()
            .flat_map(|e| e["forms"].as_array().into_iter().flatten())
            .flat_map(|f| f["tags"].as_array().unwrap().iter())
            .map(|t| t.as_str().unwrap().to_owned())
            .collect();
        for t in ["table-tags", "inflection-template", "class"] {
            assert!(tags.contains(t), "{t}");
        }
        assert!(c.iter().any(|e| {
            e["forms"]
                .as_array()
                .is_some_and(|f| f.iter().any(|x| x["tags"].as_array().unwrap().is_empty()))
        }));
        // missing sounds; duplicate word/pos/etymology; examples with and without english
        assert!(c.iter().any(|e| e.get("sounds").is_none()));
        let llama: Vec<_> = c.iter().filter(|e| e["word"] == "llama").collect();
        assert_eq!(llama.len(), 2);
        assert_eq!(llama[0]["pos"], llama[1]["pos"]);
        assert_eq!(llama[0]["etymology_number"], llama[1]["etymology_number"]);
        assert_ne!(llama[0]["senses"], llama[1]["senses"]);
        let examples: Vec<&Value> = c
            .iter()
            .flat_map(|e| e["senses"].as_array().into_iter().flatten())
            .flat_map(|s| s["examples"].as_array().into_iter().flatten())
            .collect();
        assert!(examples.iter().any(|x| x.get("english").is_some()));
        assert!(examples.iter().any(|x| x.get("english").is_none()));
        // unknown fields at all three levels
        let perro = find(&c, "perro", None);
        assert!(perro.get("x_unknown_entry").is_some());
        assert!(perro["senses"][0].get("x_unknown_sense").is_some());
        assert!(
            perro["senses"][0]["examples"][0]
                .get("x_unknown_example")
                .is_some()
        );
        // glosses for the reverse index
        let glosses: BTreeSet<&str> = c
            .iter()
            .flat_map(|e| e["senses"].as_array().into_iter().flatten())
            .flat_map(|s| s["glosses"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .collect();
        for g in [
            "house",
            "to sing",
            "dog; hound",
            "year (period of 365 days)",
            "anus",
        ] {
            assert!(glosses.contains(g), "{g}");
        }
    }

    #[test]
    fn noise_includes_each_case() {
        let n = noise_lines();
        assert_eq!(n.len(), 3);
        assert!(n.iter().any(|l| l.is_empty()));
        assert!(
            n.iter()
                .any(|l| !l.is_empty() && serde_json::from_str::<Value>(l).is_err())
        );
        let parsed: Vec<Value> = n
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["lang_code"], "fr");
        // English entries are corpus entries now, not noise.
        assert!(n.iter().all(|l| !l.contains("\"lang_code\":\"en\"")));
    }

    #[test]
    fn same_spelling_words_exist_in_both_languages() {
        let c = spanish_corpus();
        let red = find(&c, "red", None);
        let glosses: Vec<&str> = red["senses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["glosses"][0].as_str().unwrap())
            .collect();
        assert!(glosses[0].starts_with("net"));
        assert!(glosses.contains(&"network"));
        let sale = find(&c, "sale", None);
        assert_eq!(sale["senses"][0]["form_of"][0]["word"], "salir");
        let salir = find(&c, "salir", None);
        assert!(
            salir["forms"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["form"] == "sale")
        );
        find(&c, "once", Some("1"));
        find(&c, "once", Some("2"));
    }
}
