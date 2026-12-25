"""Records what Laya's Python side makes of many texts, for laya/examples/compare.rs. Full precision on the processor.

    ../.venv/bin/python tools/record_laya.py <file>        needs the .venv of the Python harness and the weights
"""
import json
import random
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))

import laya  # noqa: E402
import torch  # noqa: E402

from harness import config  # noqa: E402

ODD = ["", " ", "  a  b ", "\n\nx\n", "a\tb\t\tc", "<b>bold</b> <h1>x", "<mask> hi <eos>", "  <mask>", "Ünïcödé ÅÄÖ", "मुझे नए ईमेल दिखाओ",
       "新しいメールを見せて", "رسائل جديدة", "👩‍👩‍👧‍👦 family", "\u200bzero\u00a0nbsp", "\x00\x01ctrl", "𓀀𓂀 ancient", "a▁b ▁▁c", "₹500 chai",
       "1234567890.55", "foo_bar-baz/qux@x.com", "<unused5>[@BOS@]", "[toxicity=0]"]
POOL = [*"abc deXYZ 019.,!?▁\n\t<>é न新👍\u0300ß", "  ", "the", "ing", "\n\n", "<b>", "</td>"]


def main(out: str) -> None:
    texts = [t for f in sorted((ROOT / "tests/router_eval/bots").glob("*.json"))
             for part in json.loads(f.read_text(encoding="utf-8")).values() if isinstance(part, dict)
             for value in part.values() for t in ([value] if isinstance(value, str) else value)]
    long = " ".join(["the quick brown fox jumps over the lazy dog"] * 22)
    dice = random.Random(1)
    mixed = ["".join(dice.choice(POOL) for _ in range(dice.randint(1, 30))) for _ in range(1500)]
    agent = laya.load(str(config.LAYA_DIR), device="cpu")
    model, tok, rows = agent.model.float().eval(), agent.tok, []
    for i, text in enumerate([*texts, long, *ODD, *mixed]):
        ids = tok(text, add_special_tokens=False)["input_ids"]
        row = {"text": text, "ids": ids, "layers": None}
        if ids and (i % 5 == 0 or text in (long, *ODD)) and i < len(texts) + 1 + len(ODD):
            x = torch.tensor([[2, *ids[:200], 1]])
            with torch.inference_mode():
                hidden = model.encoder(input_ids=x, attention_mask=torch.ones_like(x), output_hidden_states=True).hidden_states
            row["layers"] = [float(f"{v:.6g}") for n in (8, 11, 14) for v in hidden[n][0, 1:-1].mean(0)]
        rows.append(row)
    Path(out).write_text(json.dumps(rows, ensure_ascii=False), encoding="utf-8")
    print(len(rows), "texts,", sum(r["layers"] is not None for r in rows), "with layers")


if __name__ == "__main__":
    main(sys.argv[1])
