//! The last word on a message when Laya runs inside the app: the bot's classifier and Laya's own answer together.
//!
//! The classifier learned from the bot's examples. For its own answer Laya reads the options, each with the examples that are
//! written most like the message. The two make different mistakes. How far to trust them is a small formula that was learned
//! on other bots; it lies next to the weights it belongs to, in decide.json. Weights without that file, such as the original
//! ones, decide with the classifier alone.
//!
//! Laya's own answer takes about 25 times as long as the classifier. So a second small formula in the same file first says how
//! sure the classifier is by itself. Laya is only asked in between: not when that is enough to act, and not when it is so
//! little that the LLM has to decide whatever Laya says. Without that part of the file Laya is always asked.

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

/// The question that Laya was trained with.
pub const QUESTION: &str = "Which option should handle the user's message?";
const NUMBERS: usize = 7;
const QUICK_NUMBERS: usize = 5;

/// How sure the classifier is by itself.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Quick {
    mean: [f64; QUICK_NUMBERS],
    spread: [f64; QUICK_NUMBERS],
    weights: [f64; QUICK_NUMBERS],
    bias: f64,
    /// From this certainty on, the app acts without asking Laya for its own answer.
    limit: f64,
    /// Below this certainty the message goes to the LLM without asking Laya.
    #[serde(default)]
    ask_from: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Certainty {
    /// How much Laya's own answer counts next to the classifier.
    own: f64,
    /// How many examples of each option Laya sees next to the question.
    #[serde(default)]
    pub shown: usize,
    mean: [f64; NUMBERS],
    spread: [f64; NUMBERS],
    weights: [f64; NUMBERS],
    bias: f64,
    /// From this certainty on, the app acts without the LLM.
    limit: f64,
    /// Missing in files that were made before it: then Laya is always asked.
    #[serde(default)]
    quick: Option<Quick>,
}

/// What is decided, how sure that is, and whether it is sure enough.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub probabilities: Vec<f64>,
    pub pick: usize,
    pub certainty: f64,
    pub sure: bool,
}

fn odds(p: f64) -> f64 {
    ((p + 1e-4) / (1.0 - p + 1e-4)).ln()
}

/// The pieces of two to four letters.
fn pieces(text: &str) -> HashSet<String> {
    let letters: Vec<char> = format!(" {} ", crate::text::squeeze(&text.to_lowercase())).chars().collect();
    (2..=4).flat_map(|n| letters.windows(n).map(|w| w.iter().collect::<String>())).collect()
}

/// The `n` examples that are written most like `text`.
pub fn closest<'a>(text: &str, examples: impl Iterator<Item = &'a str>, n: usize) -> Vec<&'a str> {
    if n == 0 {
        return vec![];
    }
    let asked = pieces(text);
    let mut rated: Vec<(f64, &str)> = examples.map(|e| {
        let p = pieces(e);
        (asked.intersection(&p).count() as f64 / ((asked.len() * p.len()) as f64).sqrt(), e)
    }).collect();
    rated.sort_by(|a, b| b.0.total_cmp(&a.0));
    rated.into_iter().take(n).map(|(_, e)| e).collect()
}

/// What an option stands for, with examples, as Laya saw it in the training.
pub fn with_examples(about: &str, examples: &[&str]) -> String {
    const LETTERS: usize = 60;
    if examples.is_empty() {
        return about.into();
    }
    let short: Vec<String> = examples.iter().map(|e| e.chars().take(LETTERS).collect::<String>().trim().to_string()).collect();
    format!("{}. Such as: {}", about.trim_end_matches('.'), short.join("; "))
}

/// The certainty that the numbers stand for, between 0 and 1.
fn weigh(numbers: &[f64], mean: &[f64], spread: &[f64], weights: &[f64], bias: f64) -> f64 {
    let z = numbers.iter().zip(mean).zip(spread).zip(weights).map(|(((n, m), s), w)| (n - m) / s * w).sum::<f64>() + bias;
    1.0 / (1.0 + (-z).exp())
}

fn words(text: &str) -> f64 {
    (text.split_whitespace().count().max(1) as f64).ln()
}

fn best(p: &[f64]) -> usize {
    (0..p.len()).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap_or(0)
}

impl Certainty {
    pub fn read(folder: &Path) -> Option<Certainty> {
        serde_json::from_slice(&std::fs::read(folder.join("decide.json")).ok()?).ok()
    }

    /// The verdict of the classifier alone. None: Laya has to be asked as well.
    pub fn quick(&self, learned: &[f64], text: &str, llm_answer: Option<usize>, accuracy: f64) -> Option<Verdict> {
        let q = self.quick.as_ref()?;
        let pick = best(learned);
        let second = (0..learned.len()).filter(|i| *i != pick).map(|i| learned[i]).fold(0.0, f64::max);
        let numbers = [odds(*learned.get(pick)?), odds(second), f64::from(llm_answer == Some(pick)), words(text), accuracy];
        let certainty = weigh(&numbers, &q.mean, &q.spread, &q.weights, q.bias);
        let sure = certainty >= q.limit;
        (sure || certainty < q.ask_from).then(|| Verdict { probabilities: learned.to_vec(), pick, certainty, sure })
    }

    /// `learned`, `own`: the probability of each option. `accuracy`: how often the classifier was right on held-out examples.
    pub fn judge(&self, learned: &[f64], own: &[f64], text: &str, llm_answer: Option<usize>, accuracy: f64) -> Verdict {
        let both: Vec<f64> = learned.iter().zip(own).map(|(l, o)| (l + 1e-6).ln() + self.own * (o + 1e-4).ln()).collect();
        let top = both.iter().copied().fold(f64::MIN, f64::max);
        let sum: f64 = both.iter().map(|z| (z - top).exp()).sum();
        let probabilities: Vec<f64> = both.iter().map(|z| (z - top).exp() / sum).collect();
        let pick = best(&probabilities);
        let numbers = [
            odds(probabilities[pick]),
            odds(learned[pick]),
            odds(own[pick]),
            f64::from(llm_answer == Some(pick)),
            words(text),
            accuracy,
            f64::from(best(learned) == best(own)),
        ];
        let certainty = weigh(&numbers, &self.mean, &self.spread, &self.weights, self.bias);
        Verdict { probabilities, pick, certainty, sure: certainty >= self.limit }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formula() -> Certainty {
        Certainty { own: 0.5, shown: 0, mean: [0.0; NUMBERS], spread: [1.0; NUMBERS], weights: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0], bias: 0.0, limit: 0.9, quick: None }
    }

    #[test]
    fn both_together_decide() {
        let v = formula().judge(&[0.9, 0.1], &[0.8, 0.2], "show my mail", None, 0.9);
        assert!(v.pick == 0 && v.sure && v.probabilities[0] > 0.9 && (v.probabilities.iter().sum::<f64>() - 1.0).abs() < 1e-9, "{v:?}");
        let v = formula().judge(&[0.55, 0.45], &[0.1, 0.9], "show my mail", None, 0.9);
        assert!(v.pick == 1 && !v.sure, "Laya's own answer turns a close decision, and it is not sure: {v:?}");
    }

    #[test]
    fn laya_is_only_asked_in_between() {
        assert_eq!(formula().quick(&[0.99, 0.01], "show my mail", None, 0.9), None, "without the second formula Laya is always asked");
        let quick = Quick { mean: [0.0; QUICK_NUMBERS], spread: [1.0; QUICK_NUMBERS], weights: [1.0, 0.0, 0.0, 0.0, 0.0], bias: 0.0, limit: 0.95, ask_from: 0.6 };
        let formula = Certainty { quick: Some(quick), ..formula() };
        let v = formula.quick(&[0.01, 0.99], "show my mail", None, 0.9).unwrap();
        assert!(v.pick == 1 && v.sure && (v.certainty - 0.99).abs() < 1e-3, "{v:?}");
        assert_eq!(formula.quick(&[0.1, 0.9], "show my mail", None, 0.9), None);
        assert!(!formula.quick(&[0.45, 0.55], "show my mail", None, 0.9).unwrap().sure, "the LLM decides anyway");
    }

    #[test]
    fn the_closest_examples_are_shown() {
        let examples = ["show my mail", "delete the last one", "Delete it", "what's new"];
        assert_eq!(closest("pls delete this", examples.into_iter(), 2), ["Delete it", "delete the last one"]);
        assert_eq!(with_examples("The user wants a mail removed.", &["Delete it", "x"]), "The user wants a mail removed. Such as: Delete it; x");
        assert_eq!(with_examples("Anything else.", &[]), "Anything else.");
    }

    #[test]
    fn a_folder_without_the_file_has_no_formula() {
        assert_eq!(Certainty::read(Path::new("/nowhere")), None);
    }
}
