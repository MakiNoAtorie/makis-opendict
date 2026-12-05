//! Generators for kaikki-style (wiktextract) JSONL, shaped like the filtered
//! `kaikki-es-en.jsonl.gz` the importer reads.
//!
//! - [`entry`], [`sense`], [`example`]: terse builders for one-off entries in tests.
//! - [`spanish_corpus`]: a curated, deterministic corpus covering the kaikki quirks.
//! - [`noise_lines`]: lines the importer must skip or count.
//! - [`synthetic`]: `n` pseudo-random Spanish entries for determinism / performance tests.
//! - [`to_line`], [`write_jsonl_gz`], [`fixture_lines`]: serialisation like the real file.
//!
//! ```
//! use fixtures::kaikki::{entry, example, sense};
//!
//! let casa = entry("es", "casa", "noun")
//!     .etymology(1)
//!     .sense(
//!         sense(["house"])
//!             .tags(["feminine"])
//!             .example(example("Mi casa es tu casa.").english("My house is your house.")),
//!     )
//!     .ipa("/ˈkasa/")
//!     .form("casas", ["plural"])
//!     .build();
//! assert_eq!(casa["senses"][0]["glosses"][0], "house");
//! ```
//!
//! Keys come out alphabetically ordered (serde_json without `preserve_order`), as in the real
//! file, which was re-serialised through serde_json by `cargo xtask fetch`.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::{Compression, GzBuilder};
use serde_json::{Map, Value, json};

mod corpus;
mod synthetic;

pub use corpus::{noise_lines, spanish_corpus};
pub use synthetic::synthetic;

fn strings<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> Vec<String> {
    items.into_iter().map(|s| s.as_ref().to_owned()).collect()
}

/// The language name kaikki puts next to a `lang_code`.
pub fn lang_name(code: &str) -> &str {
    match code {
        "es" => "Spanish",
        "en" => "English",
        "fr" => "French",
        "pt" => "Portuguese",
        "de" => "German",
        "it" => "Italian",
        "la" => "Latin",
        other => other,
    }
}

// ---------------------------------------------------------------------------------------------
// Entry
// ---------------------------------------------------------------------------------------------

/// Start an entry: `entry("es", "casa", "noun")`. Always emits `word`, `lang`, `lang_code`,
/// `pos`, `senses`, `head_templates`, `hyphenation` and `hyphenations` unless you
/// [`without`](EntryBuilder::without) them.
pub fn entry(lang_code: &str, word: &str, pos: &str) -> EntryBuilder {
    EntryBuilder {
        lang_code: lang_code.to_owned(),
        word: word.to_owned(),
        pos: pos.to_owned(),
        etymology_number: None,
        etymology_text: None,
        senses: Vec::new(),
        sounds: Vec::new(),
        forms: Vec::new(),
        head_template: None,
        extra: Map::new(),
        omit: Vec::new(),
    }
}

#[derive(Clone, Debug)]
pub struct EntryBuilder {
    lang_code: String,
    word: String,
    pos: String,
    etymology_number: Option<Value>,
    etymology_text: Option<String>,
    senses: Vec<Value>,
    sounds: Vec<Value>,
    forms: Vec<Value>,
    head_template: Option<Value>,
    extra: Map<String, Value>,
    omit: Vec<String>,
}

impl EntryBuilder {
    /// Add a sense (a [`SenseBuilder`] or a raw `serde_json::Value`).
    pub fn sense(mut self, sense: impl Into<Value>) -> Self {
        self.senses.push(sense.into());
        self
    }

    pub fn senses(mut self, senses: impl IntoIterator<Item = impl Into<Value>>) -> Self {
        self.senses.extend(senses.into_iter().map(Into::into));
        self
    }

    /// `etymology_number`, as a string (`"1"`), which is how the reference data has it.
    pub fn etymology(mut self, n: u32) -> Self {
        self.etymology_number = Some(Value::String(n.to_string()));
        self
    }

    /// `etymology_number` as a JSON integer, to test that the importer tolerates both.
    pub fn etymology_int(mut self, n: u32) -> Self {
        self.etymology_number = Some(json!(n));
        self
    }

    pub fn etymology_text(mut self, text: &str) -> Self {
        self.etymology_text = Some(text.to_owned());
        self
    }

    /// Append `{"ipa": ...}` to `sounds`. Call twice for the usual phonemic + phonetic pair.
    pub fn ipa(mut self, ipa: &str) -> Self {
        self.sounds.push(json!({ "ipa": ipa }));
        self
    }

    pub fn rhymes(mut self, rhymes: &str) -> Self {
        self.sounds.push(json!({ "rhymes": rhymes }));
        self
    }

    pub fn homophone(mut self, homophone: &str) -> Self {
        self.sounds.push(json!({ "homophone": homophone }));
        self
    }

    /// Append an arbitrary sound item (`audio`, `mp3_url`, `tags`, ...).
    pub fn sound(mut self, sound: Value) -> Self {
        self.sounds.push(sound);
        self
    }

    /// Append a `forms` item: `{"form": form, "tags": tags}`.
    pub fn form(mut self, form: &str, tags: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.forms
            .push(json!({ "form": form, "tags": strings(tags) }));
        self
    }

    /// Append a `forms` item that also has a `source` (as conjugation-table rows do).
    pub fn form_with_source(
        mut self,
        form: &str,
        tags: impl IntoIterator<Item = impl AsRef<str>>,
        source: &str,
    ) -> Self {
        self.forms
            .push(json!({ "form": form, "tags": strings(tags), "source": source }));
        self
    }

    /// The junk `forms` rows the importer must skip: tags `["table-tags"]`,
    /// `["inflection-template"]`, `["class"]` and one with empty tags.
    pub fn junk_forms(self) -> Self {
        self.form_with_source("no-table-tags", ["table-tags"], "conjugation")
            .form_with_source("es-conj", ["inflection-template"], "conjugation")
            .form_with_source("es-verb-ar", ["class"], "conjugation")
            .form("-", [] as [&str; 0])
    }

    /// Set `head_templates` to a single template.
    pub fn head_template(mut self, name: &str, expansion: &str) -> Self {
        self.head_template = Some(json!([{ "args": {}, "expansion": expansion, "name": name }]));
        self
    }

    /// Set or override any top-level key (also how to add unknown extra fields).
    pub fn field(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_owned(), value);
        self
    }

    /// Leave a top-level key out of the output (e.g. `without("senses")`).
    pub fn without(mut self, key: &str) -> Self {
        self.omit.push(key.to_owned());
        self
    }

    pub fn build(self) -> Value {
        let mut m = Map::new();
        m.insert("word".into(), json!(self.word));
        m.insert("lang".into(), json!(lang_name(&self.lang_code)));
        m.insert("lang_code".into(), json!(self.lang_code));
        m.insert("pos".into(), json!(self.pos));
        m.insert("senses".into(), Value::Array(self.senses));
        m.insert(
            "head_templates".into(),
            self.head_template.unwrap_or_else(|| {
                json!([{
                    "args": { "1": self.lang_code, "2": self.pos },
                    "expansion": self.word,
                    "name": "head",
                }])
            }),
        );
        m.insert("hyphenation".into(), json!([self.word]));
        m.insert("hyphenations".into(), json!([{ "parts": [self.word] }]));
        if let Some(n) = self.etymology_number {
            m.insert("etymology_number".into(), n);
        }
        if let Some(t) = self.etymology_text {
            m.insert("etymology_text".into(), json!(t));
        }
        if !self.sounds.is_empty() {
            m.insert("sounds".into(), Value::Array(self.sounds));
        }
        if !self.forms.is_empty() {
            m.insert("forms".into(), Value::Array(self.forms));
        }
        m.extend(self.extra);
        for key in &self.omit {
            m.remove(key);
        }
        Value::Object(m)
    }
}

impl From<EntryBuilder> for Value {
    fn from(b: EntryBuilder) -> Value {
        b.build()
    }
}

// ---------------------------------------------------------------------------------------------
// Sense
// ---------------------------------------------------------------------------------------------

/// Start a sense from its `glosses`: `sense(["house"])`, or `sense(["parent", "child"])` for a
/// subsense. Tags are sorted and deduplicated on build. `links` are derived from the glosses
/// (or from the `form_of` targets) unless you set them with [`links`](SenseBuilder::links).
pub fn sense(glosses: impl IntoIterator<Item = impl AsRef<str>>) -> SenseBuilder {
    SenseBuilder {
        glosses: Some(strings(glosses)),
        ..SenseBuilder::default()
    }
}

/// A sense with no `glosses` key at all: `raw_glosses` plus tags `empty-gloss`/`no-gloss`,
/// like the 138 real entries that have no glosses.
pub fn empty_sense(raw_gloss: &str) -> SenseBuilder {
    SenseBuilder {
        glosses: None,
        raw_glosses: vec![raw_gloss.to_owned()],
        tags: vec!["empty-gloss".into(), "no-gloss".into()],
        ..SenseBuilder::default()
    }
}

/// A form-only sense: `form_sense("plural of", "canción", ["plural"])` gives glosses
/// `["plural of canción"]`, `form_of: [{"word": "canción"}]` and tags `form-of` + `plural`.
pub fn form_sense(
    description: &str,
    lemma: &str,
    tags: impl IntoIterator<Item = impl AsRef<str>>,
) -> SenseBuilder {
    sense([format!("{description} {lemma}")])
        .form_of(lemma)
        .tags(tags)
}

#[derive(Clone, Debug, Default)]
pub struct SenseBuilder {
    glosses: Option<Vec<String>>,
    raw_glosses: Vec<String>,
    tags: Vec<String>,
    raw_tags: Vec<String>,
    qualifier: Option<String>,
    topics: Vec<String>,
    form_of: Vec<(String, Option<String>)>,
    alt_of: Vec<(String, Option<String>)>,
    examples: Vec<Value>,
    synonyms: Vec<String>,
    antonyms: Vec<String>,
    links: Option<Vec<(String, String)>>,
    senseid: Vec<String>,
    extra: Map<String, Value>,
}

impl SenseBuilder {
    pub fn tags(mut self, tags: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.tags.extend(strings(tags));
        self
    }

    pub fn raw_tags(mut self, tags: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.raw_tags.extend(strings(tags));
        self
    }

    pub fn raw_gloss(mut self, raw: &str) -> Self {
        self.raw_glosses.push(raw.to_owned());
        self
    }

    pub fn qualifier(mut self, q: &str) -> Self {
        self.qualifier = Some(q.to_owned());
        self
    }

    pub fn topics(mut self, topics: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.topics.extend(strings(topics));
        self
    }

    /// `form_of: [{"word": lemma}]` (and the `form-of` tag).
    pub fn form_of(mut self, lemma: &str) -> Self {
        self.form_of.push((lemma.to_owned(), None));
        self
    }

    /// `form_of: [{"word": lemma, "extra": extra}]`.
    pub fn form_of_extra(mut self, lemma: &str, extra: &str) -> Self {
        self.form_of
            .push((lemma.to_owned(), Some(extra.to_owned())));
        self
    }

    /// `alt_of: [{"word": target}]` (and the `alt-of` tag).
    pub fn alt_of(mut self, target: &str) -> Self {
        self.alt_of.push((target.to_owned(), None));
        self
    }

    pub fn alt_of_extra(mut self, target: &str, extra: &str) -> Self {
        self.alt_of
            .push((target.to_owned(), Some(extra.to_owned())));
        self
    }

    /// Add an example: an [`ExampleBuilder`] (see [`example`]) or a raw `Value`.
    pub fn example(mut self, example: impl Into<Value>) -> Self {
        self.examples.push(example.into());
        self
    }

    pub fn synonyms(mut self, words: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.synonyms.extend(strings(words));
        self
    }

    pub fn antonyms(mut self, words: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.antonyms.extend(strings(words));
        self
    }

    /// Override the auto-generated `links` (pairs of text and target).
    pub fn links(mut self, links: impl IntoIterator<Item = (&'static str, &'static str)>) -> Self {
        self.links = Some(
            links
                .into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect(),
        );
        self
    }

    pub fn senseid(mut self, id: &str) -> Self {
        self.senseid.push(id.to_owned());
        self
    }

    /// Set or override any sense-level key (also how to add unknown extra fields).
    pub fn field(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_owned(), value);
        self
    }

    pub fn build(mut self) -> Value {
        const STOP: [&str; 8] = ["the", "and", "for", "with", "from", "that", "this", "used"];
        let mut m = Map::new();
        if !self.form_of.is_empty() {
            self.tags.push("form-of".into());
        }
        if !self.alt_of.is_empty() {
            self.tags.push("alt-of".into());
        }
        self.tags.sort();
        self.tags.dedup();

        let links: Vec<(String, String)> = match self.links {
            Some(l) => l,
            None if !self.form_of.is_empty() || !self.alt_of.is_empty() => self
                .form_of
                .iter()
                .chain(&self.alt_of)
                .map(|(w, _)| (w.clone(), format!("{w}#Spanish")))
                .collect(),
            None => {
                let mut seen: Vec<String> = Vec::new();
                for w in self
                    .glosses
                    .iter()
                    .flatten()
                    .next_back()
                    .map(String::as_str)
                    .unwrap_or("")
                    .split(|c: char| !c.is_alphabetic())
                {
                    let w = w.to_lowercase();
                    if w.chars().count() >= 3 && !STOP.contains(&w.as_str()) && !seen.contains(&w) {
                        seen.push(w);
                    }
                }
                seen.truncate(3);
                seen.into_iter().map(|w| (w.clone(), w)).collect()
            }
        };

        if let Some(g) = self.glosses {
            m.insert("glosses".into(), json!(g));
        }
        if !self.raw_glosses.is_empty() {
            m.insert("raw_glosses".into(), json!(self.raw_glosses));
        }
        if !self.tags.is_empty() {
            m.insert("tags".into(), json!(self.tags));
        }
        if !self.raw_tags.is_empty() {
            m.insert("raw_tags".into(), json!(self.raw_tags));
        }
        if let Some(q) = self.qualifier {
            m.insert("qualifier".into(), json!(q));
        }
        if !self.topics.is_empty() {
            m.insert("topics".into(), json!(self.topics));
        }
        let of_items = |items: &[(String, Option<String>)]| -> Value {
            items
                .iter()
                .map(|(w, extra)| match extra {
                    Some(e) => json!({ "word": w, "extra": e }),
                    None => json!({ "word": w }),
                })
                .collect()
        };
        if !self.form_of.is_empty() {
            m.insert("form_of".into(), of_items(&self.form_of));
        }
        if !self.alt_of.is_empty() {
            m.insert("alt_of".into(), of_items(&self.alt_of));
        }
        if !self.examples.is_empty() {
            m.insert("examples".into(), Value::Array(self.examples));
        }
        let words = |ws: &[String]| -> Value { ws.iter().map(|w| json!({ "word": w })).collect() };
        if !self.synonyms.is_empty() {
            m.insert("synonyms".into(), words(&self.synonyms));
        }
        if !self.antonyms.is_empty() {
            m.insert("antonyms".into(), words(&self.antonyms));
        }
        if !links.is_empty() {
            m.insert("links".into(), json!(links));
        }
        if !self.senseid.is_empty() {
            m.insert("senseid".into(), json!(self.senseid));
        }
        m.extend(self.extra);
        Value::Object(m)
    }
}

impl From<SenseBuilder> for Value {
    fn from(b: SenseBuilder) -> Value {
        b.build()
    }
}

// ---------------------------------------------------------------------------------------------
// Example
// ---------------------------------------------------------------------------------------------

/// Start an example from its Spanish text. Type defaults to `"example"`. `bold_text_offsets`
/// defaults to the first word.
pub fn example(text: &str) -> ExampleBuilder {
    ExampleBuilder {
        text: text.to_owned(),
        english: None,
        translation: None,
        kind: "example".into(),
        reference: None,
        tags: Vec::new(),
        extra: Map::new(),
    }
}

#[derive(Clone, Debug)]
pub struct ExampleBuilder {
    text: String,
    english: Option<String>,
    translation: Option<String>,
    kind: String,
    reference: Option<String>,
    tags: Vec<String>,
    extra: Map<String, Value>,
}

impl ExampleBuilder {
    /// Set both `english` and `translation` to the same text (as in about half the real data).
    pub fn english(mut self, text: &str) -> Self {
        self.english = Some(text.to_owned());
        self.translation = Some(text.to_owned());
        self
    }

    /// Set only `translation` (no `english`), to test the importer's fallback.
    pub fn translation_only(mut self, text: &str) -> Self {
        self.english = None;
        self.translation = Some(text.to_owned());
        self
    }

    /// Make it a `"quotation"` with a `ref`.
    pub fn quotation(mut self, reference: &str) -> Self {
        self.kind = "quotation".into();
        self.reference = Some(reference.to_owned());
        self
    }

    pub fn tags(mut self, tags: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        self.tags.extend(strings(tags));
        self
    }

    pub fn field(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_owned(), value);
        self
    }

    pub fn build(self) -> Value {
        let first_word = |s: &str| s.split(' ').next().unwrap_or("").chars().count();
        let mut m = Map::new();
        m.insert("text".into(), json!(self.text));
        m.insert("type".into(), json!(self.kind));
        m.insert(
            "bold_text_offsets".into(),
            json!([[0, first_word(&self.text)]]),
        );
        if let Some(t) = &self.translation {
            m.insert("translation".into(), json!(t));
            m.insert(
                "bold_translation_offsets".into(),
                json!([[0, first_word(t)]]),
            );
        }
        if let Some(e) = self.english {
            m.insert("english".into(), json!(e));
        }
        if let Some(r) = self.reference {
            m.insert("ref".into(), json!(r));
        }
        if !self.tags.is_empty() {
            m.insert("tags".into(), json!(self.tags));
        }
        m.extend(self.extra);
        Value::Object(m)
    }
}

impl From<ExampleBuilder> for Value {
    fn from(b: ExampleBuilder) -> Value {
        b.build()
    }
}

// ---------------------------------------------------------------------------------------------
// Serialisation
// ---------------------------------------------------------------------------------------------

/// One JSONL line (no trailing newline): compact JSON, keys in alphabetical order.
pub fn to_line(v: &Value) -> String {
    serde_json::to_string(v).expect("a serde_json::Value always serialises")
}

/// Write lines (each followed by `\n`) as a gzip file. The gzip header carries no timestamp, so
/// the same lines always produce the same bytes.
pub fn write_jsonl_gz(lines: impl IntoIterator<Item = String>, path: &Path) -> io::Result<()> {
    let file = BufWriter::new(File::create(path)?);
    let mut enc = GzBuilder::new()
        .mtime(0)
        .write(file, Compression::default());
    for line in lines {
        enc.write_all(line.as_bytes())?;
        enc.write_all(b"\n")?;
    }
    enc.finish()?.flush()
}

/// All the lines of a full fixture file: the curated corpus with [`noise_lines`] spread evenly
/// through it, followed by `synthetic` entries (`(n, seed)`) if given. Deterministic.
pub fn fixture_lines(synthetic: Option<(usize, u64)>) -> Vec<String> {
    let corpus: Vec<String> = spanish_corpus().iter().map(to_line).collect();
    let noise = noise_lines();
    let mut out = Vec::with_capacity(corpus.len() + noise.len());
    let mut noise_iter = noise.iter().enumerate().peekable();
    let slots = noise.len() + 1;
    for (i, line) in corpus.iter().enumerate() {
        out.push(line.clone());
        while let Some((k, n)) = noise_iter.peek() {
            if (i + 1) * slots >= (k + 1) * corpus.len() {
                out.push((*n).clone());
                noise_iter.next();
            } else {
                break;
            }
        }
    }
    out.extend(noise_iter.map(|(_, n)| n.clone()));
    if let Some((n, seed)) = synthetic {
        out.extend(self::synthetic(n, seed).iter().map(to_line));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn builder_shape() {
        let v = entry("es", "casa", "noun")
            .etymology(2)
            .sense(
                sense(["house"])
                    .tags(["feminine", "feminine"])
                    .example(example("Mi casa.").english("My house.")),
            )
            .sense(form_sense("plural of", "casa", ["plural"]))
            .ipa("/ˈkasa/")
            .build();
        assert_eq!(v["lang"], "Spanish");
        assert_eq!(v["etymology_number"], "2");
        assert_eq!(v["senses"][0]["tags"], json!(["feminine"]));
        assert_eq!(v["senses"][0]["links"], json!([["house", "house"]]));
        assert_eq!(v["senses"][0]["examples"][0]["english"], "My house.");
        assert_eq!(v["senses"][0]["examples"][0]["translation"], "My house.");
        assert_eq!(v["senses"][1]["form_of"], json!([{"word": "casa"}]));
        assert_eq!(v["senses"][1]["tags"], json!(["form-of", "plural"]));
        assert_eq!(v["sounds"], json!([{"ipa": "/ˈkasa/"}]));
        assert!(v.get("forms").is_none());
        let no_senses = entry("es", "x", "noun").without("senses").build();
        assert!(no_senses.get("senses").is_none());
    }

    #[test]
    fn to_line_is_compact_and_alphabetical() {
        let line = to_line(&json!({ "b": [1, 2], "a": "ñ" }));
        assert_eq!(line, r#"{"a":"ñ","b":[1,2]}"#);
        let e = to_line(&entry("es", "casa", "noun").sense(sense(["house"])).build());
        let word = e.find("\"word\"").unwrap();
        assert!(e.find("\"senses\"").unwrap() < word);
        assert!(e.find("\"head_templates\"").unwrap() < e.find("\"lang\"").unwrap());
    }

    #[test]
    fn gz_roundtrip_is_deterministic() {
        let dir = std::env::temp_dir().join(format!("fixtures-gz-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.gz"), dir.join("b.gz"));
        let lines = vec!["{\"a\":1}".to_owned(), String::new(), "x".to_owned()];
        write_jsonl_gz(lines.clone(), &a).unwrap();
        write_jsonl_gz(lines, &b).unwrap();
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let mut s = String::new();
        flate2::read::GzDecoder::new(File::open(&a).unwrap())
            .read_to_string(&mut s)
            .unwrap();
        assert_eq!(s, "{\"a\":1}\n\nx\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fixture_lines_contains_everything_in_order() {
        let plain = fixture_lines(None);
        assert_eq!(plain.len(), spanish_corpus().len() + noise_lines().len());
        assert_eq!(plain, fixture_lines(None));
        let with = fixture_lines(Some((50, 7)));
        assert_eq!(with.len(), plain.len() + 50);
        assert_eq!(&with[..plain.len()], &plain[..]);
        for n in noise_lines() {
            assert!(plain.contains(&n));
        }
        // Noise is interleaved, not bunched at the end.
        let first_noise = plain.iter().position(|l| l.is_empty()).unwrap();
        assert!(first_noise < plain.len() - 3);
    }
}
