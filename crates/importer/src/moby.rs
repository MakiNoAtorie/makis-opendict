//! Moby Thesaurus II (`moby-thesaurus.txt`): one line per headword, `headword,term,term,...`.
//!
//! # Format and checks
//! - CRLF line ends in the real file; LF is accepted too. Empty terms (a trailing comma) and
//!   blank lines are skipped. Leading/trailing spaces around a term are trimmed.
//! - The file must be non-empty, valid UTF-8 (the real file is ASCII) and its last line must
//!   end in a newline: a file cut off mid-line is a truncated download and is rejected
//!   ([`Error::Moby`]), never imported silently.
//! - A file that yields no headword or no pair is rejected too ([`Error::Moby`]): it is a
//!   saved error page or some other file, not a thesaurus.
//! - A leading UTF-8 BOM is ignored.
//! - A line whose headword is empty (it starts with a comma) is skipped and counted
//!   (`moby.lines.empty_headword`).
//!
//! # Model
//! Terms are interned: each distinct spelling gets a term id, and each distinct *folded*
//! spelling ([`dict_core::fold`]) a fold id. A headword keeps its terms as term ids in Moby
//! order (deduplicated by fold, without the headword itself) and, for membership tests
//! ("x ∈ Moby(n)"), the same terms as a sorted fold-id slice. Every comparison between Moby
//! words and OEWN lemmas or entry headwords goes through the fold, so it ignores case and
//! diacritics. Two headwords that fold alike (`AM`, `am`) both stay; a lookup by fold sees both.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use dict_core::fold;

use crate::store::{Counters, bump_by};
use crate::{Error, Phase, Progress};

/// Lines between cancel checks / progress reports.
const CHUNK: u64 = 5_000;

/// One headword line.
#[derive(Debug)]
pub(crate) struct Head {
    /// Term id of the headword.
    pub term: u32,
    /// Term ids of its terms, in Moby order, one per fold, never the headword's fold.
    pub list: Box<[u32]>,
    /// Fold ids of `list`, sorted.
    pub folds: Box<[u32]>,
}

/// The parsed thesaurus.
#[derive(Debug, Default)]
pub(crate) struct Moby {
    /// Term spellings, by term id.
    terms: Vec<Box<str>>,
    /// Fold id of each term id.
    term_fold: Vec<u32>,
    term_ids: HashMap<Box<str>, u32>,
    fold_ids: HashMap<Box<str>, u32>,
    pub heads: Vec<Head>,
    /// Heads by fold id of the headword.
    heads_by_fold: HashMap<u32, Vec<u32>>,
    /// Whether each fold id is an offensive term ([`crate::offensive`]).
    offensive: Vec<bool>,
    /// [`Moby::list`] of the folds with more than one headword (`AM`, `am`): the union of their
    /// lists. Built by [`Moby::finish`].
    merged: HashMap<u32, Box<[u32]>>,
}

impl Moby {
    pub fn term(&self, id: u32) -> &str {
        &self.terms[id as usize]
    }

    pub fn term_fold(&self, id: u32) -> u32 {
        self.term_fold[id as usize]
    }

    /// Number of distinct terms (term ids are `0..n_terms`).
    pub fn n_terms(&self) -> usize {
        self.terms.len()
    }

    /// Number of distinct folds (fold ids are `0..n_folds`).
    pub fn n_folds(&self) -> usize {
        self.fold_ids.len()
    }

    /// The fold id of an already folded string, if any Moby word folds to it.
    pub fn fold_id(&self, folded: &str) -> Option<u32> {
        self.fold_ids.get(folded).copied()
    }

    /// The headwords whose fold id is `f`.
    pub fn heads_of_fold(&self, f: u32) -> &[u32] {
        self.heads_by_fold.get(&f).map_or(&[], Vec::as_slice)
    }

    /// Whether the fold id `f` is an offensive term.
    pub fn is_offensive(&self, f: u32) -> bool {
        self.offensive[f as usize]
    }

    /// `L(f)`: the sorted fold ids of the Moby list of the headwords folding to `f` (the union
    /// if there are several); empty if `f` is no headword.
    pub fn list(&self, f: u32) -> &[u32] {
        match self.heads_of_fold(f) {
            [] => &[],
            [h] => &self.heads[*h as usize].folds,
            _ => &self.merged[&f],
        }
    }

    /// Builds the merged lists of folds with several headwords.
    fn finish(&mut self) {
        for (&f, hs) in &self.heads_by_fold {
            if hs.len() > 1 {
                let mut all: Vec<u32> = hs
                    .iter()
                    .flat_map(|&h| self.heads[h as usize].folds.iter().copied())
                    .filter(|&x| x != f)
                    .collect();
                all.sort_unstable();
                all.dedup();
                self.merged.insert(f, all.into());
            }
        }
    }

    /// Whether some headword folds to `folded`.
    pub fn is_headword_fold(&self, folded: &str) -> bool {
        self.fold_id(folded)
            .is_some_and(|f| !self.heads_of_fold(f).is_empty())
    }

    fn intern(&mut self, term: &str) -> u32 {
        if let Some(&id) = self.term_ids.get(term) {
            return id;
        }
        let id = u32::try_from(self.terms.len()).expect("fewer than 4G Moby terms");
        let f = fold(term);
        let next = u32::try_from(self.fold_ids.len()).expect("fewer than 4G folds");
        let fid = match self.fold_ids.get(f.as_str()) {
            Some(&fid) => fid,
            None => {
                self.offensive.push(crate::offensive::is_offensive(&f));
                self.fold_ids.insert(f.into_boxed_str(), next);
                next
            }
        };
        self.terms.push(term.into());
        self.term_fold.push(fid);
        self.term_ids.insert(term.into(), id);
        id
    }

    /// Adds one line (without its line end). Returns the number of terms kept, `None` if the
    /// headword is empty.
    fn add_line(&mut self, line: &str) -> Option<u64> {
        let mut parts = line.split(',').map(str::trim);
        let head = parts.next().filter(|h| !h.is_empty())?;
        let head = self.intern(head);
        let head_fold = self.term_fold(head);
        let mut list: Vec<u32> = Vec::new();
        let mut folds: Vec<u32> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::from([head_fold]);
        for t in parts.filter(|t| !t.is_empty()) {
            let id = self.intern(t);
            let f = self.term_fold(id);
            if !seen.insert(f) {
                continue;
            }
            list.push(id);
            folds.push(f);
        }
        folds.sort_unstable();
        let n = list.len() as u64;
        let hi = u32::try_from(self.heads.len()).expect("fewer than 4G headwords");
        self.heads_by_fold.entry(head_fold).or_default().push(hi);
        self.heads.push(Head {
            term: head,
            list: list.into(),
            folds: folds.into(),
        });
        Some(n)
    }

    /// Whether the Moby list of some headword folding to `n` contains the fold `x`.
    #[cfg(test)]
    pub fn contains(&self, n: u32, x: u32) -> bool {
        self.heads_of_fold(n)
            .iter()
            .any(|&h| self.heads[h as usize].folds.binary_search(&x).is_ok())
    }
}

fn moby_err(path: &Path, line: u64, message: impl Into<String>) -> Error {
    Error::Moby {
        path: path.to_owned(),
        line,
        message: message.into(),
    }
}

/// Reads and parses `path`. Reports progress under [`Phase::Wordnet`] (the thesaurus is read
/// together with WordNet, before the dump).
pub(crate) fn read(
    path: &Path,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Moby, Error> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    parse(
        BufReader::with_capacity(1 << 16, file),
        path,
        counters,
        progress,
        cancel,
    )
}

pub(crate) fn parse<R: BufRead>(
    mut input: R,
    path: &Path,
    counters: &mut Counters,
    progress: &mut dyn FnMut(Progress),
    cancel: &AtomicBool,
) -> Result<Moby, Error> {
    let mut moby = Moby::default();
    let mut buf: Vec<u8> = Vec::with_capacity(1 << 14);
    let mut n = 0u64;
    let mut pairs = 0u64;
    let mut empty_head = 0u64;
    loop {
        buf.clear();
        let k = input.read_until(b'\n', &mut buf).map_err(|e| Error::Read {
            path: path.to_owned(),
            line: n + 1,
            source: e,
        })?;
        if k == 0 {
            break;
        }
        n += 1;
        if buf.last() != Some(&b'\n') {
            return Err(moby_err(
                path,
                n,
                "the last line does not end in a newline (truncated file?)",
            ));
        }
        let line = std::str::from_utf8(&buf).map_err(|e| moby_err(path, n, e.to_string()))?;
        let line = line.trim_end_matches(['\n', '\r']);
        let line = if n == 1 {
            line.strip_prefix('\u{feff}').unwrap_or(line)
        } else {
            line
        };
        if line.trim().is_empty() {
            continue;
        }
        match moby.add_line(line) {
            Some(k) => pairs += k,
            None => empty_head += 1,
        }
        if n.is_multiple_of(CHUNK) {
            progress(Progress {
                phase: Phase::Wordnet,
                lines_read: n,
                ..Progress::default()
            });
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
        }
    }
    if n == 0 {
        return Err(moby_err(path, 0, "empty file"));
    }
    if moby.heads.is_empty() || pairs == 0 {
        return Err(moby_err(
            path,
            n,
            format!(
                "{} headwords and {pairs} pairs in {n} lines: not a thesaurus",
                moby.heads.len()
            ),
        ));
    }
    moby.finish();
    bump_by(counters, "moby.headwords", moby.heads.len() as u64);
    bump_by(counters, "moby.pairs", pairs);
    bump_by(counters, "moby.lines.empty_headword", empty_head);
    Ok(moby)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_bytes(b: &[u8]) -> Result<Moby, Error> {
        parse_counted(b).map(|(m, _)| m)
    }

    fn parse_counted(b: &[u8]) -> Result<(Moby, Counters), Error> {
        let mut c = Counters::new();
        let m = parse(
            b,
            Path::new("m.txt"),
            &mut c,
            &mut |_| {},
            &AtomicBool::new(false),
        )?;
        Ok((m, c))
    }

    fn list(m: &Moby, h: usize) -> Vec<&str> {
        m.heads[h].list.iter().map(|&t| m.term(t)).collect()
    }

    #[test]
    fn crlf_lf_trailing_comma_and_duplicates() {
        let m = parse_bytes(
            b"walk,stroll,amble,,Stroll,walk,saunter,\r\nsad,blue,melancholy\n\r\nAM,morning\n",
        )
        .unwrap();
        assert_eq!(m.heads.len(), 3);
        assert_eq!(m.term(m.heads[0].term), "walk");
        // Empty terms skipped, the fold-duplicate `Stroll` and the headword dropped.
        assert_eq!(list(&m, 0), ["stroll", "amble", "saunter"]);
        assert_eq!(list(&m, 1), ["blue", "melancholy"]);
        let walk = m.fold_id("walk").unwrap();
        let stroll = m.fold_id("stroll").unwrap();
        assert!(m.contains(walk, stroll));
        assert!(!m.contains(stroll, walk));
        // Lookups by fold: `AM` is found as `am`.
        assert!(m.is_headword_fold("am"));
        assert!(!m.is_headword_fold("morning"));
    }

    #[test]
    fn truncation_is_an_error() {
        let r = parse_bytes(b"walk,stroll\r\nsad,blue,melan");
        match r {
            Err(Error::Moby { line: 2, .. }) => {}
            other => panic!("{other:?}"),
        }
        // A file cut right after a CR is truncated too.
        assert!(matches!(
            parse_bytes(b"walk,stroll\r"),
            Err(Error::Moby { .. })
        ));
        assert!(matches!(parse_bytes(b""), Err(Error::Moby { .. })));
        assert!(parse_bytes(b"walk,stroll\r\n").is_ok());
    }

    #[test]
    fn no_headword_or_no_pair_is_an_error() {
        // An HTML error page saved as the thesaurus: one "headword" per line, no pairs.
        assert!(matches!(
            parse_bytes(b"<html>\n<body>Not Found</body>\n</html>\n"),
            Err(Error::Moby { .. })
        ));
        // Only blank lines and empty headwords.
        assert!(matches!(
            parse_bytes(b"\r\n,stroll,amble\r\n"),
            Err(Error::Moby { .. })
        ));
        assert!(matches!(parse_bytes(b"\n\n"), Err(Error::Moby { .. })));
    }

    #[test]
    fn bom_whitespace_empty_headwords_and_repeated_lines() {
        let (m, c) = parse_counted(
            "\u{feff}walk, stroll ,  amble\r\n,orphan,terms\r\n walk ,saunter,stroll\r\n"
                .as_bytes(),
        )
        .unwrap();
        // The BOM is not part of the first headword; spaces are trimmed.
        assert_eq!(m.term(m.heads[0].term), "walk");
        assert_eq!(list(&m, 0), ["stroll", "amble"]);
        // The empty-headword line is skipped and counted.
        assert_eq!(c["moby.lines.empty_headword"], 1);
        assert_eq!(c["moby.headwords"], 2);
        assert_eq!(c["moby.pairs"], 4);
        // A repeated headword line stays a second head; lookups by fold see both, and its
        // list is their union.
        assert_eq!(m.term(m.heads[1].term), "walk");
        let walk = m.fold_id("walk").unwrap();
        assert_eq!(m.heads_of_fold(walk), [0, 1]);
        let mut l: Vec<&str> = m
            .list(walk)
            .iter()
            .map(|&f| {
                let t = (0..m.n_terms() as u32)
                    .find(|&t| m.term_fold(t) == f)
                    .unwrap();
                m.term(t)
            })
            .collect();
        l.sort_unstable();
        assert_eq!(l, ["amble", "saunter", "stroll"]);
        // A BOM anywhere else is kept (it is not a line start).
        assert!(!m.is_headword_fold("orphan"));
    }

    #[test]
    fn offensive_folds() {
        let m = parse_bytes(b"insult,Wop,jerk\n").unwrap();
        assert!(m.is_offensive(m.fold_id("wop").unwrap()));
        assert!(!m.is_offensive(m.fold_id("jerk").unwrap()));
    }

    #[test]
    fn invalid_utf8_is_an_error() {
        assert!(matches!(
            parse_bytes(b"walk,str\xffoll\n"),
            Err(Error::Moby { line: 1, .. })
        ));
    }
}
