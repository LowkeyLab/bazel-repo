"""Fine-tune shared and single-task Chinese encoders. Never read evaluation data."""

import json
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import NotRequired, TypedDict

# train.sh runs in the pinned training environment in requirements.txt.
# The Bazel type checker has no access to those external packages.
import numpy as np  # ty: ignore[import-not-found]
import onnxruntime as ort  # ty: ignore[import-not-found]
import torch  # ty: ignore[import-not-found]
from onnxruntime.quantization import QuantType, quantize_dynamic  # ty: ignore[import-not-found]
from torch import nn  # ty: ignore[import-not-found]
from transformers import BertForMaskedLM, BertModel  # ty: ignore[import-not-found]


class TrainingRow(TypedDict):
    split: str
    status: str
    hanzi: str
    readings: list[list[str]]
    answers: list[str]
    sessions: list[str]
    negative: NotRequired[str]


Batch = tuple[torch.Tensor, torch.Tensor, torch.Tensor, torch.Tensor, torch.Tensor]


class Conversion(nn.Module):
    def __init__(self, checkpoint: Path, task: str, classes: int) -> None:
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

    def forward(self, ids: torch.Tensor, mask: torch.Tensor) -> dict[str, torch.Tensor]:
        hidden = self.encoder(input_ids=ids, attention_mask=mask).last_hidden_state
        return self.heads(hidden)

    def heads(self, hidden: torch.Tensor) -> dict[str, torch.Tensor]:
        outputs = {}
        if self.reading is not None:
            outputs["reading"] = self.reading(hidden)
        if self.rank is not None:
            outputs["rank"] = self.rank(hidden[:, 0]).squeeze(-1)
        return outputs


def features(
    checkpoint: Path, rows: list[TrainingRow], labels: list[str]
) -> list[Batch]:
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
        texts = [r["hanzi"] for r in group]
        for row in group:
            if "negative" not in row:
                raise ValueError("Missing negative example")
            texts.append(row["negative"])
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


def fit(
    checkpoint: Path, task: str, batches: list[Batch], labels: list[str]
) -> tuple[Conversion, torch.Tensor, torch.Tensor]:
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


def export(
    model: nn.Module, ids: torch.Tensor, mask: torch.Tensor, prefix: Path
) -> None:
    with torch.no_grad():
        expected = model(ids, mask)
    sequence = {0: "batch", 1: "length"}
    axes = {"ids": sequence, "mask": sequence}
    for name in expected:
        axes[name] = sequence if name in ("reading", "denoise") else {0: "batch"}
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
    if "context" not in expected and "denoise" not in expected:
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


def main(root: Path, training: Path) -> None:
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

    def __init__(self, checkpoint: Path) -> None:
        super().__init__()
        self.model = BertForMaskedLM.from_pretrained(
            checkpoint, local_files_only=True, attn_implementation="eager"
        )

    def forward(self, ids: torch.Tensor, mask: torch.Tensor) -> dict[str, torch.Tensor]:
        hidden = self.model.bert(input_ids=ids, attention_mask=mask).last_hidden_state
        masked = ids.eq(103)
        edges = torch.stack(
            (masked & ~masked.roll(1, 1), masked & ~masked.roll(-1, 1)), dim=1
        )
        selected = torch.bmm(edges.to(hidden.dtype), hidden)
        return {"context": self.model.cls(selected)}


class Denoise(Context):
    """Score all positions with the original MacBERT correction head."""

    def forward(self, ids: torch.Tensor, mask: torch.Tensor) -> dict[str, torch.Tensor]:
        return {"denoise": self.model(input_ids=ids, attention_mask=mask).logits}


class ListRanker(nn.Module):
    """Predict sentence quality from contextual token error logits."""

    def __init__(self, checkpoint: Path) -> None:
        super().__init__()
        self.encoder = BertModel.from_pretrained(
            checkpoint,
            local_files_only=True,
            add_pooling_layer=False,
            attn_implementation="eager",
        )
        self.encoder.requires_grad_(False)
        self.encoder.encoder.layer[-1].requires_grad_(True)
        self.errors = nn.Linear(768, 1)

    def score(self, hidden: torch.Tensor, ids: torch.Tensor) -> torch.Tensor:
        logits = self.errors(hidden).squeeze(-1)
        return logits.masked_fill(ids.le(102), -100.0)

    def forward(self, ids: torch.Tensor, mask: torch.Tensor) -> dict[str, torch.Tensor]:
        hidden = self.encoder(input_ids=ids, attention_mask=mask).last_hidden_state
        errors = self.score(hidden, ids)
        return {"rank": -torch.logsumexp(errors, dim=1)}


def contrasts(rows: list[TrainingRow]) -> Iterator[list[str]]:
    # Only use readings from the training split. Swaps are synthetic, so
    # exclude all accepted variants and never use them as positive labels.
    import random
    import unicodedata
    from collections import Counter, defaultdict

    rng = random.Random(3863)

    def plain(reading: str) -> str:
        return "".join(
            c
            for c in unicodedata.normalize("NFD", reading)
            if c not in "\u0300\u0301\u0304\u030c"
        )

    sounds: defaultdict[str, Counter[str]] = defaultdict(Counter)
    accepted = {answer for row in rows for answer in row["answers"]}
    for row in rows:
        for c, sound in zip(row["hanzi"], row["readings"][0], strict=True):
            if c != sound:
                sounds[plain(sound)][c] += 1
    for row in sorted(rows, key=lambda r: len(r["hanzi"])):
        text = row["hanzi"]
        group: list[str] = [text]
        negative = row.get("negative")
        if negative and negative not in accepted:
            group.append(negative)
        edits: list[tuple[int, str]] = []
        for i, (c, sound) in enumerate(zip(text, row["readings"][0], strict=True)):
            for other, _ in sounds[plain(sound)].most_common(10):
                if c != other:
                    edits.append((i, other))
        rng.shuffle(edits)
        for i, other in edits:
            alt = text[:i] + other + text[i + 1 :]
            if alt not in accepted and alt not in group:
                group.append(alt)
            if len(group) == 8:
                break
        if len(group) > 1:
            yield group


def reverse_positives(rows: list[TrainingRow]) -> Iterator[TrainingRow]:
    """Use every agreed reconstruction, without assigning it a tone label."""
    for row in rows:
        if len(set(row["sessions"])) != 4 or row["hanzi"] not in row["answers"]:
            raise ValueError("Missing independent reviews")
        for text in row["answers"]:
            if len(text) != len(row["hanzi"]):
                raise ValueError("Unaligned alternative")
            # The ranker only needs the unmarked syllable. Alternative
            # characters can have different tones from the source.
            item: TrainingRow = {**row, "hanzi": text}
            if text != row["hanzi"]:
                item.pop("negative", None)
            yield item


def train_list(root: Path, expanded: bool = False) -> None:
    torch.manual_seed(3863)
    torch.set_num_threads(6)
    checkpoint = root / "macbert"
    rows = [
        json.loads(line)
        for line in Path("mandarin/training/train-v2.jsonl").read_text().splitlines()
    ]
    if expanded:
        rows.extend(
            json.loads(line)
            for line in Path("mandarin/training/reverse-extra.jsonl")
            .read_text()
            .splitlines()
        )
        rows = list(reverse_positives(rows))
        print("Verified reverse positives", len(rows))
    if not all(r["split"] == "train" and r["status"] == "AI-verified" for r in rows):
        raise ValueError("Expected verified training data")
    tokens = (checkpoint / "vocab.txt").read_text().removesuffix("\n").split("\n")
    if (checkpoint / "vocab.txt").read_bytes() != (
        root / "bert/vocab.txt"
    ).read_bytes():
        raise ValueError("Reranking requires identical token IDs")
    vocab = {s: i for i, s in enumerate(tokens)}
    model = ListRanker(checkpoint).eval()
    groups = list(contrasts(rows))
    print("Groups", len(groups), "negatives", sum(len(g) - 1 for g in groups))
    batches = []
    for start in range(0, len(groups), 8):
        block = groups[start : start + 8]
        sizes = [len(g) for g in block]
        ids = nn.utils.rnn.pad_sequence(
            [
                torch.tensor([101, *(vocab.get(c, 100) for c in t), 102])
                for g in block
                for t in g
            ],
            batch_first=True,
        )
        mask = ids.ne(0).long()
        with torch.no_grad():
            prefix = model.encoder(
                ids, attention_mask=mask, output_hidden_states=True
            ).hidden_states[-2]
            attention = model.encoder.get_extended_attention_mask(mask, ids.shape)
        batches.append((ids, mask, prefix, attention, sizes))
    layer = model.encoder.encoder.layer[-1]
    opt = torch.optim.AdamW(
        [
            {"params": layer.parameters(), "lr": 0.00003},
            {"params": model.errors.parameters(), "lr": 0.001},
        ]
    )
    for epoch in range(4):
        total = 0.0
        for j in torch.randperm(len(batches)).tolist():
            ids, mask, prefix, attention, sizes = batches[j]
            opt.zero_grad()
            errors = model.score(layer(prefix, attention_mask=attention)[0], ids)
            scores = -torch.logsumexp(errors, dim=1)
            loss = torch.stack(
                [-g.log_softmax(0)[0] for g in scores.split(sizes)]
            ).mean()
            gold = torch.cat([g[:1].expand_as(g) for g in ids.split(sizes)])
            active = ids.gt(102)
            loss = loss + nn.functional.binary_cross_entropy_with_logits(
                errors[active],
                ids.ne(gold)[active].float(),
                pos_weight=torch.tensor(5.0),
            )
            if not torch.isfinite(loss):
                raise ValueError("Invalid ranking loss")
            loss.backward()
            opt.step()
            total += loss.item()
        print("Listwise epoch", epoch + 1, total / len(batches))
    export(model, *batches[0][:2], checkpoint / ("expanded" if expanded else "list"))


if __name__ == "__main__":
    if sys.argv[2] in ("--list", "--expanded"):
        train_list(Path(sys.argv[1]), sys.argv[2] == "--expanded")
    elif sys.argv[2] == "--denoise":
        torch.set_num_threads(6)
        directory = Path(sys.argv[1]) / "macbert"
        sample = torch.tensor([[101, 704, 1744, 102], [101, 100, 103, 102]])
        export(
            Denoise(directory).eval(),
            sample,
            torch.ones_like(sample),
            directory / "denoise",
        )
    elif sys.argv[2] == "--context":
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
