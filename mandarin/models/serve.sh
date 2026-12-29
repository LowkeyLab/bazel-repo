#!/usr/bin/env bash
set -euo pipefail
export MANDARIN_MODEL_DIR="${MANDARIN_MODEL_DIR:-$HOME/.cache/mandarin-v3}"
lib="$MANDARIN_MODEL_DIR/env/lib/python3.12/site-packages/onnxruntime/capi"
export ORT_DYLIB_PATH="${ORT_DYLIB_PATH:-$lib/libonnxruntime.so.1.22.1}"
if [[ ! -r "$ORT_DYLIB_PATH" ]]; then
	echo "Set ORT_DYLIB_PATH to the ONNX Runtime library." >&2
	exit 1
fi
if command -v gcc >/dev/null; then
	cpp=$(gcc -print-file-name=libstdc++.so.6)
	if [[ "$cpp" == /* ]]; then
		export LD_LIBRARY_PATH="${cpp%/*}${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
	fi
fi
verify() {
	local file=$1 manifest=$2 expected actual
	expected=$(awk -v name="$file" '$2 == name {print $1}' "$manifest")
	actual=$(sha256sum "$MANDARIN_MODEL_DIR/$file")
	if [[ -z "$expected" || "${actual%% *}" != "$expected" ]]; then
		echo "Unexpected checksum for $file" >&2
		exit 1
	fi
}
verify inventory.json mandarin/models/SHA256SUMS-v3
verify bert/reading-fp32.onnx mandarin/models/SHA256SUMS-v3
verify bert/vocab.txt mandarin/models/checkpoints.sha256
exec mandarin/server "$@"
