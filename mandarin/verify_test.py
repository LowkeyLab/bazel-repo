from mandarin.verify import blind_input


def test_blind_inputs() -> None:
    row = ["34", "owner", "銀行。", "银行。", "editor", "Yin2hang2 ."]
    assert blind_input(row, "forward") == "银行。"
    assert blind_input(row, "reverse") == "yin hang。"


def test_independent_agreement_checks_the_source_and_each_answer() -> None:
    from mandarin.verify import decide

    row = ["34", "owner", "銀行。", "银行。", "editor", "Yin2hang2 ."]
    votes = [["a", "yin2 hang2"], ["b", "yin2 hang2"], ["c", "银行。"], ["d", "银行。"]]
    known = {"银": {"yin2"}, "行": {"hang2", "xing2"}}
    result = decide(row, votes, known)
    assert result["status"] == "AI-verified"
    assert result["readings"] == [["yín", "háng", "。"]]
    assert result["ambiguous"] == [1]
    assert decide(row, votes[:3] + [votes[2]], known)["status"] == "reused session"
    assert (
        decide(row, votes[:3] + [["d", "银行。|银航。"]], known)["status"]
        == "disagreement"
    )
    assert decide(row, votes, {"行": {"xing2"}})["status"] == "dictionary conflict"
    assert decide([*row[:5], "yin2xing2"], votes, known)["status"] == "source mismatch"
    assert decide(row, [["a", "?"], *votes[1:]], known)["status"] == "uncertain"


def test_directional_readings_and_literal_names() -> None:
    from mandarin.verify import decide

    row = ["1", "owner", "看着", "看着", "spec", "kan4 zhe5"]
    votes = [
        ["a", "kan4 zhe5|kan4 zhao2"],
        ["b", "kan4 zhao2|kan4 zhe5"],
        ["c", "看着|看这"],
        ["d", "看着|看这"],
    ]
    assert decide(row, votes, {})["answers"] == ["看着", "看这"]
    mixed = ["2", "owner", "我叫 Jack。", "我叫 Jack。", "automatic", "wo3 jiao4 Jack."]
    assert blind_input(mixed, "reverse", True) == "wo jiao Jack。"
    votes = [
        ["a", "wo3 jiao4"],
        ["b", "wo3 jiao4"],
        ["c", "我叫 Jack。"],
        ["d", "我叫 Jack。"],
    ]
    assert decide(mixed, votes, {}, True)["readings"] == [
        ["wǒ", "jiào", " ", "J", "a", "c", "k", "。"]
    ]
