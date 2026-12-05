//! Pseudo-random Spanish and English entries with roughly the real data's distribution.

use std::collections::VecDeque;

use serde_json::Value;

use super::{EntryBuilder, SenseBuilder, entry, example, form_sense, related, sense, translation};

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

/// Spanish entries, endlessly: the first `k` are always the same for a given seed.
struct SpanishGen {
    rng: Rng,
    lemmas: Vec<Lemma>,
    pending: VecDeque<Value>,
}

impl SpanishGen {
    fn new(seed: u64) -> Self {
        SpanishGen {
            rng: Rng(seed),
            lemmas: Vec::new(),
            pending: VecDeque::new(),
        }
    }

    fn next_entry(&mut self) -> Value {
        while self.pending.is_empty() {
            self.step();
        }
        self.pending.pop_front().expect("just filled")
    }

    fn step(&mut self) {
        let rng = &mut self.rng;
        if self.lemmas.is_empty() || rng.chance(150) {
            let pos = match rng.below(10) {
                0..=4 => Pos::Noun,
                5..=8 => Pos::Verb,
                _ => Pos::Adj,
            };
            let stem = word_stem(rng);
            let word = match pos {
                Pos::Noun => stem + if rng.chance(500) { "o" } else { "a" },
                Pos::Verb => stem + *rng.pick(&["ar", "er", "ir"]),
                Pos::Adj => stem + "o",
            };
            if rng.chance(100) {
                // Two etymologies of the same word (both as the same POS).
                self.pending
                    .push_back(lemma_entry(rng, &word, pos, Some(1)).build());
                self.pending
                    .push_back(lemma_entry(rng, &word, pos, Some(2)).build());
            } else {
                let mut e = lemma_entry(rng, &word, pos, None);
                if rng.chance(10) {
                    // Mixed: a real sense plus a form-of sense.
                    e = e.sense(form_sense("plural of", &format!("{word}l"), ["plural"]));
                }
                self.pending.push_back(e.build());
            }
            self.lemmas.push(Lemma { word, pos });
        } else {
            self.pending
                .push_back(form_entry(rng, &self.lemmas).build());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// English
// ---------------------------------------------------------------------------------------------

const EN_ONSETS: [&str; 18] = [
    "b", "d", "f", "g", "k", "l", "m", "n", "p", "r", "s", "t", "v", "w", "bl", "st", "tr", "pl",
];
const EN_VOWELS: [&str; 8] = ["a", "e", "i", "o", "u", "ea", "oo", "ai"];
const EN_CODAS: [&str; 10] = ["", "n", "r", "l", "t", "m", "nd", "st", "ck", "p"];

/// Noun phrases, used as glosses (`a ...`) and as the source of translation labels.
const EN_NOUN_PHRASES: [&str; 20] = [
    "small container for liquids",
    "flat piece of wood used for building",
    "person who looks after a garden",
    "period of cold weather",
    "sound made by a bell",
    "place where goods are sold",
    "long narrow path through a forest",
    "tool for cutting thin slices",
    "group of people who travel together",
    "soft covering for a floor",
    "boat with a flat bottom",
    "piece of cloth worn on the head",
    "meeting held once a year",
    "device that measures the time",
    "narrow bridge over a stream",
    "heap of loose stones",
    "kind of sweet bread",
    "room where food is stored",
    "light used to guide ships",
    "sharp tool for making holes",
];
const EN_VERB_PHRASES: [&str; 12] = [
    "move slowly across a surface",
    "cover with a thin layer of paint",
    "make a low continuous sound",
    "cut into small pieces",
    "hold tightly in the hand",
    "bend over to look closely",
    "fill a space completely",
    "turn something around quickly",
    "wait for a long time",
    "mark with a pointed tool",
    "pull gently along the ground",
    "keep safe from harm",
];
const EN_ADJ_PHRASES: [&str; 8] = [
    "very small in size",
    "full of bright light",
    "without any noise",
    "easy to bend or fold",
    "covered with fine dust",
    "pleasantly warm to touch",
    "marked by great speed",
    "free from dirt or stains",
];
const EN_SYNONYMS: [&str; 12] = [
    "quick", "lasting", "plain", "broad", "gentle", "swift", "ample", "mild", "stout", "keen",
    "calm", "bold",
];
/// (description, tags, suffix) for English form-only entries, by the POS of the lemma.
type EnForm = (&'static str, &'static [&'static str], &'static str);
const EN_NOUN_FORMS: [EnForm; 1] = [("plural of", &["plural"], "s")];
const EN_VERB_FORMS: [EnForm; 3] = [
    (
        "simple past and past participle of",
        &["participle", "past"],
        "ed",
    ),
    ("present participle of", &["participle", "present"], "ing"),
    (
        "third-person singular simple present indicative of",
        &["indicative", "present", "singular", "third-person"],
        "s",
    ),
];
const EN_ADJ_FORMS: [EnForm; 2] = [
    ("comparative of", &["comparative"], "er"),
    ("superlative of", &["superlative"], "est"),
];

fn en_forms(pos: Pos) -> &'static [EnForm] {
    match pos {
        Pos::Noun => &EN_NOUN_FORMS,
        Pos::Verb => &EN_VERB_FORMS,
        Pos::Adj => &EN_ADJ_FORMS,
    }
}

#[derive(Clone)]
struct EnLemma {
    word: String,
    pos: Pos,
}

fn en_word(rng: &mut Rng) -> String {
    let mut s = String::new();
    for _ in 0..1 + rng.below(2) {
        s.push_str(rng.pick(&EN_ONSETS));
        s.push_str(rng.pick(&EN_VOWELS));
        s.push_str(rng.pick(&EN_CODAS));
    }
    s
}

fn en_phrase(rng: &mut Rng, pos: Pos) -> &'static str {
    match pos {
        Pos::Noun => rng.pick(&EN_NOUN_PHRASES),
        Pos::Verb => rng.pick(&EN_VERB_PHRASES),
        Pos::Adj => rng.pick(&EN_ADJ_PHRASES),
    }
}

/// A sense `gloss` for a phrase: `a ...` / `to ...` / the bare adjective phrase.
fn en_gloss(pos: Pos, phrase: &str) -> String {
    match pos {
        Pos::Noun => format!("A {phrase}."),
        Pos::Verb => format!("To {phrase}."),
        Pos::Adj => format!("Being {phrase}."),
    }
}

/// A translation-table label for a sense with this phrase. The real labels almost never equal
/// the gloss: about half are a fragment of it, the rest only share a word or are unrelated
/// (sometimes matching another sense's gloss better).
fn en_label(rng: &mut Rng, pos: Pos, phrase: &str) -> String {
    match rng.below(10) {
        0..=4 => {
            let words: Vec<&str> = phrase.split(' ').collect();
            let take = (words.len() - 1).max(2).min(words.len());
            words[words.len() - take..].join(" ")
        }
        5..=7 => {
            let shared = phrase.split(' ').nth(1).unwrap_or(phrase);
            format!(
                "{} {shared}",
                rng.pick(&["old", "formal", "common", "rare"])
            )
        }
        _ => en_phrase(rng, pos)
            .split(' ')
            .next_back()
            .unwrap_or("thing")
            .to_owned(),
    }
}

fn en_translation_words(rng: &mut Rng) -> String {
    let stem = word_stem(rng);
    stem + *rng.pick(&["o", "a", "ar", "ón"])
}

fn en_lemma_entry(
    rng: &mut Rng,
    word: &str,
    pos: Pos,
    etymology: Option<u32>,
    with_data: bool,
) -> EntryBuilder {
    let mut e = entry("en", word, pos.name());
    if let Some(n) = etymology {
        e = e.etymology(n);
    }
    if rng.chance(600) {
        e = e.etymology_text("From an older form of uncertain origin.");
    }
    if rng.chance(500) {
        e = e.ipa(&format!("/{word}/"));
    }
    let has_tr = with_data && rng.chance(370);
    let has_syn = with_data && (rng.chance(500) || !has_tr);
    let n = if rng.chance(450) { 1 } else { 1 + rng.below(3) };
    // Whether any syn/ant item was added: a lemma with `has_syn` must end up with one.
    let mut has_rel = false;
    for _ in 0..n {
        let phrase = en_phrase(rng, pos);
        let mut s = sense([en_gloss(pos, phrase)]);
        if has_syn && rng.chance(500) {
            s = s.synonym(related(rng.pick(&EN_SYNONYMS)));
            has_rel = true;
        }
        if has_syn && rng.chance(150) {
            s = s.antonyms([format!("un{word}")]);
            has_rel = true;
        }
        if has_tr {
            let label = en_label(rng, pos, phrase);
            for _ in 0..1 + rng.below(2) {
                let mut t = translation(&en_translation_words(rng)).sense(&label);
                if pos == Pos::Noun {
                    t = t.tags([if rng.chance(500) {
                        "masculine"
                    } else {
                        "feminine"
                    }]);
                }
                e = e.translation(t);
            }
        }
        e = e.sense(s);
    }
    if has_syn && rng.chance(500) {
        let source = format!("Thesaurus:{word}");
        for _ in 0..1 + rng.below(3) {
            let mut r = related(rng.pick(&EN_SYNONYMS)).source(&source);
            if rng.chance(200) {
                r = r.tags(["informal"]);
            }
            e = if rng.chance(800) {
                e.synonym(r)
            } else {
                e.antonym(r)
            };
        }
        has_rel = true;
    }
    if has_syn && !has_rel {
        let source = format!("Thesaurus:{word}");
        e = e.synonym(related(rng.pick(&EN_SYNONYMS)).source(&source));
    }
    e
}

fn en_form_entry(rng: &mut Rng, lemmas: &[EnLemma]) -> EntryBuilder {
    let target = rng.pick(lemmas);
    let (desc, tags, suffix) = *rng.pick(en_forms(target.pos));
    let word = format!("{}{suffix}", target.word);
    let mut e = entry("en", &word, target.pos.name()).head_template("head", &word);
    e = e.sense(
        // Replace the `#Spanish` link anchors of `form_sense`.
        form_sense(desc, &target.word, tags.iter().copied()).field(
            "links",
            serde_json::json!([[target.word, format!("{}#English", target.word)]]),
        ),
    );
    if rng.chance(300) {
        e = e.ipa(&format!("/{word}/"));
    }
    e
}

/// English entries, endlessly. Of the real English lines, 46% are form-only, 12% are lemmas
/// that carry Spanish translations or syn/ant data (37% of them with translations, 81% with
/// syn/ant), and the rest are plain lemmas the importer drops.
struct EnglishGen {
    rng: Rng,
    lemmas: Vec<EnLemma>,
    pending: VecDeque<Value>,
}

impl EnglishGen {
    fn new(seed: u64) -> Self {
        EnglishGen {
            rng: Rng(seed ^ 0xE46_11500),
            lemmas: Vec::new(),
            pending: VecDeque::new(),
        }
    }

    fn next_entry(&mut self) -> Value {
        while self.pending.is_empty() {
            self.step();
        }
        self.pending.pop_front().expect("just filled")
    }

    fn step(&mut self) {
        let rng = &mut self.rng;
        if self.lemmas.is_empty() || rng.chance(540) {
            let pos = match rng.below(10) {
                0..=4 => Pos::Noun,
                5..=7 => Pos::Verb,
                _ => Pos::Adj,
            };
            let word = en_word(rng);
            // 23% of lemmas have data: 12.4% of English lines over 54% lemma lines.
            if rng.chance(100) {
                for n in 1..=2 {
                    let with_data = rng.chance(230);
                    self.pending
                        .push_back(en_lemma_entry(rng, &word, pos, Some(n), with_data).build());
                }
            } else {
                let with_data = rng.chance(230);
                self.pending
                    .push_back(en_lemma_entry(rng, &word, pos, None, with_data).build());
            }
            self.lemmas.push(EnLemma { word, pos });
        } else {
            self.pending
                .push_back(en_form_entry(rng, &self.lemmas).build());
        }
    }
}

/// `n` deterministic pseudo-random entries, 65% English (the real file's share) and 35%
/// Spanish, mixed in a random but fixed order. The Spanish ones are about 85% form-only entries
/// pointing at earlier lemmas (some with two targets), the rest lemmas with `forms`, `sounds`,
/// examples, a few etymology numbers (the same word may come twice with `"1"` and `"2"`), and
/// the odd mixed or no-gloss sense. The English ones follow the real shares of form-only
/// entries, entries with Spanish `translations` (labels that sometimes match a gloss and
/// sometimes don't) and `synonyms`/`antonyms`, and plain lemmas that carry no data.
///
/// The same `(n, seed)` always yields the same entries, and `synthetic(m, seed)` is a prefix of
/// `synthetic(n, seed)` for `m < n`. The Spanish entries of the result are a prefix of the
/// stream [`synthetic_spanish`] yields, and the English ones of [`synthetic_english`].
pub fn synthetic(n: usize, seed: u64) -> Vec<Value> {
    let mut mix = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x5EED);
    let mut es = SpanishGen::new(seed);
    let mut en = EnglishGen::new(seed);
    (0..n)
        .map(|_| {
            if mix.chance(650) {
                en.next_entry()
            } else {
                es.next_entry()
            }
        })
        .collect()
}

/// `n` Spanish entries only: what `synthetic` interleaves with English ones.
pub fn synthetic_spanish(n: usize, seed: u64) -> Vec<Value> {
    let mut g = SpanishGen::new(seed);
    (0..n).map(|_| g.next_entry()).collect()
}

/// `n` English entries only: what `synthetic` interleaves with Spanish ones.
pub fn synthetic_english(n: usize, seed: u64) -> Vec<Value> {
    let mut g = EnglishGen::new(seed);
    (0..n).map(|_| g.next_entry()).collect()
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

    fn of_lang<'a>(v: &'a [Value], lang: &str) -> Vec<&'a Value> {
        v.iter().filter(|e| e["lang_code"] == lang).collect()
    }

    fn has_translations(e: &Value) -> bool {
        e["translations"].as_array().is_some_and(|t| !t.is_empty())
    }

    fn has_syn_ant(e: &Value) -> bool {
        let at = |v: &Value| {
            ["synonyms", "antonyms"]
                .iter()
                .any(|k| v[k].as_array().is_some_and(|a| !a.is_empty()))
        };
        at(e) || e["senses"].as_array().unwrap().iter().any(at)
    }

    #[test]
    fn english_forms_fit_the_pos_of_the_lemma() {
        let v = synthetic_english(3000, 8);
        let mut seen = 0;
        for e in v.iter().filter(|e| is_form_only(e)) {
            let pos = match e["pos"].as_str().unwrap() {
                "noun" => Pos::Noun,
                "verb" => Pos::Verb,
                _ => Pos::Adj,
            };
            let gloss = e["senses"][0]["glosses"][0].as_str().unwrap();
            assert!(
                en_forms(pos).iter().any(|(d, _, _)| gloss.starts_with(d)),
                "{} {gloss}",
                e["pos"]
            );
            seen += 1;
        }
        assert!(seen > 500);
    }

    #[test]
    fn english_lemmas_with_data_have_some() {
        for seed in 0..300 {
            let mut rng = Rng(seed);
            let pos = *rng.pick(&[Pos::Noun, Pos::Verb, Pos::Adj]);
            let e = en_lemma_entry(&mut rng, "word", pos, None, true).build();
            assert!(has_translations(&e) || has_syn_ant(&e), "seed {seed}");
        }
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
    fn languages_are_separate_prefix_streams() {
        let v = synthetic(2000, 11);
        let es: Vec<Value> = of_lang(&v, "es").into_iter().cloned().collect();
        let en: Vec<Value> = of_lang(&v, "en").into_iter().cloned().collect();
        assert_eq!(es, synthetic_spanish(es.len(), 11));
        assert_eq!(en, synthetic_english(en.len(), 11));
    }

    #[test]
    fn spanish_distribution_is_close_to_real_data() {
        let v = synthetic_spanish(4000, 42);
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
    fn mix_is_65_percent_english() {
        let v = synthetic(6000, 42);
        let en = of_lang(&v, "en").len() as f64 / v.len() as f64;
        assert!((0.62..0.68).contains(&en), "english share {en}");
        assert_eq!(of_lang(&v, "en").len() + of_lang(&v, "es").len(), v.len());
        for e in of_lang(&v, "en") {
            assert_eq!(e["lang"], "English");
            assert!(e["senses"].is_array());
        }
    }

    #[test]
    fn english_distribution_is_close_to_real_data() {
        let v = synthetic_english(8000, 7);
        let n = v.len() as f64;
        let form_only = v.iter().filter(|e| is_form_only(e)).count() as f64 / n;
        assert!((0.40..0.52).contains(&form_only), "form-only {form_only}");
        let kept: Vec<&Value> = v
            .iter()
            .filter(|e| has_translations(e) || has_syn_ant(e))
            .collect();
        let kept_share = kept.len() as f64 / n;
        assert!((0.09..0.16).contains(&kept_share), "kept {kept_share}");
        let tr = kept.iter().filter(|e| has_translations(e)).count() as f64 / kept.len() as f64;
        let syn = kept.iter().filter(|e| has_syn_ant(e)).count() as f64 / kept.len() as f64;
        assert!((0.30..0.45).contains(&tr), "with translations {tr}");
        assert!((0.74..0.92).contains(&syn), "with syn/ant {syn}");
        assert!(v.iter().any(|e| e["etymology_number"] == "2"));
        // Entries a real importer drops: plain lemmas without any data.
        assert!(
            v.iter()
                .any(|e| !is_form_only(e) && !has_translations(e) && !has_syn_ant(e))
        );
    }

    #[test]
    fn english_translation_labels_sometimes_match_a_gloss() {
        let v = synthetic_english(6000, 3);
        let (mut matching, mut other) = (0, 0);
        for e in v.iter().filter(|e| has_translations(e)) {
            let glosses: Vec<String> = e["senses"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["glosses"][0].as_str().unwrap().to_lowercase())
                .collect();
            for t in e["translations"].as_array().unwrap() {
                assert_eq!(t["code"], "es");
                let label = t["sense"].as_str().unwrap().to_lowercase();
                if glosses.iter().any(|g| g.contains(&label)) {
                    matching += 1;
                } else {
                    other += 1;
                }
            }
        }
        assert!(matching > 50 && other > 50, "{matching} vs {other}");
    }

    #[test]
    fn form_only_entries_point_at_earlier_lemmas() {
        let v = synthetic(3000, 9);
        let mut seen: Vec<(&str, &str)> = Vec::new();
        for e in &v {
            let lang = e["lang_code"].as_str().unwrap();
            if is_form_only(e) {
                for s in e["senses"].as_array().unwrap() {
                    let t = s["form_of"][0]["word"].as_str().unwrap();
                    assert!(
                        seen.contains(&(lang, t)),
                        "{t} not seen before {lang} {}",
                        e["word"]
                    );
                }
            } else {
                seen.push((lang, e["word"].as_str().unwrap()));
            }
        }
    }
}
