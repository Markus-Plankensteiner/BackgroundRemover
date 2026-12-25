//! Text for SAM 3: takes descriptions apart, and splits words into the numbers the model was trained with (CLIP's byte
//! pair encoding).

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;

/// The model reads at most this many pieces, with one start and one end mark.
pub const LENGTH: usize = 32;
const START: i64 = 49406;
const END: i64 = 49407;

pub struct Words {
    ids: HashMap<String, i64>,
    order: HashMap<(String, String), usize>,
    letters: Vec<char>,
}

/// The encoding stores every byte as a visible character.
fn letters() -> Vec<char> {
    let plain = |b: u32| (33..=126).contains(&b) || (161..=172).contains(&b) || (174..=255).contains(&b);
    let mut next = 256;
    (0..256u32)
        .map(|b| {
            let c = if plain(b) { b } else { next };
            next += !plain(b) as u32;
            char::from_u32(c).expect("valid character")
        })
        .collect()
}

impl Words {
    pub fn load(p: &Path) -> Result<Words> {
        Self::parse(&std::fs::read(p).with_context(|| format!("could not open {}", p.display()))?)
    }

    fn parse(b: &[u8]) -> Result<Words> {
        let j: serde_json::Value = serde_json::from_slice(b)?;
        let ids = j["model"]["vocab"].as_object().context("no vocabulary")?.iter().filter_map(|(k, v)| Some((k.clone(), v.as_i64()?))).collect();
        let order = j["model"]["merges"]
            .as_array()
            .context("no merges")?
            .iter()
            .filter_map(|m| match m {
                serde_json::Value::String(s) => s.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())),
                m => Some((m[0].as_str()?.to_string(), m[1].as_str()?.to_string())),
            })
            .enumerate()
            .map(|(i, m)| (m, i))
            .collect();
        Ok(Words { ids, order, letters: letters() })
    }

    /// The numbers and which of them count.
    pub fn encode(&self, text: &str) -> (Vec<i64>, Vec<i64>) {
        let mut out = vec![START];
        for w in split(&text.to_lowercase()) {
            let mut parts: Vec<String> = w.bytes().map(|b| self.letters[b as usize].to_string()).collect();
            if let Some(l) = parts.last_mut() {
                l.push_str("</w>");
            }
            // Always join the pair that comes first in the list.
            while let Some((_, i)) = (0..parts.len().saturating_sub(1)).filter_map(|i| Some((*self.order.get(&(parts[i].clone(), parts[i + 1].clone()))?, i))).min() {
                let b = parts.remove(i + 1);
                parts[i].push_str(&b);
            }
            out.extend(parts.iter().filter_map(|p| self.ids.get(p)));
        }
        out.truncate(LENGTH - 1);
        out.push(END);
        let mut used = vec![1; out.len()];
        out.resize(LENGTH, END);
        used.resize(LENGTH, 0);
        (out, used)
    }
}

/// What somebody looks for. SAM 3 knows short names well, but rarely recognises whole descriptions.
#[derive(Debug, PartialEq)]
pub struct Description {
    /// The thing itself, then shorter names for it: "small red car", "red car", "car".
    pub things: Vec<String>,
    /// Several things joined by "and".
    pub several: Vec<String>,
    /// What it wears or holds, which belongs into the cutout.
    pub extras: Vec<String>,
    /// There is more than the name of a thing, such as "with a hat" or "on the left".
    pub detailed: bool,
}

const OWNS: [&str; 9] = ["with", "wearing", "wears", "holding", "holds", "carrying", "carries", "having", "has"];
/// These tell where or what kind of thing it is, but nothing that belongs to it.
const TELLS: [&str; 28] = [
    "without", "in", "on", "at", "near", "behind", "beside", "under", "above", "below", "between", "next", "inside", "outside", "by", "from", "over", "against", "who", "that", "which", "is",
    "riding", "sitting", "standing", "lying", "looking", "facing",
];
const AND: [&str; 3] = ["and", "&", "+"];
const ARTICLES: [&str; 6] = ["a", "an", "the", "his", "her", "its"];

/// Leaves out "the" and the like at the beginning.
fn plain<'a, 'b>(words: &'b [&'a str]) -> &'b [&'a str] {
    let from = words.iter().position(|w| !ARTICLES.contains(w)).unwrap_or(words.len());
    &words[from..]
}

/// "a hat and the bag" are two things.
fn together(words: &[&str]) -> Vec<String> {
    words.split(|w| AND.contains(w)).map(|w| plain(w).join(" ")).filter(|w| !w.is_empty()).collect()
}

pub fn describe(text: &str) -> Description {
    let text = text.to_lowercase();
    let all: Vec<&str> = text.split_whitespace().collect();
    let link = |w: &&str| OWNS.contains(w) || TELLS.contains(w);
    let end = all.iter().position(|w| link(w)).filter(|i| *i > 0).unwrap_or(all.len());
    let thing = plain(&all[..end]);
    let mut extras = vec![];
    let mut at = end;
    while at < all.len() {
        let to = (at + 1..all.len()).find(|i| link(&all[*i])).unwrap_or(all.len());
        if OWNS.contains(&all[at]) {
            extras.extend(together(&all[at + 1..to]));
        }
        at = to;
    }
    let several = if end == all.len() { together(thing) } else { vec![] };
    Description {
        things: (0..thing.len()).filter(|i| !AND.contains(&thing[*i])).map(|i| thing[i..].join(" ")).collect(),
        several: if several.len() > 1 { several } else { vec![] },
        extras,
        detailed: end < all.len(),
    }
}

/// Words, single digits and runs of punctuation. English endings such as 's are pieces of their own.
fn split(s: &str) -> Vec<String> {
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut i) = (vec![], 0);
    while i < c.len() {
        let from = i;
        if c[i].is_whitespace() {
            i += 1;
            continue;
        }
        let ending = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"].iter().find(|e| e.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x)));
        if let Some(e) = ending {
            i += e.len();
        } else if c[i].is_alphabetic() {
            while i < c.len() && c[i].is_alphabetic() {
                i += 1;
            }
        } else if c[i].is_numeric() {
            i += 1;
        } else {
            while i < c.len() && !c[i].is_whitespace() && !c[i].is_alphanumeric() {
                i += 1;
            }
        }
        out.push(c[from..i].iter().collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_taken_apart() {
        let d = |t: &str| {
            let d = describe(t);
            (d.things.join("|"), d.extras.join("|"), d.detailed)
        };
        let is = |a: &str, b: &str, c: bool| (a.to_string(), b.to_string(), c);
        assert_eq!(d("Man with axe and red cape"), is("man", "axe|red cape", true));
        assert_eq!(d("the small red car"), is("small red car|red car|car", "", false));
        assert_eq!(d("woman in a coat holding an umbrella"), is("woman", "umbrella", true));
        assert_eq!(d("cat on the left"), is("cat", "", true));
        assert_eq!(d("man who is wearing his hat next to a dog"), is("man", "hat", true));
        assert_eq!(d("black and white cat"), is("black and white cat|white cat|cat", "", false));
        assert_eq!(describe("a man and the woman").several, ["man", "woman"]);
        assert!(describe("man with hat and coat").several.is_empty());
        // Unusual input must not break anything.
        assert_eq!(d("with"), is("with", "", false));
        assert_eq!(d("man with"), is("man", "", true));
        assert_eq!(d("the"), is("", "", false));
    }

    #[test]
    fn splits_like_the_original() {
        assert_eq!(split("a cat's  toy, 42!?"), ["a", "cat", "'s", "toy", ",", "4", "2", "!?"]);
        assert_eq!(split("  "), Vec::<String>::new());
    }

    #[test]
    fn joins_pairs_in_the_right_order() {
        let j = br#"{"model": {"vocab": {"c": 1, "a": 2, "t</w>": 3, "at</w>": 4, "cat</w>": 5, "ca": 6}, "merges": ["a t</w>", ["c", "at</w>"], "c a"]}}"#;
        let w = Words::parse(j).unwrap();
        let (ids, used) = w.encode("Cat");
        assert_eq!(ids[..4], [START, 5, END, END]);
        assert_eq!((ids.len(), used.iter().sum::<i64>()), (LENGTH, 3));
        // Long text is cut off, but the end mark stays.
        let (ids, used) = w.encode(&"cat ".repeat(50));
        assert_eq!((ids.len(), ids[LENGTH - 1], used[LENGTH - 1]), (LENGTH, END, 1));
    }

    #[test]
    fn every_byte_has_its_own_letter() {
        let l = letters();
        assert_eq!((l[b'a' as usize], l[b' ' as usize], l[0]), ('a', 'Ġ', 'Ā'));
        assert_eq!(l.iter().collect::<std::collections::HashSet<_>>().len(), 256);
    }
}
