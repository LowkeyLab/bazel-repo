"""Fine-tune shared and single-task Chinese encoders. Never read evaluation data."""

import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort
import torch
from onnxruntime.quantization import QuantType, quantize_dynamic
from torch import nn
from transformers import BertModel


class Conversion(nn.Module):
    def __init__(self, checkpoint, task, classes):
        super().__init__()
        self.encoder = BertModel.from_pretrained(
            checkpoint,
            local_files_only=True,
            add_pooling_layer=False,
            attn_implementation="eager",
        )
        self.encoder.requires_grad_(False)
        self.encoder.encoder.layer[-1].requires_grad_(True)
        self.reading = nn.Linear(768, classes) if task != "rank" else None
        self.rank = nn.Linear(768, 1) if task != "reading" else None

    def forward(self, ids, mask):
        hidden = self.encoder(input_ids=ids, attention_mask=mask).last_hidden_state
        outputs = {}
        if self.reading is not None:
            outputs["reading"] = self.reading(hidden)
        if self.rank is not None:
            outputs["rank"] = self.rank(hidden[:, 0]).squeeze(-1)
        return outputs


def fit(checkpoint, task, rows, labels):
    torch.manual_seed(3863)
    tokens = checkpoint.joinpath("vocab.txt").read_text().splitlines()
    vocab = {token: i for i, token in enumerate(tokens)}
    texts = [r["hanzi"] for r in rows] + [r["negative"] for r in rows]
    ids = nn.utils.rnn.pad_sequence(
        [torch.tensor([101, *(vocab.get(c, 100) for c in t), 102]) for t in texts],
        batch_first=True,
    )
    mask = ids.ne(0).long()
    targets = torch.full_like(ids[: len(rows)], -100)
    for i, row in enumerate(rows):
        for j, reading in enumerate(row["readings"][0], 1):
            targets[i, j] = labels.index(reading)
    model = Conversion(checkpoint, task, len(labels))
    optimizer = torch.optim.AdamW(
        [
            {"params": model.encoder.encoder.layer[-1].parameters(), "lr": 0.00005},
            {
                "params": [
                    p
                    for n, p in model.named_parameters()
                    if not n.startswith("encoder.")
                ],
                "lr": 0.003,
            },
        ]
    )
    model.eval()
    for step in range(24):
        optimizer.zero_grad()
        outputs = model(ids, mask)
        losses = []
        if "reading" in outputs:
            losses.append(
                nn.functional.cross_entropy(
                    outputs["reading"][: len(rows)].transpose(1, 2), targets
                )
            )
        if "rank" in outputs:
            positive, negative = outputs["rank"].chunk(2)
            losses.append(nn.functional.softplus(negative - positive).mean())
        loss = torch.stack(losses).sum()
        if not torch.isfinite(loss):
            raise ValueError("Nonfinite training loss")
        loss.backward()
        optimizer.step()
        if step in (0, 23):
            print(checkpoint.name, task, step, [x.item() for x in losses])
    return model, ids, mask


def export(model, ids, mask, prefix):
    with torch.no_grad():
        expected = model(ids, mask)
    sequence = {0: "batch", 1: "length"}
    axes = {"ids": sequence, "mask": sequence}
    for name in expected:
        axes[name] = sequence if name == "reading" else {0: "batch"}
    fp = str(prefix) + "-fp32.onnx"
    quantized = str(prefix) + "-int8.onnx"
    torch.onnx.export(
        model,
        (ids, mask),
        fp,
        input_names=["ids", "mask"],
        output_names=list(expected),
        dynamic_axes=axes,
        opset_version=17,
        dynamo=False,
    )
    quantize_dynamic(
        fp, quantized, weight_type=QuantType.QInt8, op_types_to_quantize=["MatMul"]
    )
    for path in [fp, quantized]:
        options = ort.SessionOptions()
        options.intra_op_num_threads = 4
        session = ort.InferenceSession(
            path, options, providers=["CPUExecutionProvider"]
        )
        actual = session.run(None, {"ids": ids.numpy(), "mask": mask.numpy()})
        for name, value in zip(expected, actual, strict=True):
            if not np.isfinite(value).all():
                raise ValueError(path)
            if path == fp:
                np.testing.assert_allclose(
                    value, expected[name].numpy(), atol=0.001, rtol=0.001
                )
        del session
        print("Verified", path)


def main(root, training):
    torch.set_num_threads(6)
    rows = [json.loads(line) for line in training.read_text().splitlines()]
    if not all(r["split"] == "train" and r["status"] == "AI-verified" for r in rows):
        raise ValueError("Expected verified training data")
    labels = json.loads((root / "inventory.json").read_text())
    for architecture in ("bert", "macbert"):
        checkpoint = root / architecture
        for task in ("shared", "reading", "rank"):
            export(*fit(checkpoint, task, rows, labels), checkpoint / task)


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
