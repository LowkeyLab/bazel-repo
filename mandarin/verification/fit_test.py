"""Exercise training data and export contracts without downloading checkpoints."""

import json
import runpy
import sys
from pathlib import Path
from typing import Any
from unittest.mock import MagicMock, patch

import pytest


@pytest.fixture
def trainer() -> dict[str, Any]:
    # These packages live in the separate CPU training environment. Replace
    # their I/O boundaries here. The Rust tests execute real ONNX sessions.
    packages = {
        name: MagicMock()
        for name in (
            "torch",
            "numpy",
            "onnxruntime",
            "onnxruntime.quantization",
            "transformers",
        )
    }
    packages["torch"].nn.Module = object
    packages["numpy"].testing.assert_allclose = MagicMock()
    with patch.dict(sys.modules, packages):
        return runpy.run_path("mandarin/models/fit.py")


def test_alternatives_never_become_negatives(trainer: dict[str, Any]) -> None:
    rows = [
        {
            "hanzi": "喝杯",
            "readings": [["hē", "bēi"]],
            "answers": ["喝杯", "喝碑"],
            "negative": "河北",
            "sessions": ["a", "b", "c", "d"],
        },
        {
            "hanzi": "河北",
            "readings": [["hé", "běi"]],
            "answers": ["河北"],
            "sessions": ["e", "f", "g", "h"],
        },
    ]
    expanded = list(trainer["reverse_positives"](rows))
    assert [r["hanzi"] for r in expanded] == ["喝杯", "喝碑", "河北"]
    assert "negative" not in expanded[1]
    groups = list(trainer["contrasts"](expanded))
    assert len(groups) == 3
    assert groups == list(trainer["contrasts"](expanded))
    for positive, *negatives in groups:
        assert positive in {"喝杯", "喝碑", "河北"}
        assert negatives
        assert not {"喝杯", "喝碑", "河北"}.intersection(negatives)
        assert len(negatives) == len(set(negatives))
    with pytest.raises(ValueError, match="independent reviews"):
        list(trainer["reverse_positives"]([{**rows[0], "sessions": ["a"] * 4}]))
    with pytest.raises(ValueError, match="Unaligned"):
        list(trainer["reverse_positives"]([{**rows[0], "answers": ["喝杯", "喝"]}]))


def test_refuses_validation_data_and_different_token_ids(
    trainer: dict[str, Any], tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    samples = tmp_path / "mandarin/training"
    samples.mkdir(parents=True)
    training = samples / "train-v2.jsonl"
    training.write_text(json.dumps({"split": "validation", "status": "AI-verified"}))
    monkeypatch.chdir(tmp_path)
    with pytest.raises(ValueError, match="verified training"):
        trainer["main"](tmp_path, training)
    with pytest.raises(ValueError, match="verified training"):
        trainer["train_list"](tmp_path)
    row = {
        "split": "train",
        "status": "AI-verified",
        "hanzi": "他",
        "answers": ["他"],
        "sessions": ["a", "b", "c", "d"],
    }
    training.write_text(json.dumps(row))
    (samples / "reverse-extra.jsonl").write_text(json.dumps(row))
    for arch in ["bert", "macbert"]:
        (tmp_path / arch).mkdir()
        (tmp_path / arch / "vocab.txt").write_text(arch)
    with pytest.raises(ValueError, match="identical token IDs"):
        trainer["train_list"](tmp_path, expanded=True)


@pytest.mark.parametrize(
    ("head", "quantize", "sequence"),
    [
        ("reading", True, True),
        ("rank", True, False),
        ("denoise", False, True),
        ("context", False, False),
    ],
)
def test_export_axes_and_quantization(
    trainer: dict[str, Any], tmp_path: Path, head: str, quantize: bool, sequence: bool
) -> None:
    model = MagicMock(return_value={head: MagicMock()})
    runtime = trainer["ort"].InferenceSession
    runtime.return_value.run.return_value = [1.0]
    trainer["export"](model, MagicMock(), MagicMock(), tmp_path / head)
    options = trainer["torch"].onnx.export.call_args.kwargs
    assert options["output_names"] == [head]
    assert options["dynamic_axes"][head] == (
        {0: "batch", 1: "length"} if sequence else {0: "batch"}
    )
    assert trainer["quantize_dynamic"].called == quantize
    assert runtime.call_count == (2 if quantize else 1)
    trainer["np"].testing.assert_allclose.assert_called_once()
    trainer["np"].isfinite.return_value.all.return_value = False
    with pytest.raises(ValueError, match="fp32.onnx"):
        trainer["export"](model, MagicMock(), MagicMock(), tmp_path / head)


def test_encoder_vocabulary_must_match_embeddings(
    trainer: dict[str, Any], tmp_path: Path
) -> None:
    encoder = trainer["BertModel"].from_pretrained.return_value.eval.return_value
    encoder.get_input_embeddings.return_value.num_embeddings = 2
    vocab = tmp_path / "vocab.txt"
    vocab.write_text("他\n他\n")
    with pytest.raises(ValueError, match="Vocabulary"):
        trainer["features"](tmp_path, [], [])
    vocab.write_text("他\n她\n")
    with pytest.raises(ValueError, match="negative"):
        trainer["features"](tmp_path, [{"hanzi": "他"}], [])
    row = {"hanzi": "他", "negative": "她", "readings": [["tā"]]}
    batches = trainer["features"](tmp_path, [row], ["tā"])
    assert len(batches) == 1
    tokens = trainer["torch"].tensor.call_args_list
    assert [call.args[0] for call in tokens] == [[101, 0, 102], [101, 1, 102]]
