#!/bin/bash
# Starts the bot harness. Creates .venv on the first run. Another port: HARNESS_PORT=8766 ./run.sh
cd "$(dirname "$0")" || exit 1

if [ ! -x .venv/bin/python ]; then
  if ! command -v python3.12 >/dev/null; then
    echo "Python 3.12 is needed: https://www.python.org/downloads/" >&2
    exit 1
  fi
  echo "First run: creating .venv and installing packages. This takes a few minutes."
  trap 'rm -rf .venv; echo "Set-up was stopped. Run ./run.sh again." >&2; exit 1' INT TERM
  if ! { python3.12 -m venv .venv && .venv/bin/python -m pip install --quiet -r requirements.txt; }; then
    rm -rf .venv
    echo "Installing the packages failed (see above). Run ./run.sh again to retry." >&2
    exit 1
  fi
  trap - INT TERM
fi

exec .venv/bin/python -m harness.server
