#!/usr/bin/env bash
set -euo pipefail
mandarin/inventory >"$1/inventory.json"
exec "$1/env/bin/python" -u mandarin/models/fit.py "$1" mandarin/training/train-v2.jsonl
