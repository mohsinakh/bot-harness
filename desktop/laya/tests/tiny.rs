//! A very small model with random weights, against what Laya's Python side makes of it (tools/tiny_laya.py).

use std::path::{Path, PathBuf};

use laya::{Laya, Tokens};
use serde::Deserialize;

#[derive(Deserialize)]
struct Row {
    text: String,
    ids: Vec<u32>,
    layers: Vec<f32>,
}

fn tiny() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/tiny")
}

fn cache(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("laya-test-{}", std::process::id())).join(name)
}

fn golden() -> Vec<Row> {
    serde_json::from_slice(&std::fs::read(tiny().join("golden.json")).unwrap()).unwrap()
}

#[test]
fn texts_become_the_same_tokens() {
    let file = cache("tokens.bin");
    let source = tiny().join("tokenizer/tokenizer.json");
    for again in [false, true] { // made, and then read back
        assert_eq!(file.exists(), again);
        let tokens = Tokens::open(&source, &file).unwrap();
        for row in golden() {
            assert_eq!(tokens.ids(&row.text), row.ids, "{:?}", row.text);
        }
    }
    std::fs::write(&file, b"something else").unwrap();
    assert_eq!(Tokens::open(&source, &file).unwrap().ids("hi").len(), 3, "a broken file is made again");
}

#[test]
fn layers_say_the_same() {
    let laya = Laya::open(&tiny(), &cache("layers.bin")).unwrap();
    let rows = golden();
    let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
    let together = laya.read(&texts, &[1, 8, 14]);
    for (row, together) in rows.iter().zip(&together) {
        // Alone it is short, and short texts are read in half precision on ARM.
        let alone = &laya.read(&[&row.text], &[1, 8, 14])[0];
        for (got, most) in [(together, 2e-3), (alone, 2e-2)] {
            let off = got.iter().zip(&row.layers).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt();
            let size = row.layers.iter().map(|b| b * b).sum::<f32>().sqrt();
            assert!(got.len() == row.layers.len() && off <= most * size.max(0.01), "{:?} is off by {off} of {size}", row.text);
        }
    }
}

#[test]
fn a_folder_without_laya_says_what_is_missing() {
    let e = Laya::open(&std::env::temp_dir(), &cache("none.bin")).err().unwrap();
    assert!(e.contains("tokenizer is not there"), "{e}");
}
