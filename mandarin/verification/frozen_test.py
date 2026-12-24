"""Audit the actual held-out references, independently of selection order."""

import hashlib
import json
from collections import Counter, defaultdict
from pathlib import Path

from mandarin.verification.freeze import candidates, freeze

DATA = Path(__file__).parent.parent / "evaluation" / "v1"


def test_frozen_references() -> None:
    files = set()
    for line in (DATA / "SHA256SUMS").read_text().splitlines():
        digest, name = line.split()
        assert hashlib.sha256((DATA / name).read_bytes()).hexdigest() == digest
        files.add(name)
    assert files == {"references.jsonl", "sources.tsv"}
    sources = [
        line.split("\t") for line in (DATA / "sources.tsv").read_text().splitlines()
    ]
    rows = [
        json.loads(line)
        for line in (DATA / "references.jsonl").read_text().splitlines()
    ]
    assert [row["source"] for row in rows] == [entry[0] for entry in sources]
    for key in ("source", "hanzi", "pinyin"):
        assert len({row[key] for row in rows}) == 10000
    assert Counter(r["category"] for r in rows) == {
        "everyday": 6000,
        "context": 3000,
        "edge": 1000,
    }
    assert {entry[3] for entry in sources} == {"-", "mixed", "name", "punctuation"}
    assert all(
        (r["category"] == "edge") == (s[3] != "-")
        for r, s in zip(rows, sources, strict=True)
    )
    assert all(len(set(r["sessions"])) == 4 for r in rows)
    assert all(r["hanzi"] in r["answers"] for r in rows)
    assert all(len(a) == len(r["hanzi"]) for r in rows for a in r["readings"])
    assert all(any(len(r[key]) > 1 for r in rows) for key in ("answers", "readings"))
    assert any(r["hidden"] for r in rows)
    assert any(r["ambiguous"] for r in rows)
    assert {"我想睡觉", "他睡着了", "我今晚睡得着", "觉得", "看着"} <= {
        r["hanzi"] for r in rows
    }


def test_both_members_require_different_local_answers() -> None:
    pairs: dict[str, list[tuple[str, str, set[str]]]] = defaultdict(list)
    for line in (DATA / "references.jsonl").read_text().splitlines():
        row = json.loads(line)
        assert ("pair" in row) == (row["category"] == "context")
        if "pair" not in row:
            continue
        pair = row["pair"]
        local = pair["local"]
        if pair["input"] == "hanzi":
            text = row["hanzi"].rstrip("。！？")
            assert text.find(local) == text.rfind(local) >= 0
            start = text.index(local)
            width = len(local)
            assert 2 <= width < len(text)
            answers = {" ".join(a[start : start + width]) for a in row["readings"]}
        else:
            assert pair["input"] == "pinyin"
            tokens = row["pinyin"].rstrip("。！？").split()
            width = len(local.split())
            assert 2 <= width < len(tokens)
            [start] = [
                i for i in range(len(tokens)) if tokens[i : i + width] == local.split()
            ]
            answers = {a[start : start + width] for a in row["answers"]}
        assert len(answers) == 1
        pairs[pair["id"]].append((pair["input"], local, answers))
    assert len(pairs) == 1500
    assert {members[0][0] for members in pairs.values()} == {"hanzi", "pinyin"}
    for left, right in pairs.values():
        assert left[:2] == right[:2]
        assert left[2].isdisjoint(right[2])


def test_reproduce_snapshot(tmp_path: Path) -> None:
    inputs = DATA.parent / "inputs"
    files = [
        inputs / f"{name}.jsonl.gz"
        for name in ("regression", "mixed", "distinct", "additional")
    ]
    checksums = "".join(
        f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n"
        for path in sorted(files)
    )
    assert checksums == (inputs / "SHA256SUMS").read_text()
    rows = candidates(files)
    assert all(row.source != "Tatoeba/413248" for row in rows)
    freeze(rows, tmp_path)
    for name in ("references.jsonl", "sources.tsv", "SHA256SUMS"):
        assert (tmp_path / name).read_bytes() == (DATA / name).read_bytes()
