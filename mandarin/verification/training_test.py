import json
from pathlib import Path
from unittest.mock import patch

import pytest

from mandarin.verification.generate import expand_archive, main
from mandarin.verification.training import Row, build, expand, replay, signatures


def example_pair() -> tuple[list[str], list[str], list[str], dict[str, set[str]]]:
    proposals = ["银行|yin2 hang2|银航", "行走自如|xing2 zou3 zi4 ru2|形走自如"]
    forward = ["yin2 hang2", "xing2 zou3 zi4 ru2"]
    reverse = ["银行", "行走自如"]
    return proposals, forward, reverse, {"航": {"hang2"}, "形": {"xing2"}}


def test_verified_contrast() -> None:
    proposals, forward, reverse, known = example_pair()
    rows, counts = build(
        proposals,
        [forward, forward, reverse, reverse],
        known,
        [],
    )
    assert not counts
    assert rows[0]["readings"] == [["yín", "háng"]]
    assert rows[0]["pinyin"] == "yin hang"
    assert rows[0]["negative"] == "银航"
    assert rows[0]["split"] == rows[1]["split"]


def test_reject_unsafe_pairs() -> None:
    proposals, forward, reverse, known = example_pair()

    def rejects(
        reason: str,
        held: tuple[()] | list[Row] = (),
        other: list[str] = forward,
        dictionary: dict[str, set[str]] = known,
        answers: list[str] = reverse,
    ) -> None:
        rows, counts = build(
            proposals, [forward, other, answers, answers], dictionary, held
        )
        assert not rows
        assert counts[reason] >= 1
        assert sum(counts.values()) == 2

    rejects("disagreement", other=["yin2 xing2", "xing2 zou3 zi4 ru2"])
    rejects("dictionary conflict", dictionary={**known, "银": {"jin1"}})
    rejects("invalid negative", answers=["银行|银航", "行走自如"])
    rejects("held out", [{"answers": ["银行。"], "pinyin": "yin hang。"}])
    rejects("held out", [{"answers": ["银行家"], "pinyin": "yin hang jia"}])
    rejects("held out", [{"answers": ["其他"], "pinyin": "yin hang"}])
    forward[0] = "yin2"
    proposals[0] = "银行|yin2|银航"
    rejects("alignment failure")
    forward[0] = "yin2 xing2"
    proposals[0] = "银行|yin2 xing2|银星"
    known["星"] = {"xing1"}
    rejects("no contrast")


def test_replay() -> None:

    root = Path(__file__).parent.parent
    outputs = replay(root, root / "training")
    for name, content in outputs.items():
        assert content == (root / "training" / name).read_text()
    assert outputs["train.jsonl"] and outputs["validation.jsonl"]


def test_alternative_positives_and_repeated_pairs() -> None:
    proposals = [
        "他在银行|ta1 zai4 yin2 hang2|他在银航",
        "行走自如|xing2 zou3 zi4 ru2|形走自如",
    ]
    forward = ["ta1 zai4 yin2 hang2", "xing2 zou3 zi4 ru2"]
    reverse = ["他在银行|她在银行", "行走自如"]
    rows, counts = build(
        proposals * 2,
        [forward * 2, forward * 2, reverse * 2, reverse * 2],
        {"航": {"hang2"}, "形": {"xing2"}},
        [],
    )
    assert counts == {"near duplicate": 2}
    assert len(rows) == 2
    assert set(rows[0]["answers"]) == {"他在银行", "她在银行"}


def test_overlapping_readings_and_mixed_negatives() -> None:
    proposals, forward, reverse, known = example_pair()
    forward[0] = "yin2 hang2|yin2 xing2"
    _, counts = build(proposals, [forward, forward, reverse, reverse], known, [])
    assert counts == {"no contrast": 2}

    proposals[0] = "银行|yin2 hang2|银B"
    forward[0] = "yin2 hang2"
    known["B"] = {"hang2"}
    _, counts = build(proposals, [forward, forward, reverse, reverse], known, [])
    assert counts["invalid negative"] == 1


def test_generate_and_replay(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    root = Path(__file__).parent.parent
    saved = root / "training"
    output = tmp_path / "sample"
    args = ["generate", str(root), str(output)]
    monkeypatch.setattr("sys.argv", [*args, "--generate"])
    sessions = (saved / "sessions.txt").read_text().splitlines()
    responses = [
        (session, (saved / f"{role}.txt").read_text())
        for session, role in zip(
            sessions, ["source", "f1", "f2", "r1", "r2"], strict=True
        )
    ]
    responses.insert(1, ("incomplete", "?"))
    with patch(
        "mandarin.verification.generate.annotate", side_effect=responses
    ) as codex:
        main()
    prompts = [call.args[0] for call in codex.call_args_list]
    assert prompts[1] == prompts[2] == prompts[3]
    assert prompts[4] == prompts[5]
    assert prompts[2].splitlines()[1] == "行人沿河岸散步"
    assert prompts[4].splitlines()[1] == "xing ren yan he an san bu"
    for prompt in prompts[1:]:
        assert "xing2 ren2" not in prompt
        assert "形人" not in prompt
    assert "行人" not in prompts[4]
    assert "xing ren" not in prompts[2]
    for name in ("train.jsonl", "validation.jsonl", "report.json", "sessions.txt"):
        assert (output / name).read_bytes() == (saved / name).read_bytes()

    monkeypatch.setattr("sys.argv", args)
    (output / "sessions.txt").write_text("same\n" * 5)
    with pytest.raises(ValueError, match="independent sessions"):
        main()


def test_incomplete_batches(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    root = Path(__file__).parent.parent
    source = (root / "training/source.txt").read_text()
    for label, proposal in (("source", "?"), ("verification", source)):
        monkeypatch.setattr(
            "sys.argv", ["generate", str(root), str(tmp_path / label), "--generate"]
        )
        with (
            patch(
                "mandarin.verification.generate.annotate",
                side_effect=[("generator", proposal), *[("short", "?")] * 3],
            ),
            pytest.raises(ValueError, match=f"Incomplete {label}"),
        ):
            main()


def test_new_examples_block_negatives_and_all_previous_splits() -> None:
    row: Row = {
        "source": "Tatoeba/1",
        "sessions": list("abcd"),
        "status": "AI-verified",
        "hanzi": "银行开门",
        "pinyin": "yin hang kai men",
        "answers": ["银行开门"],
        "readings": [["yín", "háng", "kāi", "mén"]],
    }
    assert not list(expand([row], [row], {"hang": ["航"]}))
    near = {"answers": ["银航开店"], "pinyin": "yin huang kai dian"}
    assert not list(expand([row], [near], {"hang": ["航"]}))
    outputs = list(expand([row, row], [], {"hang": ["航"]}))
    assert len(outputs) == 1
    assert outputs[0]["negative"] == "银航开门"
    assert not list(expand([dict(row, sessions=list("aabc"))], [], {"hang": ["航"]}))


def test_rebuild_expanded_corpus(tmp_path: Path) -> None:
    root = Path(__file__).parent.parent
    expand_archive(root, tmp_path)
    blocked = set()
    for line in (root / "evaluation/v1/references.jsonl").read_text().splitlines():
        blocked.update(signatures(json.loads(line)))
    for split in ("validation", "train"):
        name = f"{split}-v2.jsonl"
        assert (tmp_path / name).read_bytes() == (root / "training" / name).read_bytes()
        for line in (tmp_path / name).read_text().splitlines():
            row = json.loads(line)
            assert row["split"] == split
            assert row["negative"] not in row["answers"]
            assert len(set(row["sessions"])) == 4
            keys = signatures({**row, "answers": [*row["answers"], row["negative"]]})
            assert not blocked.intersection(keys)
            blocked.update(keys)


def test_extra_reverse_examples_are_verified_and_disjoint() -> None:
    root = Path(__file__).parent.parent
    blocked = set()
    sources = set()
    for name in (
        "evaluation/v1/references.jsonl",
        "training/train-v2.jsonl",
        "training/validation-v2.jsonl",
    ):
        for line in (root / name).read_text().splitlines():
            row = json.loads(line)
            sources.add(row.get("source"))
            blocked.update(
                signatures(
                    {**row, "answers": [*row["answers"], row.get("negative", "")]}
                )
            )
    extra = (root / "training/reverse-extra.jsonl").read_text().splitlines()
    assert extra
    for line in extra:
        row = json.loads(line)
        assert row["split"] == "train" and row["status"] == "AI-verified"
        assert len(row["sessions"]) == len(set(row["sessions"])) == 4
        assert all(row["sessions"])
        assert row["hanzi"] in row["answers"]
        assert all(len(a) == len(row["hanzi"]) for a in row["answers"])
        assert row["source"] not in sources
        sources.add(row["source"])
        keys = signatures(row)
        assert not keys.intersection(blocked)
        blocked.update(keys)


def test_fresh_evaluation_is_independent() -> None:
    root = Path(__file__).parent.parent
    blocked = set()
    sources = set()
    previous = set()
    for name in (
        "evaluation/v1/references.jsonl",
        "training/train.jsonl",
        "training/validation.jsonl",
        "training/train-v2.jsonl",
        "training/validation-v2.jsonl",
        "training/reverse-extra.jsonl",
    ):
        for line in (root / name).read_text().splitlines():
            row = json.loads(line)
            sources.add(row.get("source"))
            previous.update(row.get("sessions", []))
            blocked.update(
                signatures(
                    {**row, "answers": [*row["answers"], row.get("negative", "")]}
                )
            )
    sessions = set()
    fresh = (root / "evaluation/fresh/references.jsonl").read_text().splitlines()
    assert len(fresh) == 1294
    for line in fresh:
        row = json.loads(line)
        assert row["split"] == "validation" and row["status"] == "AI-verified"
        assert len(row["sessions"]) == len(set(row["sessions"])) == 4
        assert all(row["sessions"])
        sessions.update(row["sessions"])
        assert row["source"].startswith("Tatoeba/") and row["owner"]
        assert row["source"] not in sources
        sources.add(row["source"])
        assert row["hanzi"] in row["answers"]
        assert all(len(a) == len(row["hanzi"]) for a in row["answers"])
        keys = signatures(row)
        assert not keys.intersection(blocked)
        blocked.update(keys)
    assert len(sessions) == 80
    assert sessions.isdisjoint(previous)
