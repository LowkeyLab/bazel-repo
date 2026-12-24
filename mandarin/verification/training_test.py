from pathlib import Path

from mandarin.verification.training import Row, build, replay


def test_verified_contrast() -> None:
    proposals = ["银行|yin2 hang2|银航", "行走自如|xing2 zou3 zi4 ru2|形走自如"]
    forward = ["yin2 hang2", "xing2 zou3 zi4 ru2"]
    reverse = ["银行", "行走自如"]
    rows, counts = build(
        proposals,
        [forward, forward, reverse, reverse],
        {"航": {"hang2"}, "形": {"xing2"}},
        [],
    )
    assert not counts
    assert rows[0]["readings"] == [["yín", "háng"]]
    assert rows[0]["pinyin"] == "yin hang"
    assert rows[0]["negative"] == "银航"
    assert rows[0]["split"] == rows[1]["split"]


def test_reject_unsafe_pairs() -> None:
    proposals = ["银行|yin2 hang2|银航", "行走自如|xing2 zou3 zi4 ru2|形走自如"]
    forward = ["yin2 hang2", "xing2 zou3 zi4 ru2"]
    reverse = ["银行", "行走自如"]
    known = {"航": {"hang2"}, "形": {"xing2"}}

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
