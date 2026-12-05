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

/// A dictionary entry (one word + pos + etymology), as the Spanish handler needs it.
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
    fn probe_reads_top_level_lang_code_only() {
        let line = r#"{"translations":[{"lang_code":"es","word":"perro"}],"lang_code":"en"}"#;
        let p: LangProbe = serde_json::from_str(line).unwrap();
        assert_eq!(p.lang_code.as_deref(), Some("en"));
        let p: LangProbe =
            serde_json::from_str(r#"{"translations":[{"lang_code":"es"}]}"#).unwrap();
        assert_eq!(p.lang_code, None);
    }
}
