//! The `kaikki-es-en` download filter.
//!
//! Input: the kaikki raw-wiktextract JSONL (one JSON object per line).
//! Keeps entries with `lang_code` `es` or `en`, and strips every translation that is not
//! Spanish (top-level and per-sense). Everything else in an entry is left as is.

use std::io::{self, BufRead, Write};

use flate2::Compression;
use flate2::bufread::MultiGzDecoder;
use flate2::write::GzEncoder;
use serde_json::{Map, Value};

/// The `filter` value in `sources.toml` that selects this filter.
pub const KAIKKI_ES_EN: &str = "kaikki-es-en";

/// How often (in lines read) the progress hook is called.
const PROGRESS_EVERY_LINES: u64 = 4096;

/// Counts from one run of the `kaikki-es-en` filter (recorded in `manifest.toml`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FilterStats {
    /// Non-blank input lines.
    pub lines_read: u64,
    pub lines_kept: u64,
    /// Lines that were not valid UTF-8 or not a JSON object (skipped, not fatal).
    pub parse_errors: u64,
    /// Individual translation items removed from kept entries.
    pub translations_dropped: u64,
}

/// Cheap, sound pre-check: does the line contain `"lang_code"` followed by `"es"` or `"en"`
/// (any whitespace around the colon)? Lines of other languages usually fail this and skip
/// JSON parsing. It may have false positives (nested lang_code); never false negatives.
fn maybe_es_or_en(line: &str) -> bool {
    const KEY: &str = "\"lang_code\"";
    line.match_indices(KEY).any(|(i, _)| {
        let rest = line[i + KEY.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(':') else {
            return false;
        };
        let rest = rest.trim_start();
        rest.starts_with("\"es\"") || rest.starts_with("\"en\"")
    })
}

/// Keep only Spanish items in `obj[key]` (an array); remove the key if nothing is left.
/// Returns the number of dropped items.
fn filter_translations(obj: &mut Map<String, Value>, key: &str) -> u64 {
    let Some(Value::Array(items)) = obj.get_mut(key) else {
        return 0;
    };
    let before = items.len();
    items.retain(|item| {
        ["code", "lang_code"]
            .iter()
            .any(|k| item.get(k).and_then(Value::as_str) == Some("es"))
    });
    let dropped = (before - items.len()) as u64;
    if items.is_empty() {
        obj.remove(key);
    }
    dropped
}

/// Process one line. `Ok(Some(n))` = keep, `n` translations dropped; `Ok(None)` = drop the
/// line; `Err(())` = parse error.
fn process_line(line: &str, out: &mut Vec<u8>) -> Result<Option<u64>, ()> {
    if !maybe_es_or_en(line) {
        // Might still be malformed, but we cannot tell without parsing; treat as dropped.
        return Ok(None);
    }
    let mut value: Value = serde_json::from_str(line).map_err(|_| ())?;
    let Value::Object(obj) = &mut value else {
        return Err(());
    };
    if !matches!(
        obj.get("lang_code").and_then(Value::as_str),
        Some("es" | "en")
    ) {
        return Ok(None);
    }
    // Wiktionary maintenance categories ("Requests for ...", "Terms with X translations")
    // are never used and make up a large share of the stored file.
    obj.remove("categories");
    let mut dropped = filter_translations(obj, "translations");
    if let Some(Value::Array(senses)) = obj.get_mut("senses") {
        for sense in senses {
            if let Value::Object(sense) = sense {
                sense.remove("categories");
                dropped += filter_translations(sense, "translations");
            }
        }
    }
    out.clear();
    serde_json::to_writer(&mut *out, &value).map_err(|_| ())?;
    out.push(b'\n');
    Ok(Some(dropped))
}

/// Filter decompressed JSONL lines from `input` into plain JSONL on `output`.
/// `progress` is called periodically (and once at the end) with the running stats.
fn filter_lines(
    mut input: impl BufRead,
    mut output: impl Write,
    mut progress: impl FnMut(&FilterStats),
) -> io::Result<FilterStats> {
    let mut stats = FilterStats::default();
    let mut raw = Vec::new();
    let mut out = Vec::new();
    loop {
        raw.clear();
        if input.read_until(b'\n', &mut raw)? == 0 {
            break;
        }
        let Ok(line) = std::str::from_utf8(&raw) else {
            stats.lines_read += 1;
            stats.parse_errors += 1;
            continue;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        stats.lines_read += 1;
        match process_line(line, &mut out) {
            Ok(Some(dropped)) => {
                stats.lines_kept += 1;
                stats.translations_dropped += dropped;
                output.write_all(&out)?;
            }
            Ok(None) => {}
            Err(()) => stats.parse_errors += 1,
        }
        if stats.lines_read.is_multiple_of(PROGRESS_EVERY_LINES) {
            progress(&stats);
        }
    }
    progress(&stats);
    Ok(stats)
}

/// Gzip in, gzip out: `MultiGzDecoder` (multi-member safe) -> [`filter_lines`] -> `GzEncoder`.
/// Returns the stats and the finished inner writer. `input` must be a `BufRead` that the
/// caller keeps ownership of (pass `&mut`), so it can drain any trailing bytes afterwards.
pub fn filter_gz<R: BufRead, W: Write>(
    input: R,
    output: W,
    progress: impl FnMut(&FilterStats),
) -> io::Result<(FilterStats, W)> {
    let decoder = MultiGzDecoder::new(input);
    let reader = io::BufReader::with_capacity(1 << 20, decoder);
    let mut encoder = GzEncoder::new(output, Compression::default());
    let stats = filter_lines(reader, &mut encoder, progress)?;
    let output = encoder.finish()?;
    Ok((stats, output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;

    /// Convenience for `R: Read` callers and tests.
    pub fn filter_gz_bytes(input: impl Read) -> io::Result<(FilterStats, Vec<u8>)> {
        let (stats, out) = filter_gz(io::BufReader::new(input), Vec::new(), |_| {})?;
        Ok((stats, out))
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn gunzip_lines(data: &[u8]) -> Vec<String> {
        let mut s = String::new();
        flate2::read::MultiGzDecoder::new(data)
            .read_to_string(&mut s)
            .unwrap();
        s.lines().map(str::to_owned).collect()
    }

    fn line(v: &Value) -> String {
        serde_json::to_string(v).unwrap()
    }

    fn sample_lines() -> (Vec<String>, Vec<Value>) {
        let es = json!({
            "word": "perro", "lang_code": "es", "pos": "noun",
            "extra_unknown_field": {"keep": [1, 2, 3]},
            "translations": [
                {"lang": "English", "code": "en", "word": "dog"},
                {"lang": "Spanish", "code": "es", "word": "can"},
                {"lang": "French", "lang_code": "fr", "word": "chien"},
            ],
            "senses": [
                {"glosses": ["dog"], "translations": [
                    {"lang_code": "es", "word": "chucho"},
                    {"code": "de", "word": "Hund"},
                ]},
                {"glosses": ["other"]},
            ],
        });
        let en = json!({
            "word": "dog", "lang_code": "en", "pos": "noun",
            "synonyms": [{"word": "hound"}],
            "translations": [
                {"code": "es", "word": "perro"},
                {"code": "es", "lang_code": "es", "word": "can"},
                {"code": "fr", "word": "chien"},
            ],
        });
        let en_only_other = json!({
            "word": "cat", "lang_code": "en",
            "translations": [{"code": "fr", "word": "chat"}],
            "senses": [{"glosses": ["x"], "translations": [{"code": "de", "word": "Katze"}]}],
        });
        let fr = json!({"word": "chien", "lang_code": "fr",
            "translations": [{"code": "es", "word": "perro"}]});
        let redirect = json!({"word": "foo", "redirect": "bar"});
        let lines = vec![
            line(&es),
            line(&fr),
            line(&redirect),
            "{this is not json \"lang_code\": \"es\"".to_owned(),
            line(&en),
            line(&en_only_other),
        ];
        let expected = vec![
            json!({
                "word": "perro", "lang_code": "es", "pos": "noun",
                "extra_unknown_field": {"keep": [1, 2, 3]},
                "translations": [{"lang": "Spanish", "code": "es", "word": "can"}],
                "senses": [
                    {"glosses": ["dog"], "translations": [{"lang_code": "es", "word": "chucho"}]},
                    {"glosses": ["other"]},
                ],
            }),
            json!({
                "word": "dog", "lang_code": "en", "pos": "noun",
                "synonyms": [{"word": "hound"}],
                "translations": [
                    {"code": "es", "word": "perro"},
                    {"code": "es", "lang_code": "es", "word": "can"},
                ],
            }),
            json!({"word": "cat", "lang_code": "en", "senses": [{"glosses": ["x"]}]}),
        ];
        (lines, expected)
    }

    #[test]
    fn filters_entries_and_translations() {
        let (lines, expected) = sample_lines();
        let input = gzip((lines.join("\n") + "\n").as_bytes());
        let (stats, out) = filter_gz_bytes(&input[..]).unwrap();
        assert_eq!(
            stats,
            FilterStats {
                lines_read: 6,
                lines_kept: 3,
                parse_errors: 1,
                // es: 2 top-level + 1 sense; en: 1; cat: 1 + 1
                translations_dropped: 6,
            }
        );
        let got: Vec<Value> = gunzip_lines(&out)
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn categories_are_removed() {
        let input = line(&json!({"word": "a", "lang_code": "es", "categories": ["x"],
            "senses": [{"glosses": ["g"], "categories": ["y"]}]}));
        let (_, out) = filter_gz_bytes(&gzip(input.as_bytes())[..]).unwrap();
        let got: Value = serde_json::from_str(&gunzip_lines(&out)[0]).unwrap();
        assert_eq!(
            got,
            json!({"word": "a", "lang_code": "es", "senses": [{"glosses": ["g"]}]})
        );
    }

    #[test]
    fn output_is_compact_one_object_per_line() {
        let spaced = r#"{ "word": "x",  "lang_code" : "es" }"#;
        let (stats, out) = filter_gz_bytes(&gzip(spaced.as_bytes())[..]).unwrap();
        assert_eq!(stats.lines_kept, 1);
        assert_eq!(gunzip_lines(&out), vec![r#"{"lang_code":"es","word":"x"}"#]);
    }

    #[test]
    fn multi_member_gzip_input() {
        let (lines, expected) = sample_lines();
        // Split the input into three gzip members, mid-file.
        let mut input = Vec::new();
        for chunk in lines.chunks(2) {
            input.extend(gzip((chunk.join("\n") + "\n").as_bytes()));
        }
        let (stats, out) = filter_gz_bytes(&input[..]).unwrap();
        assert_eq!(stats.lines_read, 6);
        assert_eq!(stats.lines_kept, 3);
        let got: Vec<Value> = gunzip_lines(&out)
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn precheck_is_sound() {
        assert!(maybe_es_or_en(r#"{"lang_code": "es"}"#));
        assert!(maybe_es_or_en(r#"{"lang_code":"en"}"#));
        assert!(maybe_es_or_en(r#"{"a":1,"lang_code" :  "es","b":2}"#));
        assert!(!maybe_es_or_en(r#"{"lang_code": "fr"}"#));
        assert!(!maybe_es_or_en(r#"{"word": "es", "lang": "en"}"#));
    }

    #[test]
    fn no_trailing_newline_and_blank_lines() {
        let input = "\n{\"lang_code\":\"en\",\"w\":1}\n\n{\"lang_code\":\"es\",\"w\":2}";
        let (stats, out) = filter_gz_bytes(&gzip(input.as_bytes())[..]).unwrap();
        assert_eq!(stats.lines_read, 2);
        assert_eq!(stats.lines_kept, 2);
        assert_eq!(gunzip_lines(&out).len(), 2);
    }

    #[test]
    fn non_object_json_is_a_parse_error() {
        // Passes the pre-check (nested lang_code) but is an array, not an object.
        let input = b"[\"x\", {\"lang_code\": \"es\"}]\n";
        let (stats, out) = filter_gz_bytes(&gzip(input)[..]).unwrap();
        assert_eq!(stats.lines_read, 1);
        assert_eq!(stats.parse_errors, 1);
        assert_eq!(stats.lines_kept, 0);
        assert!(gunzip_lines(&out).is_empty());
    }
}
