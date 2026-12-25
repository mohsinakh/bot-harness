//! Laya's encoder (mmBERT, a ModernBERT) in plain Rust: a text goes in, and what the inner layers made of it comes out.
//!
//! The weights stay where they are, in Laya's own `model.safetensors`, and are read through a memory map: nothing is
//! converted or copied to memory first, so opening takes milliseconds and the system can take the memory back at any time.
//! Only the layers that are asked for are run. The numbers are checked against Laya's Python version in tests/golden.rs.

mod answer;
mod crew;
mod encoder;
mod maths;
mod tokens;

use std::path::Path;

pub use answer::Question;
pub use crew::Crew;
pub use encoder::Encoder;
pub use tokens::Tokens;

/// A longer text is cut: what a message wants stands at its start.
const MAX_TOKENS: usize = 200;
/// How many texts are read at once. More take more memory and are not faster.
const TOGETHER: usize = 16;

pub struct Laya {
    tokens: Tokens,
    encoder: Encoder,
    head: Option<answer::Head>,
}

impl Laya {
    /// `folder`: Laya's download, with model.safetensors, encoder/config.json and tokenizer/tokenizer.json.
    /// `cache`: a file for the tokenizer's tables. It is made on the first start, which takes about a second.
    pub fn open(folder: &Path, cache: &Path) -> Result<Laya, String> {
        let tokens = Tokens::open(&folder.join("tokenizer/tokenizer.json"), cache)?;
        let encoder = Encoder::open(folder)?;
        Ok(Laya { tokens, head: answer::Head::open(&encoder), encoder })
    }

    /// The size of one layer's answer.
    pub fn size(&self) -> usize {
        self.encoder.size()
    }

    pub fn layers(&self) -> usize {
        self.encoder.layers()
    }

    /// `options`: a name and what it stands for. `room`: the most tokens that the question may take with its options.
    pub fn question(&self, question: &str, options: &[(String, String)], room: usize) -> Question {
        Question::new(&self.tokens, question, options, room)
    }

    /// Laya's own answer: for each text, how likely each option is. None when the weights cannot do that.
    pub fn answer<T: AsRef<str>>(&self, question: &Question, texts: &[T]) -> Option<Vec<Vec<f32>>> {
        let head = self.head.as_ref()?;
        let ids: Vec<Vec<u32>> = texts.iter().map(|t| {
            let mut ids = self.tokens.ids(&t.as_ref().replace(self.tokens.mask_word(), " "));
            ids.truncate(MAX_TOKENS);
            ids
        }).collect();
        Some(Crew::with(maths::cores(), |crew| head.answer(crew, &self.encoder, question, &ids)))
    }

    /// For each text and each of the `layers` (1 = after the first one), the mean over the text's tokens, one after the other.
    pub fn read<T: AsRef<str>>(&self, texts: &[T], layers: &[usize]) -> Vec<Vec<f32>> {
        let ids: Vec<Vec<u32>> = texts.iter().map(|t| {
            let mut ids = self.tokens.ids(t.as_ref());
            ids.truncate(MAX_TOKENS);
            self.tokens.framed(&ids)
        }).collect();
        Crew::with(maths::cores(), |crew| ids.chunks(TOGETHER).flat_map(|part| self.encoder.read(crew, part, layers)).collect())
    }
}
