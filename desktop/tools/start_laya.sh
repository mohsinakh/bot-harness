#!/bin/sh
# Starts the Laya of this project for the desktop app, at http://127.0.0.1:8000. Stop it with Ctrl+C.
# Needs the .venv of the Python harness and the weights next to the repository, or in HARNESS_LAYA_DIR.
cd "$(dirname "$0")/../.." || exit 1
weights="${HARNESS_LAYA_DIR:-$(cd .. && pwd)/laya-multilingual}"
[ -f "$weights/model.safetensors" ] || { echo "No Laya weights in $weights"; exit 1; }
export LAYA_EXTRA_MODELS="{\"english\": \"$weights\", \"multilingual\": \"$weights\"}"
export LAYA_MODELS=multilingual LAYA_VEGA_DEFAULT=0 LAYA_HOST=127.0.0.1 LAYA_PORT=8000 HF_HUB_OFFLINE=1
exec .venv/bin/laya-serve
