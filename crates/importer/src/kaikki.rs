//! Typed serde model of the kaikki (wiktextract) JSONL lines.
//!
//! Only the fields the importer uses are modelled; serde skips everything else, so unknown
//! fields (and the `categories` lists of older filtered files) are ignored. Every field has a
//! default, so a missing key is never a parse error; the handlers decide what is usable.

use serde::{Deserialize, Deserializer};

/// First-stage parse: only the top-level `lang_code`, used to pick the language handler.
///
/// English entries carry `"lang_code":"es"` inside their `translations`, so the language must
/// come from this parsed top-level field, never from a substring check on the raw line.
#[derive(Debug, Deserialize)]
pub(crate) struct LangProbe {
    #[serde(default)]
    pub lang_code: Option<String>,
}

/// A dictionary entry (one word + pos + etymology), as the language handlers need it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawEntry {
    pub word: String,
    pub pos: String,
    #[serde(deserialize_with = "etymology_number")]
    pub etymology_number: Option<i64>,
    pub senses: Vec<RawSense>,
    pub forms: Vec<RawForm>,
    pub sounds: Vec<RawSound>,
    /// English entries: the (already Spanish-only) translation table.
    pub translations: Vec<RawTranslation>,
    pub synonyms: Vec<RawRelated>,
    pub antonyms: Vec<RawRelated>,
    pub hyponyms: Vec<RawRelated>,
    pub hypernyms: Vec<RawRelated>,
    pub coordinate_terms: Vec<RawRelated>,
    pub related: Vec<RawRelated>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawSense {
    pub glosses: Vec<String>,
    /// Normalized tags. (`raw_tags` is free text that may contain spaces; not used.)
    pub tags: Vec<String>,
    pub form_of: Vec<RawLink>,
    pub alt_of: Vec<RawLink>,
    pub examples: Vec<RawExample>,
    pub translations: Vec<RawTranslation>,
    pub synonyms: Vec<RawRelated>,
    pub antonyms: Vec<RawRelated>,
    pub hyponyms: Vec<RawRelated>,
    pub hypernyms: Vec<RawRelated>,
    pub coordinate_terms: Vec<RawRelated>,
    pub related: Vec<RawRelated>,
}

/// A `translations` item. `sense` is the translation-table label, not a gloss.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawTranslation {
    pub code: Option<String>,
    pub lang_code: Option<String>,
    pub word: Option<String>,
    pub sense: Option<String>,
    pub tags: Vec<String>,
}

impl RawTranslation {
    /// A Spanish item (`code` or `lang_code` is `es`).
    pub fn is_spanish(&self) -> bool {
        self.code.as_deref() == Some("es") || self.lang_code.as_deref() == Some("es")
    }
}

impl RawEntry {
    /// The `entries.etym_no` value: 0 when `etymology_number` is missing or junk. A number the
    /// DB can't hold (`etym_no` is read back as `u32`: negative or above `u32::MAX`) is
    /// `Err(n)`; the caller stores 0 and counts it, so no row is written out of range.
    pub fn etym_no(&self) -> Result<i64, i64> {
        match self.etymology_number {
            None => Ok(0),
            Some(n) if u32::try_from(n).is_ok() => Ok(n),
            Some(n) => Err(n),
        }
    }
}

/// A `synonyms`/`antonyms`/`hyponyms`/`hypernyms`/`coordinate_terms`/`related` item.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawRelated {
    pub word: Option<String>,
    pub sense: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawLink {
    pub word: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawExample {
    pub text: Option<String>,
    pub translation: Option<String>,
    pub english: Option<String>,
    /// kaikki example type: "example", "quotation", ... Quotations are not imported.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Bibliographic reference; only its presence matters (an untyped example with a
    /// `ref` is a quotation too).
    #[serde(rename = "ref")]
    pub reference: Option<serde::de::IgnoredAny>,
}

impl RawExample {
    /// Dated literary citations, as opposed to short usage examples (SPEC "Data sources").
    pub fn is_quotation(&self) -> bool {
        self.kind.as_deref() == Some("quotation") || self.reference.is_some()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawForm {
    pub form: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RawSound {
    pub ipa: Option<String>,
}

/// `etymology_number` is a string (`"1"`) in the real data but may be an integer; accept both.
/// Anything else (or an unparsable string) becomes `None`, i.e. etym_no 0.
fn etymology_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Etym {
        Int(i64),
        Str(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Etym>::deserialize(d)? {
        Some(Etym::Int(n)) => Some(n),
        Some(Etym::Str(s)) => s.trim().parse().ok(),
        Some(Etym::Other(_)) | None => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etymology_string_int_missing_and_junk() {
        let p = |s: &str| {
            serde_json::from_str::<RawEntry>(s)
                .unwrap()
                .etymology_number
        };
        assert_eq!(p(r#"{"etymology_number":"2"}"#), Some(2));
        assert_eq!(p(r#"{"etymology_number":3}"#), Some(3));
        assert_eq!(p(r#"{"etymology_number":null}"#), None);
        assert_eq!(p(r#"{"etymology_number":"x"}"#), None);
        assert_eq!(p(r#"{"etymology_number":[1]}"#), None);
        assert_eq!(p(r#"{}"#), None);
    }

    #[test]
    fn etym_no_is_in_u32_range() {
        let e = |s: &str| serde_json::from_str::<RawEntry>(s).unwrap().etym_no();
        assert_eq!(e(r#"{}"#), Ok(0));
        assert_eq!(e(r#"{"etymology_number":"x"}"#), Ok(0));
        assert_eq!(e(r#"{"etymology_number":"2"}"#), Ok(2));
        assert_eq!(e(r#"{"etymology_number":0}"#), Ok(0));
        assert_eq!(e(r#"{"etymology_number":4294967295}"#), Ok(4_294_967_295));
        assert_eq!(e(r#"{"etymology_number":-1}"#), Err(-1));
        assert_eq!(e(r#"{"etymology_number":"-3"}"#), Err(-3));
        assert_eq!(e(r#"{"etymology_number":4294967296}"#), Err(4_294_967_296));
        // Beyond i64 it is junk (no number parsed): 0, like any other unusable value.
        assert_eq!(e(r#"{"etymology_number":"99999999999999999999"}"#), Ok(0));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let e: RawEntry = serde_json::from_str(
            r#"{"word":"a","zzz":{"x":[1,2]},"categories":["c"],
                "senses":[{"glosses":["g"],"unknown":1,"examples":[{"text":"t","q":true}]}]}"#,
        )
        .unwrap();
        assert_eq!(e.word, "a");
        assert_eq!(e.senses[0].examples[0].text.as_deref(), Some("t"));
    }

    #[test]
    fn translations_and_relations_parse() {
        let e: RawEntry = serde_json::from_str(
            r#"{"translations":[{"code":"es","word":"perro","sense":"animal","tags":["masculine"],"roman":"x"},
                               {"lang_code":"es","note":"n"}],
                "synonyms":[{"word":"hound","source":"Thesaurus:dog"}],
                "senses":[{"glosses":["g"],"antonyms":[{"word":"cat","sense":"s"}],
                           "translations":[{"code":"fr","word":"chien"}]}]}"#,
        )
        .unwrap();
        assert_eq!(e.translations[0].word.as_deref(), Some("perro"));
        assert_eq!(e.translations[0].sense.as_deref(), Some("animal"));
        assert!(e.translations[1].is_spanish());
        assert_eq!(e.translations[1].word, None);
        assert_eq!(e.synonyms[0].word.as_deref(), Some("hound"));
        assert_eq!(e.senses[0].antonyms[0].sense.as_deref(), Some("s"));
        assert!(!e.senses[0].translations[0].is_spanish());
    }

    #[test]
    fn new_relation_fields_parse() {
        let e: RawEntry = serde_json::from_str(
            r#"{"hyponyms":[{"word":"puppy"}],"hypernyms":[{"word":"canine","sense":"animal"}],
                "coordinate_terms":[{"word":"cat"}],"related":[{"word":"doggy"}],
                "derived":[{"word":"dogfight"}],
                "senses":[{"glosses":["g"],"hyponyms":[{"word":"hound"}],
                           "hypernyms":[{"word":"mammal"}],"coordinate_terms":[{"word":"wolf"}],
                           "related":[{"word":"kennel"}]}]}"#,
        )
        .unwrap();
        assert_eq!(e.hyponyms[0].word.as_deref(), Some("puppy"));
        assert_eq!(e.hypernyms[0].sense.as_deref(), Some("animal"));
        assert_eq!(e.coordinate_terms[0].word.as_deref(), Some("cat"));
        assert_eq!(e.related[0].word.as_deref(), Some("doggy"));
        let s = &e.senses[0];
        assert_eq!(s.hyponyms[0].word.as_deref(), Some("hound"));
        assert_eq!(s.hypernyms[0].word.as_deref(), Some("mammal"));
        assert_eq!(s.coordinate_terms[0].word.as_deref(), Some("wolf"));
        assert_eq!(s.related[0].word.as_deref(), Some("kennel"));
    }

    #[test]
    fn probe_reads_top_level_lang_code_only() {
        let line = r#"{"translations":[{"lang_code":"es","word":"perro"}],"lang_code":"en"}"#;
        let p: LangProbe = serde_json::from_str(line).unwrap();
        assert_eq!(p.lang_code.as_deref(), Some("en"));
        let p: LangProbe =
            serde_json::from_str(r#"{"translations":[{"lang_code":"es"}]}"#).unwrap();
        assert_eq!(p.lang_code, None);
    }
}
