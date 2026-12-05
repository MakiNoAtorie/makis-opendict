//! Pseudo-random Spanish entries with roughly the real data's distribution.

use serde_json::Value;

use super::{EntryBuilder, SenseBuilder, entry, example, form_sense, sense};

/// splitmix64: tiny, fast, good enough for fixtures.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// True with probability `permille / 1000`.
    fn chance(&mut self, permille: u64) -> bool {
        self.next() % 1000 < permille
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const ONSETS: [&str; 20] = [
    "b", "c", "d", "f", "g", "l", "m", "n", "p", "r", "s", "t", "v", "ñ", "ch", "ll", "qu", "br",
    "tr", "gr",
];
const VOWELS: [&str; 5] = ["a", "e", "i", "o", "u"];
const ACCENTED: [&str; 6] = ["á", "é", "í", "ó", "ú", "ü"];

const NOUN_GLOSSES: [&str; 24] = [
    "house", "table", "river", "stone", "garden", "bridge", "song", "year", "dog", "bread",
    "window", "road", "mirror", "cloud", "island", "story", "market", "forest", "winter", "needle",
    "anus", "bench", "child", "ladder",
];
const VERB_GLOSSES: [&str; 16] = [
    "sing", "walk", "carry", "break", "open", "fold", "borrow", "climb", "cook", "wash", "listen",
    "throw", "weave", "count", "dig", "shout",
];
const ADJ_GLOSSES: [&str; 8] = [
    "red", "narrow", "quiet", "heavy", "sharp", "clean", "empty", "bright",
];
const QUALIFIERS: [&str; 6] = [
    "period of time",
    "of a person",
    "in a figurative sense",
    "of an object",
    "in cooking",
    "in music",
];
const EXAMPLE_TEXTS: [&str; 6] = [
    "Todos lo vieron ayer.",
    "Siempre llegamos tarde.",
    "No sé qué decir.",
    "Hace mucho frío hoy.",
    "Ella no quiso venir.",
    "Vamos a empezar ahora.",
];
const EXAMPLE_ENGLISH: [&str; 6] = [
    "Everyone saw it yesterday.",
    "We always arrive late.",
    "I don't know what to say.",
    "It is very cold today.",
    "She did not want to come.",
    "We are going to start now.",
];

/// (description, tags) for verb forms.
const VERB_FORMS: [(&str, &[&str], &str); 6] = [
    (
        "first-person singular present indicative of",
        &["first-person", "indicative", "present"],
        "o",
    ),
    (
        "second-person singular present indicative of",
        &["indicative", "present", "second-person", "singular"],
        "as",
    ),
    (
        "third-person singular present indicative of",
        &["indicative", "present", "singular", "third-person"],
        "a",
    ),
    (
        "first-person plural present indicative of",
        &["first-person", "indicative", "plural", "present"],
        "amos",
    ),
    (
        "third-person singular preterite indicative of",
        &["indicative", "preterite", "singular", "third-person"],
        "ó",
    ),
    ("past participle of", &["participle", "past"], "ado"),
];
const NOUN_FORMS: [(&str, &[&str], &str); 2] = [
    ("plural of", &["plural"], "s"),
    ("diminutive of", &["diminutive"], "ito"),
];
const ADJ_FORMS: [(&str, &[&str], &str); 3] = [
    ("feminine singular of", &["feminine", "singular"], "a"),
    ("masculine plural of", &["masculine", "plural"], "os"),
    ("feminine plural of", &["feminine", "plural"], "as"),
];

#[derive(Clone, Copy, PartialEq)]
enum Pos {
    Noun,
    Verb,
    Adj,
}

impl Pos {
    fn name(self) -> &'static str {
        match self {
            Pos::Noun => "noun",
            Pos::Verb => "verb",
            Pos::Adj => "adj",
        }
    }
}

struct Lemma {
    word: String,
    pos: Pos,
}

fn word_stem(rng: &mut Rng) -> String {
    let mut s = String::new();
    for i in 0..2 + rng.below(2) {
        s.push_str(rng.pick(&ONSETS));
        if i > 0 && rng.chance(80) {
            s.push_str(rng.pick(&ACCENTED));
        } else {
            s.push_str(rng.pick(&VOWELS));
        }
    }
    s
}

fn gloss(rng: &mut Rng, pos: Pos) -> String {
    match pos {
        Pos::Noun => {
            let g = rng.pick(&NOUN_GLOSSES);
            match rng.below(6) {
                0 => format!("{g}; {}", rng.pick(&NOUN_GLOSSES)),
                1 => format!("{g} ({})", rng.pick(&QUALIFIERS)),
                _ => (*g).to_owned(),
            }
        }
        Pos::Verb => {
            let g = rng.pick(&VERB_GLOSSES);
            if rng.chance(150) {
                format!("to {g}; to {}", rng.pick(&VERB_GLOSSES))
            } else {
                format!("to {g}")
            }
        }
        Pos::Adj => (*rng.pick(&ADJ_GLOSSES)).to_owned(),
    }
}

fn real_sense(rng: &mut Rng, pos: Pos) -> SenseBuilder {
    let mut s = if rng.chance(100) {
        let parent = gloss(rng, pos);
        sense([parent, gloss(rng, pos)])
    } else {
        sense([gloss(rng, pos)])
    };
    if pos == Pos::Noun {
        s = s.tags([if rng.chance(500) {
            "masculine"
        } else {
            "feminine"
        }]);
    }
    if rng.chance(120) {
        s = s.synonyms([word_stem(rng) + "o"]);
    }
    if rng.chance(300) {
        for _ in 0..1 + rng.below(2) {
            let i = rng.below(EXAMPLE_TEXTS.len());
            let mut ex = example(EXAMPLE_TEXTS[i]);
            if rng.chance(500) {
                ex = ex.english(EXAMPLE_ENGLISH[i]);
            }
            s = s.example(ex);
        }
    }
    s
}

fn lemma_entry(rng: &mut Rng, word: &str, pos: Pos, etymology: Option<u32>) -> EntryBuilder {
    let mut e = entry("es", word, pos.name());
    if let Some(n) = etymology {
        e = e.etymology(n);
    }
    if rng.chance(600) {
        e = e.etymology_text("From an older form of uncertain origin.");
    }
    let stem = &word[..word.char_indices().last().map_or(0, |(i, _)| i)];
    if rng.chance(700) {
        e = match pos {
            Pos::Verb => e
                .form(&format!("{stem}o"), ["first-person", "present", "singular"])
                .form(
                    &format!("{stem}é"),
                    ["first-person", "preterite", "singular"],
                )
                .form(&format!("{stem}ado"), ["participle", "past"]),
            Pos::Noun => e.form(&format!("{word}s"), ["plural"]),
            Pos::Adj => e
                .form(&format!("{stem}a"), ["feminine"])
                .form(&format!("{stem}os"), ["masculine", "plural"]),
        };
        if rng.chance(250) {
            e = e.junk_forms();
        }
    }
    if rng.chance(850) {
        let phones = word.replace('ñ', "ɲ").replace("ll", "ʎ");
        e = e.ipa(&format!("/{phones}/")).ipa(&format!("[{phones}]"));
        if rng.chance(500) {
            e = e.rhymes("-ar");
        }
    }
    if rng.chance(100) {
        e = e.field(
            "derived",
            serde_json::json!([{"word": format!("{word}ito")}]),
        );
    }
    let n = if rng.chance(500) { 1 } else { 1 + rng.below(3) };
    for _ in 0..n {
        e = e.sense(real_sense(rng, pos));
    }
    if rng.chance(10) {
        // No gloss at all (138 of 814k in the real data, inflated a little here).
        e = e.sense(super::empty_sense("(rare)"));
    }
    e
}

fn form_entry(rng: &mut Rng, lemmas: &[Lemma]) -> EntryBuilder {
    let first = rng.pick(lemmas);
    let mut targets = vec![first];
    if rng.chance(50) {
        let other = rng.pick(lemmas);
        if other.pos == first.pos && other.word != first.word {
            targets.push(other);
        }
    }
    let table: &[(&str, &[&str], &str)] = match first.pos {
        Pos::Verb => &VERB_FORMS,
        Pos::Noun => &NOUN_FORMS,
        Pos::Adj => &ADJ_FORMS,
    };
    let (desc, tags, ending) = *rng.pick(table);
    let lemma = &first.word;
    let stem = &lemma[..lemma.char_indices().last().map_or(0, |(i, _)| i)];
    let word = match first.pos {
        Pos::Verb => format!("{}{ending}", &stem[..stem.len().saturating_sub(1)]),
        Pos::Noun => format!("{lemma}{ending}"),
        Pos::Adj => format!("{stem}{ending}"),
    };
    let mut e = entry("es", &word, first.pos.name()).head_template("head", &word);
    for t in targets {
        e = e.sense(form_sense(desc, &t.word, tags.iter().copied()));
    }
    if rng.chance(800) {
        e = e.ipa(&format!("/{word}/"));
    }
    e
}

/// `n` deterministic pseudo-random Spanish entries. About 85% are form-only entries pointing at
/// earlier lemmas (some with two targets), the rest are lemmas with `forms`, `sounds`,
/// examples, a few etymology numbers (the same word may come twice with `"1"` and `"2"`), and
/// the odd mixed or no-gloss sense. The same `(n, seed)` always yields the same entries.
pub fn synthetic(n: usize, seed: u64) -> Vec<Value> {
    let mut rng = Rng(seed);
    let mut lemmas: Vec<Lemma> = Vec::new();
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        if lemmas.is_empty() || rng.chance(150) {
            let pos = match rng.below(10) {
                0..=4 => Pos::Noun,
                5..=8 => Pos::Verb,
                _ => Pos::Adj,
            };
            let stem = word_stem(&mut rng);
            let word = match pos {
                Pos::Noun => stem + if rng.chance(500) { "o" } else { "a" },
                Pos::Verb => stem + *rng.pick(&["ar", "er", "ir"]),
                Pos::Adj => stem + "o",
            };
            if rng.chance(100) {
                // Two etymologies of the same word (the second as the same or another POS).
                out.push(lemma_entry(&mut rng, &word, pos, Some(1)).build());
                if out.len() < n {
                    out.push(lemma_entry(&mut rng, &word, pos, Some(2)).build());
                }
            } else {
                let mut e = lemma_entry(&mut rng, &word, pos, None);
                if rng.chance(10) {
                    // Mixed: a real sense plus a form-of sense.
                    e = e.sense(form_sense("plural of", &format!("{word}l"), ["plural"]));
                }
                out.push(e.build());
            }
            lemmas.push(Lemma { word, pos });
        } else {
            out.push(form_entry(&mut rng, &lemmas).build());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_form_only(e: &Value) -> bool {
        e["senses"].as_array().is_some_and(|s| {
            !s.is_empty()
                && s.iter()
                    .all(|x| x.get("form_of").is_some() || x.get("alt_of").is_some())
        })
    }

    #[test]
    fn deterministic_and_seed_sensitive() {
        assert_eq!(synthetic(300, 1), synthetic(300, 1));
        assert_ne!(synthetic(300, 1), synthetic(300, 2));
        assert_eq!(synthetic(0, 1), Vec::<Value>::new());
        // A longer run starts with the shorter one.
        assert_eq!(synthetic(100, 5)[..50], synthetic(50, 5)[..]);
    }

    #[test]
    fn distribution_is_close_to_real_data() {
        let v = synthetic(4000, 42);
        assert_eq!(v.len(), 4000);
        let form_only = v.iter().filter(|e| is_form_only(e)).count() as f64 / v.len() as f64;
        assert!(
            (0.78..0.92).contains(&form_only),
            "form-only share {form_only}"
        );
        assert!(v.iter().any(|e| e["etymology_number"] == "2"));
        assert!(v.iter().any(|e| e.get("forms").is_some()));
        assert!(v.iter().any(|e| {
            e["senses"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s.get("examples").is_some())
        }));
        for e in &v {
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
        }
    }

    #[test]
    fn form_only_entries_point_at_earlier_lemmas() {
        let v = synthetic(1500, 9);
        let mut seen: Vec<&str> = Vec::new();
        for e in &v {
            if is_form_only(e) {
                for s in e["senses"].as_array().unwrap() {
                    let t = s["form_of"][0]["word"].as_str().unwrap();
                    assert!(seen.contains(&t), "{t} not seen before {}", e["word"]);
                }
            } else {
                seen.push(e["word"].as_str().unwrap());
            }
        }
    }
}
