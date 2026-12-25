//! Copies of a bot's example messages, written the way people type: small letters, short forms, slips of the finger, a
//! word like "pls" around it. The examples come from an LLM, which writes too cleanly. A decision that also learned from
//! the copies is right more often on real messages. The same example always gives the same copies.

/// Mixes numbers the same way every time, so a second training on the same examples gives the same bot.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Longer ones first, so that "show me" is not taken apart by "me".
const SHORT: &[(&str, &str)] = &[
    ("i would like", "wanna"), ("messages", "msgs"), ("tomorrow", "tmrw"), ("message", "msg"), ("give me", "gimme"), ("show me", "show"),
    ("can you", "can u"), ("what is", "whats"), ("what's", "whats"), ("i want", "wanna"), ("please", "pls"), ("today", "2day"), ("your", "ur"),
    ("with", "w"), ("you", "u"), ("are", "r"), ("for", "4"), ("and", "n"), ("the", ""), ("to", "2"), ("an", ""), ("a", ""),
];
const AROUND: &[&str] = &["pls", "please", "yaar", "bhai", "na", "now", "asap", "hey", "ok so", "can u", "hmm", "thx", "quickly", "zara", "abhi"];
/// The keys next to each other on a keyboard.
const KEYS: &[&str] = &["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// Up to three copies: short forms, slips on top of that, and a word around it.
pub fn of(text: &str) -> Vec<String> {
    let mut dice = Dice(u64::from(crc32fast::hash(text.as_bytes())));
    let same = text.to_lowercase();
    let short = casual(text, &mut dice);
    let slipped = { let t = casual(text, &mut dice); slips(&t, &mut dice) };
    let chatty = {
        let (t, word) = (casual(text, &mut dice), AROUND[dice.below(AROUND.len())]);
        if dice.chance(50) { format!("{word} {t}") } else { format!("{t} {word}") }
    };
    let mut out: Vec<String> = Vec::new();
    for t in [short, slipped, chatty] {
        if !t.is_empty() && t != same && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

fn casual(text: &str, dice: &mut Dice) -> String {
    let lower = text.to_lowercase();
    let mut words: Vec<&str> = lower.trim_end_matches(['.', '!', '?', ',']).split_whitespace().collect();
    for (long, short) in SHORT {
        if !dice.chance(70) {
            continue;
        }
        let long: Vec<&str> = long.split(' ').collect();
        while let Some(i) = words.windows(long.len()).position(|w| w == long.as_slice()) {
            words.splice(i..i + long.len(), Some(*short).filter(|s| !s.is_empty()));
        }
    }
    words.join(" ")
}

/// One slip, or two in a longer message: a letter is missing, two are swapped, or a key next to it was hit.
fn slips(text: &str, dice: &mut Dice) -> String {
    let mut words: Vec<String> = text.split(' ').map(String::from).collect();
    let mut long: Vec<usize> = (0..words.len()).filter(|i| words[*i].len() > 3 && words[*i].bytes().all(|b| b.is_ascii_lowercase())).collect();
    for _ in 0..if words.len() > 6 { 2 } else { 1 } {
        if long.is_empty() {
            break;
        }
        let i = long.swap_remove(dice.below(long.len()));
        let mut w: Vec<char> = words[i].chars().collect();
        let at = 1 + dice.below(w.len() - 2);
        match dice.below(100) {
            0..45 => { w.remove(at); }
            45..75 => w.swap(at, at + 1),
            _ => {
                let row = KEYS.iter().find(|r| r.contains(w[at])).map_or("", |r| *r);
                let place = row.find(w[at]).unwrap_or(0);
                let near: Vec<char> = row.char_indices().filter(|(p, _)| p.abs_diff(place) == 1).map(|(_, c)| c).collect();
                w[at] = near.get(dice.below(near.len())).copied().unwrap_or(w[at]);
            }
        }
        words[i] = w.into_iter().collect();
    }
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_look_typed_and_are_always_the_same() {
        let all = of("Show me the new messages from today, please.");
        assert_eq!(all, of("Show me the new messages from today, please."));
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|c| *c == c.to_lowercase() && !c.ends_with('.')), "{all:?}");
        for odd in ["", " ", "?", "नए ईमेल दिखाओ", "ok", "👍", "the"] {
            of(odd).iter().for_each(|c| assert!(!c.trim().is_empty(), "{odd:?}"));
        }
    }
}
