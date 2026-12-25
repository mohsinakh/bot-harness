//! Laya's tokenizer: text to token numbers. The rules of its tokenizer.json, which are those of Gemma 2:
//! special words are cut out first, spaces become "▁" and start a new piece, and the letters of a piece are joined pair
//! by pair, the most common pair first.
//!
//! tokenizer.json is 34 MB of text. Its tables are written to a file once and then read through a memory map.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use memmap2::Mmap;
use serde::de::{self, Deserializer, Visitor};
use serde::Deserialize;

const MAGIC: u32 = 0x4c54_4f32; // another number when the layout changes, so an old file is made again
const SPACE: char = '▁';

/// All tables are lists of u32, one after the other. `at` says where each one starts.
pub struct Tokens {
    map: Mmap,
    at: [usize; 6],
    special: Vec<Special>,
}

/// A word that is a token of its own wherever it stands.
struct Special {
    word: String,
    id: u32,
    /// Also takes the spaces before it.
    lstrip: bool,
}

// The tables
const CHARS: usize = 0; // code points that are tokens, in order
const CHAR_IDS: usize = 1;
const BYTES: usize = 2; // the token of each byte, for letters that are not tokens
const STARTS: usize = 3; // where the pairs of each left token start in PAIRS
const PAIRS: usize = 4; // (right token, rank, joined token), in order of the right token
const END: usize = 5;

impl Tokens {
    pub fn open(source: &Path, cache: &Path) -> Result<Tokens, String> {
        let about = fs::metadata(source).map_err(|e| format!("Laya's tokenizer is not there ({}): {e}", source.display()))?;
        let changed = about.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let stamp = [MAGIC, about.len() as u32, changed as u32];
        if let Some(t) = Self::cached(cache, &stamp) {
            return Ok(t);
        }
        let made = convert(source, &stamp)?;
        if let Some(folder) = cache.parent() {
            fs::create_dir_all(folder).map_err(|e| format!("Could not make {}: {e}", folder.display()))?;
        }
        // Written under another name first, so a second app never reads half a file.
        let part = cache.with_extension(format!("{}.part", std::process::id()));
        fs::write(&part, made).and_then(|()| fs::rename(&part, cache)).map_err(|e| format!("Could not write {}: {e}", cache.display()))?;
        Self::cached(cache, &stamp).ok_or_else(|| format!("{} could not be read back.", cache.display()))
    }

    fn cached(path: &Path, stamp: &[u32; 3]) -> Option<Tokens> {
        // SAFETY: the file is only ever replaced as a whole (see open), never changed in place.
        let map = unsafe { Mmap::map(&fs::File::open(path).ok()?) }.ok()?;
        let head = words(&map).get(..HEAD)?;
        if head[..3] != stamp[..] {
            return None;
        }
        let mut at = [HEAD; 6];
        for (i, n) in head[3..].iter().take(5).enumerate() {
            at[i + 1] = at[i] + *n as usize;
        }
        let special = serde_json::from_slice::<Vec<(String, u32, bool)>>(map.get(at[END] * 4..)?).ok()?;
        let special = special.into_iter().map(|(word, id, lstrip)| Special { word, id, lstrip }).collect();
        Some(Tokens { map, at, special })
    }

    fn table(&self, i: usize) -> &[u32] {
        &words(&self.map)[self.at[i]..self.at[i + 1]]
    }

    /// With the start and end tokens that the encoder expects.
    pub fn framed(&self, ids: &[u32]) -> Vec<u32> {
        [&[2], ids, &[1]].concat()
    }

    /// The word that stands before each option of a question, and its token.
    pub fn mask_word(&self) -> &str {
        "<mask>"
    }
    pub fn mask(&self) -> u32 {
        self.special.iter().find(|s| s.word == self.mask_word()).map_or(4, |s| s.id)
    }

    pub fn ids(&self, text: &str) -> Vec<u32> {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let found = rest.char_indices().find_map(|(i, _)| self.special.iter().find(|s| rest[i..].starts_with(&s.word)).map(|s| (i, s)));
            let Some((i, s)) = found else {
                self.plain(rest, &mut out);
                break;
            };
            self.plain(if s.lstrip { rest[..i].trim_end() } else { &rest[..i] }, &mut out);
            out.push(s.id);
            rest = &rest[i + s.word.len()..];
        }
        out
    }

    /// Text without special words. It starts a new piece, also in the middle of a word.
    fn plain(&self, text: &str, out: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let mut piece = Vec::new();
        let first = text.chars().next().filter(|c| !matches!(*c, ' ' | SPACE)).map(|_| SPACE);
        for c in first.into_iter().chain(text.chars().map(|c| if c == ' ' { SPACE } else { c })) {
            if c == SPACE {
                self.join(&mut piece, out);
            }
            match self.table(CHARS).binary_search(&(c as u32)) {
                Ok(i) => piece.push(self.table(CHAR_IDS)[i]),
                Err(_) => piece.extend(c.encode_utf8(&mut [0; 4]).bytes().map(|b| self.table(BYTES)[b as usize])),
            }
        }
        self.join(&mut piece, out);
    }

    /// Joins neighbours until no known pair is left, and moves the piece to `out`.
    fn join(&self, piece: &mut Vec<u32>, out: &mut Vec<u32>) {
        let mut ranks: Vec<Option<(u32, u32)>> = piece.windows(2).map(|p| self.pair(p[0], p[1])).collect();
        while let Some((i, (_, joined))) = ranks.iter().enumerate().filter_map(|(i, r)| r.map(|r| (i, r))).min_by_key(|(i, r)| (r.0, *i)) {
            piece[i] = joined;
            piece.remove(i + 1);
            ranks.remove(i);
            if i > 0 {
                ranks[i - 1] = self.pair(piece[i - 1], joined);
            }
            if i < ranks.len() {
                ranks[i] = self.pair(joined, piece[i + 1]);
            }
        }
        out.append(piece);
    }

    /// (rank, joined token)
    fn pair(&self, left: u32, right: u32) -> Option<(u32, u32)> {
        let starts = self.table(STARTS);
        let (a, b) = (*starts.get(left as usize)? as usize, *starts.get(left as usize + 1)? as usize);
        let rows = self.table(PAIRS).get(a * 3..b * 3)?.as_chunks::<3>().0;
        rows.binary_search_by_key(&right, |r| r[0]).ok().map(|i| (rows[i][1], rows[i][2]))
    }
}

/// Magic, size and date of the source, and the lengths of the five tables.
const HEAD: usize = 8;

fn words(bytes: &[u8]) -> &[u32] {
    // SAFETY: any bytes are valid u32s. The files are written and read on the same machine, and all of them are little-endian.
    unsafe { bytes.align_to::<u32>() }.1
}

// ---------- making the tables ----------
#[derive(Deserialize)]
struct Source<'a> {
    added_tokens: Vec<Added>,
    #[serde(borrow)]
    model: Model<'a>,
}

#[derive(Deserialize)]
struct Added {
    id: u32,
    content: String,
    lstrip: bool,
    rstrip: bool,
    single_word: bool,
    normalized: bool,
}

#[derive(Deserialize)]
struct Model<'a> {
    #[serde(borrow)]
    vocab: HashMap<Word<'a>, u32>,
    #[serde(borrow)]
    merges: Vec<(Word<'a>, Word<'a>)>,
}

/// Text that is only copied when it has escapes in it. There are 1.4 million of them.
#[derive(PartialEq, Eq, Hash)]
struct Word<'a>(Cow<'a, str>);

impl<'de: 'a, 'a> Deserialize<'de> for Word<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Word<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("text")
            }
            fn visit_borrowed_str<E: de::Error>(self, s: &'de str) -> Result<Word<'de>, E> {
                Ok(Word(Cow::Borrowed(s)))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Word<'de>, E> {
                Ok(Word(Cow::Owned(s.into())))
            }
        }
        d.deserialize_str(Read)
    }
}

fn convert(source: &Path, stamp: &[u32; 3]) -> Result<Vec<u8>, String> {
    let odd = |what: &str| format!("Laya's tokenizer has a form the app does not know ({what}).");
    // SAFETY: read once, right here. A change at the same moment gives an error or odd tokens, not a crash.
    let map = fs::File::open(source).and_then(|f| unsafe { Mmap::map(&f) }).map_err(|e| format!("Could not read {}: {e}", source.display()))?;
    let text = std::str::from_utf8(&map).map_err(|_| odd("not text"))?;
    let s: Source = serde_json::from_str(text).map_err(|e| odd(&e.to_string()))?;
    if s.added_tokens.iter().any(|a| a.rstrip || a.single_word || a.normalized) {
        return Err(odd("special words"));
    }
    let id = |w: &str| s.model.vocab.get(&Word(Cow::Borrowed(w))).copied();

    let mut chars: Vec<(u32, u32)> = s.model.vocab.iter().filter_map(|(w, id)| {
        let mut c = w.0.chars();
        Some((c.next()? as u32, *id)).filter(|_| c.next().is_none())
    }).collect();
    chars.sort_unstable();
    // The tab has none, because it is a token as a letter.
    let unknown = id("<unk>").ok_or_else(|| odd("no unknown token"))?;
    let bytes = (0..256).map(|b| id(&format!("<0x{b:02X}>")).unwrap_or(unknown)).collect();

    let mut pairs: Vec<[u32; 4]> = Vec::with_capacity(s.model.merges.len());
    for (rank, (l, r)) in s.model.merges.iter().enumerate() {
        let joined = id(&format!("{}{}", l.0, r.0));
        let (Some(l), Some(r), Some(joined)) = (id(&l.0), id(&r.0), joined) else { return Err(odd("pairs")) };
        pairs.push([l, r, rank as u32, joined]);
    }
    pairs.sort_unstable();
    let most = s.model.vocab.values().max().map_or(0, |m| *m as usize + 1);
    let mut starts = vec![0u32; most + 1];
    pairs.iter().for_each(|p| starts[p[0] as usize + 1] += 1);
    for i in 0..most {
        starts[i + 1] += starts[i];
    }

    let mut out: Vec<u32> = stamp.to_vec();
    let pairs: Vec<u32> = pairs.iter().flat_map(|p| [p[1], p[2], p[3]]).collect();
    let tables = [chars.iter().map(|c| c.0).collect(), chars.iter().map(|c| c.1).collect(), bytes, starts, pairs];
    out.extend(tables.iter().map(|t: &Vec<u32>| t.len() as u32));
    tables.iter().for_each(|t| out.extend(t));
    let mut special: Vec<(&str, u32, bool)> = s.added_tokens.iter().map(|a| (a.content.as_str(), a.id, a.lstrip)).collect();
    special.sort_by_key(|s| std::cmp::Reverse(s.0.len())); // the longest one wins
    let mut file: Vec<u8> = out.iter().flat_map(|n| n.to_le_bytes()).collect();
    file.extend(serde_json::to_vec(&special).map_err(|e| e.to_string())?);
    Ok(file)
}
