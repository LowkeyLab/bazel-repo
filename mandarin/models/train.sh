#!/usr/bin/env bash
set -euo pipefail
if [[ ${2:-} == --list ]]; then
	exec "$1/env/bin/python" -u mandarin/models/fit.py "$1" --list
fi
if [[ ${2:-} == --context ]]; then
	exec "$1/env/bin/python" -u mandarin/models/fit.py "$1" --context
fi
mandarin/inventory >"$1/inventory.json"
exec "$1/env/bin/python" -u mandarin/models/fit.py "$1" mandarin/training/train-v2.jsonl
