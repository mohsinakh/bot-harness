"""Loads Laya once and calls it. Only this file touches the model.

features(texts)      what Laya's encoder makes of each text; the per-bot classifier in router.py is trained on it
option_scores(...)   Laya's own zero-shot answer, used only to report how much the training helped
"""
from __future__ import annotations

import threading
import time
from pathlib import Path

import numpy as np

LAYERS = (4, 8, 11, 14, 18)  # picked by cross-validation: middle layers beat the last ones on short messages
MAX_TEXT_TOKENS = 200
BATCH = 16


class LayaEngine:
    """Thread-safe. One call runs on the model at a time; a long job lets others in between batches."""

    def __init__(self, model_dir: Path):
        self.model_dir = Path(model_dir)
        self.state = "idle"  # idle | loading | ready | error
        self.detail = "loads on first use"
        self.device = ""
        self._agent = None
        self._load_lock = threading.Lock()
        self._run_lock = threading.Lock()

    def load(self) -> None:
        """Blocks until the model is ready. Raises if it cannot be loaded; the next call tries again."""
        if self._agent is not None:
            return
        with self._load_lock:
            if self._agent is not None:
                return
            self.state, self.detail = "loading", "loading the model (takes about 10 to 20 seconds)"
            start = time.perf_counter()
            try:
                self._agent = self._load()
            except Exception as e:
                self.state, self.detail = "error", f"could not load Laya: {type(e).__name__}: {e}"
                raise
            self.state, self.detail = "ready", f"loaded in {time.perf_counter() - start:.0f} s"

    def _load(self):
        if not (self.model_dir / "model.safetensors").exists():
            raise FileNotFoundError(f"no Laya weights in {self.model_dir}")
        import laya
        import torch

        # Halved on the CPU first, so the full-precision copy never reaches the GPU: 0.7 GB there instead of 1.3 GB.
        agent = laya.load(str(self.model_dir), device="cpu")
        if torch.backends.mps.is_available():
            agent.model.half().to("mps")
            agent.device = torch.device("mps")
        self.device = str(agent.device)
        for text in ("hi", "show me the new messages from today please"):  # the first runs compile GPU code: 2 s
            self._read_features(agent, [text])
        return agent

    def features(self, texts: list[str]) -> np.ndarray:
        """(len(texts), len(LAYERS), 768): the mean over the text's tokens at each layer."""
        self.load()
        return self._read_features(self._agent, texts)

    def _read_features(self, agent, texts: list[str]) -> np.ndarray:
        tok = agent.tok
        items = [{"ids": [tok.cls_token_id, *tok(t, add_special_tokens=False)["input_ids"][:MAX_TEXT_TOKENS],
                          tok.sep_token_id], "markers": [0], "qtype": 0} for t in texts]

        def read(batch, out):
            import torch
            mask = batch["attention_mask"].clone()
            mask[:, 0] = 0                                                    # not [CLS]
            mask[torch.arange(len(mask)), batch["attention_mask"].sum(1) - 1] = 0  # not [SEP]
            layers = torch.stack([out.hidden_states[i] for i in LAYERS], 1).float()
            weights = mask[:, None, :, None].float()
            return (layers * weights).sum(2) / weights.sum(2).clamp(min=1)

        return self._run(agent, items, read)

    def option_scores(self, texts: list[str], instructions: str, options: dict[str, str]) -> np.ndarray:
        """(len(texts), len(options)): Laya's untrained score for each option, in the order of `options`."""
        self.load()
        question = self._agent._to_internal({"type": "choice", "instructions": instructions, "criteria": options})
        items = [self._agent._encode_state(t, ["route"], {"route": question})[0] for t in texts]
        return self._run(self._agent, items, None)

    def _run(self, agent, items: list[dict], read) -> np.ndarray:
        import torch
        from laya.common import collate_items

        rows = [None] * len(items)
        order = sorted(range(len(items)), key=lambda i: len(items[i]["ids"]))
        for start in range(0, len(order), BATCH):
            index = order[start:start + BATCH]
            batch = collate_items([[items[i]] for i in index], agent.tok.pad_token_id)
            keys = ("input_ids", "attention_mask", "marker_pos", "marker_mask", "qtype")
            with self._run_lock, torch.inference_mode():
                batch = {k: batch[k].to(agent.device) for k in keys}
                if read is None:
                    out = agent.model(**batch)[0]
                else:
                    out = read(batch, agent.model.encoder(input_ids=batch["input_ids"],
                                                          attention_mask=batch["attention_mask"],
                                                          output_hidden_states=True))
                out = out.float().cpu().numpy()
            for i, row in zip(index, out):
                rows[i] = row
        return np.stack(rows)
