"""Fine-tune shared and single-task Chinese encoders. Never read evaluation data."""

import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime as ort
import torch
from onnxruntime.quantization import QuantType, quantize_dynamic
from torch import nn
from transformers import BertForMaskedLM, BertModel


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
        return self.heads(hidden)

    def heads(self, hidden):
        outputs = {}
        if self.reading is not None:
            outputs["reading"] = self.reading(hidden)
        if self.rank is not None:
            outputs["rank"] = self.rank(hidden[:, 0]).squeeze(-1)
        return outputs


def features(checkpoint, rows, labels):
    """Cache the frozen encoder prefix once for all three training runs."""
    # Two tokens contain U+2028. Only LF separates tokens.
    tokens = checkpoint.joinpath("vocab.txt").read_text().removesuffix("\n").split("\n")
    vocab = {token: i for i, token in enumerate(tokens)}
    encoder = BertModel.from_pretrained(
        checkpoint,
        local_files_only=True,
        add_pooling_layer=False,
        attn_implementation="eager",
    ).eval()
    embeddings = encoder.get_input_embeddings().num_embeddings
    if len(tokens) != embeddings or len(vocab) != embeddings:
        raise ValueError("Vocabulary does not match the input embeddings")
    inventory = {label: i for i, label in enumerate(labels)}
    batches = []
    for start in range(0, len(rows), 32):
        group = rows[start : start + 32]
        texts = [r["hanzi"] for r in group] + [r["negative"] for r in group]
        ids = nn.utils.rnn.pad_sequence(
            [torch.tensor([101, *(vocab.get(c, 100) for c in t), 102]) for t in texts],
            batch_first=True,
        )
        mask = ids.ne(0).long()
        targets = torch.full_like(ids[: len(group)], -100)
        for i, row in enumerate(group):
            for j, (char, reading) in enumerate(
                zip(row["hanzi"], row["readings"][0], strict=True), 1
            ):
                if char != reading:
                    targets[i, j] = inventory[reading]
        with torch.no_grad():
            prefix = encoder(
                ids, attention_mask=mask, output_hidden_states=True
            ).hidden_states[-2]
            attention = encoder.get_extended_attention_mask(mask, ids.shape)
        batches.append((ids, mask, prefix, attention, targets))
    return batches


def fit(checkpoint, task, batches, labels):
    torch.manual_seed(3863)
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
    for epoch in range(6):
        total = 0.0
        for index in torch.randperm(len(batches)).tolist():
            ids, mask, prefix, attention, targets = batches[index]
            optimizer.zero_grad()
            count = len(targets)
            size = count if task == "reading" else len(ids)
            hidden = model.encoder.encoder.layer[-1](
                prefix[:size], attention_mask=attention[:size]
            )[0]
            outputs = model.heads(hidden)
            losses = []
            if "reading" in outputs:
                losses.append(
                    nn.functional.cross_entropy(
                        outputs["reading"][:count].transpose(1, 2), targets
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
            total += loss.item()
        print(checkpoint.name, task, epoch + 1, total / len(batches))
    ids, mask, *_ = batches[0]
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
    paths = [fp]
    # The masked language model shares its decoder and input embeddings.
    # Quantizing the decoder also transposes the embedding lookup table.
    if "context" not in expected:
        quantize_dynamic(
            fp, quantized, weight_type=QuantType.QInt8, op_types_to_quantize=["MatMul"]
        )
        paths.append(quantized)
    for path in paths:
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
        batches = features(
            checkpoint, sorted(rows, key=lambda r: len(r["hanzi"])), labels
        )
        for task in ("shared", "reading", "rank"):
            export(*fit(checkpoint, task, batches, labels), checkpoint / task)


class Context(nn.Module):
    """Predict both ends of a masked span of one or two characters."""

    def __init__(self, checkpoint):
        super().__init__()
        self.model = BertForMaskedLM.from_pretrained(
            checkpoint, local_files_only=True, attn_implementation="eager"
        )

    def forward(self, ids, mask):
        hidden = self.model.bert(input_ids=ids, attention_mask=mask).last_hidden_state
        masked = ids.eq(103)
        edges = torch.stack(
            (masked & ~masked.roll(1, 1), masked & ~masked.roll(-1, 1)), dim=1
        )
        selected = torch.bmm(edges.to(hidden.dtype), hidden)
        return {"context": self.model.cls(selected)}


if __name__ == "__main__":
    if sys.argv[2] == "--context":
        torch.set_num_threads(6)
        directory = Path(sys.argv[1]) / "bert"
        sample = torch.tensor([[101, 103, 1024, 102], [101, 103, 103, 102]])
        export(
            Context(directory).eval(),
            sample,
            torch.ones_like(sample),
            directory / "span",
        )
    else:
        main(Path(sys.argv[1]), Path(sys.argv[2]))
