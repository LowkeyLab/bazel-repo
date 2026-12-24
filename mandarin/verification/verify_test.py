import json
import subprocess
from pathlib import Path
from unittest.mock import patch

import pytest

from mandarin.verification.verify import Candidate, Vote, blind_input, decide, main


def test_blind_inputs() -> None:
    row = Candidate("34", "owner", "銀行。", "银行。", "editor", "Yin2hang2 .")
    assert blind_input(row, "forward") == "银行。"
    assert blind_input(row, "reverse") == "yin hang。"


def test_independent_agreement_checks_the_source_and_each_answer() -> None:

    row = Candidate("34", "owner", "銀行。", "银行。", "editor", "Yin2hang2 .")
    votes = [
        Vote("a", "yin2 hang2"),
        Vote("b", "yin2 hang2"),
        Vote("c", "银行。"),
        Vote("d", "银行。"),
    ]
    known = {"银": {"yin2"}, "行": {"hang2", "xing2"}}
    result = decide(row, votes, known)
    assert result["status"] == "AI-verified"
    assert result["readings"] == [["yín", "háng", "。"]]
    assert result["ambiguous"] == [1]
    assert decide(row, votes[:3] + [votes[2]], known)["status"] == "reused session"
    assert (
        decide(row, votes[:3] + [Vote("d", "银行。|银航。")], known)["status"]
        == "disagreement"
    )
    assert decide(row, votes, {"行": {"xing2"}})["status"] == "dictionary conflict"
    assert (
        decide(row._replace(transcription="yin2xing2"), votes, known)["status"]
        == "source mismatch"
    )
    assert decide(row, [Vote("a", "?"), *votes[1:]], known)["status"] == "uncertain"


def test_directional_readings_and_literal_names() -> None:

    row = Candidate("1", "owner", "看着", "看着", "spec", "kan4 zhe5")
    votes = [
        Vote("a", "kan4 zhe5|kan4 zhao2"),
        Vote("b", "kan4 zhao2|kan4 zhe5"),
        Vote("c", "看着|看这"),
        Vote("d", "看着|看这"),
    ]
    assert decide(row, votes, {})["answers"] == ["看着", "看这"]
    mixed = Candidate(
        "2", "owner", "我叫 Jack。", "我叫 Jack。", "automatic", "wo3 jiao4 Jack."
    )
    assert blind_input(mixed, "reverse", True) == "wo jiao Jack。"
    votes = [
        Vote("a", "wo3 jiao4"),
        Vote("b", "wo3 jiao4"),
        Vote("c", "我叫 Jack。"),
        Vote("d", "我叫 Jack。"),
    ]
    assert decide(mixed, votes, {}, True)["readings"] == [
        ["wǒ", "jiào", " ", "J", "a", "c", "k", "。"]
    ]


def test_offline_replay_preserves_four_independent_sessions(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    queue = tmp_path / "input.tsv"
    queue.write_text("34\towner\t銀行。\t银行。\teditor\tYin2hang2 .\n")
    dictionary = tmp_path / "dict"
    dictionary.write_text("銀行 银行 [yin2 hang2] /bank/\n")
    args = ["verify", str(queue), str(tmp_path), str(dictionary), "--jobs", "1"]
    monkeypatch.setattr("sys.argv", args + ["--offline"])
    main()
    assert json.loads((tmp_path / "summary.json").read_text()) == {"incomplete": 1}

    def response(session: str, answer: str) -> subprocess.CompletedProcess[str]:
        events = [
            {"type": "thread.started", "thread_id": session},
            {
                "type": "item.completed",
                "item": {"type": "agent_message", "text": answer},
            },
            {"type": "turn.completed"},
        ]
        return subprocess.CompletedProcess(
            ["codex"], 0, stdout="\n".join(json.dumps(e) for e in events)
        )

    replies = [
        response("bad", "2:missing"),
        response("a", "1:yin2 hang2"),
        response("b", "1:yin2 hang2"),
        response("c", "1:银行。"),
        response("d", "1:银行。"),
    ]
    monkeypatch.setattr("sys.argv", args)
    with patch("subprocess.run", side_effect=replies):
        main()
    file = tmp_path / "decisions.jsonl"
    decision = json.loads(file.read_text())
    assert decision["sessions"] == ["a", "b", "c", "d"]
    assert decision["status"] == "AI-verified"
    monkeypatch.setattr("sys.argv", args + ["--offline"])
    with patch(
        "subprocess.run", side_effect=AssertionError("unexpected network request")
    ):
        main()
    assert json.loads(file.read_text()) == decision
