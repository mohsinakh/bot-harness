"""Makes laya/tests/tiny: a very small model with random weights in Laya's form, and what Laya's Python side makes of a few
texts with it, layer by layer and as Laya's own answer. The Rust version is tested against that everywhere, also where the
real weights are not at hand.

    ../.venv/bin/python tools/tiny_laya.py        needs the .venv of the Python harness
"""
import json
from pathlib import Path

import torch
from laya.common import DecisionModel
from safetensors.torch import save_file
from tokenizers import Tokenizer
from transformers import ModernBertConfig, ModernBertModel

OUT = Path(__file__).resolve().parent.parent / "laya/tests/tiny"
WORDS = ["show", "new", "messages", "mail", "the", "from", "today", "delete", "add", "find"]
QUESTION, OPTIONS = "Which one fits?", [["add", "add to the messages"], ["find", ""], ["delete", "delete the mail from today"]]
TEXTS = ["show me the new messages from today", "hi", "", "Ünï 👍 mail", "add  two\n\nlines <mask> x", " ".join(["find the mail from today"] * 14)]


def tokenizer() -> dict:
    """The rules of Laya's own tokenizer, with a few words instead of 256,000."""
    vocab = {w: i for i, w in enumerate(["<pad>", "<eos>", "<bos>", "<unk>", "<mask>", "\n\n"])}
    for piece in [f"<0x{b:02X}>" for b in range(256) if b != 9] + ["\t", "▁"] + [chr(c) for c in range(97, 123)]:
        vocab.setdefault(piece, len(vocab))
    merges = []
    for word in ["▁" + w for w in WORDS]:
        for end in range(2, len(word) + 1):
            pair = [word[: end - 1], word[end - 1]]
            vocab.setdefault(word[:end], len(vocab))
            if pair not in merges:
                merges.append(pair)
    added = [{"id": vocab[w], "content": w, "single_word": False, "lstrip": w == "<mask>", "rstrip": False, "normalized": False,
              "special": w != "\n\n"} for w in list(vocab)[:6]]
    return {"version": "1.0", "truncation": None, "padding": None, "added_tokens": added,
            "normalizer": {"type": "Replace", "pattern": {"String": " "}, "content": "▁"},
            "pre_tokenizer": {"type": "Metaspace", "replacement": "▁", "prepend_scheme": "always", "split": True},
            "post_processor": None, "decoder": None,
            "model": {"type": "BPE", "dropout": None, "unk_token": "<unk>", "continuing_subword_prefix": None,
                      "end_of_word_suffix": None, "fuse_unk": True, "byte_fallback": True, "ignore_merges": False,
                      "vocab": vocab, "merges": merges}}


def main() -> None:
    torch.manual_seed(1)
    for folder in ("encoder", "tokenizer"):
        (OUT / folder).mkdir(parents=True, exist_ok=True)
    rules = tokenizer()
    (OUT / "tokenizer/tokenizer.json").write_text(json.dumps(rules, ensure_ascii=False), encoding="utf-8")
    kinds = ["full_attention" if i % 3 == 0 else "sliding_attention" for i in range(15)]
    config = ModernBertConfig(vocab_size=len(rules["model"]["vocab"]), hidden_size=32, num_hidden_layers=15, num_attention_heads=2,
                              intermediate_size=48, local_attention=16, layer_types=kinds, pad_token_id=0, initializer_range=0.2,
                              rope_parameters={k: {"rope_theta": 160000.0, "rope_type": "default"} for k in set(kinds)})
    model = ModernBertModel(config).half().float().eval()  # halved like the file, calculated in full
    whole = DecisionModel(model, dropout=0.0)
    whole.scorer[3].weight.data *= 60  # else every option is about as likely
    whole = whole.half().float().eval()
    save_file({k: v.half().contiguous() for k, v in whole.state_dict().items() if not k.startswith(("act_head", "temperature"))}, OUT / "model.safetensors")
    keep = ("hidden_size", "num_attention_heads", "num_hidden_layers", "intermediate_size", "norm_eps", "local_attention", "layer_types", "rope_parameters")
    (OUT / "encoder/config.json").write_text(json.dumps({k: getattr(config, k) for k in keep}))
    read, rows = Tokenizer.from_file(str(OUT / "tokenizer/tokenizer.json")), []
    for text in TEXTS:
        ids = read.encode(text, add_special_tokens=False).ids
        x = torch.tensor([[2, *ids[:200], 1]])
        with torch.inference_mode():
            layers = model(input_ids=x, attention_mask=torch.ones_like(x), output_hidden_states=True).hidden_states
        means = [layers[i][0, 1:-1].mean(0) if ids else torch.zeros(32) for i in (1, 8, 14)]
        rows.append({"text": text, "ids": ids, "layers": [round(float(v), 5) for v in torch.cat(means)]})
    (OUT / "golden.json").write_text(json.dumps(rows, ensure_ascii=False), encoding="utf-8")
    word = lambda t: read.encode(t.replace("<mask>", " "), add_special_tokens=False).ids
    asked, marks, answers = [2, *word("choice question: " + QUESTION), 1], [], []
    for name, about in OPTIONS:
        marks.append(len(asked))
        asked += [4, *word(f" {name}: {about}" if about else f" {name}")[:48]]
    for text in TEXTS:
        x = torch.tensor([[*asked, 1, *word(text)[:200], 1]])
        with torch.inference_mode():
            scores = whole(x, torch.ones_like(x), torch.tensor([marks]), torch.ones(1, len(marks)).bool(), torch.tensor([0]))[0]
        answers.append({"text": text, "probabilities": [round(float(v), 5) for v in scores[0].softmax(-1)]})
    (OUT / "answers.json").write_text(json.dumps({"question": QUESTION, "options": OPTIONS, "answers": answers}, ensure_ascii=False), encoding="utf-8")


if __name__ == "__main__":
    main()
