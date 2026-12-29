"""Build contextual examples from independent Codex transcripts."""

import json
import re
from collections import Counter
from collections.abc import Iterable, Sequence
from pathlib import Path
from typing import Any

from mandarin.verification.verify import (
    HANZI,
    NUMBERED,
    Candidate,
    Vote,
    decide,
    dictionary,
)

type Row = dict[str, Any]
type Known = dict[str, set[str]]
ROLES = ("f1", "f2", "r1", "r2")


def signatures(row: Row) -> set[tuple[str, ...]]:
    sequences = [tuple(HANZI.findall(text)) for text in row["answers"]]
    sequences.append(tuple(re.findall("[a-zü]+", row["pinyin"].lower())))
    return {
        seq[:i] + seq[i + 1 :] for seq in sequences if seq for i in range(len(seq) + 1)
    }


def parse_proposal(line: str) -> tuple[str, str, str]:
    text, reading, negative = line.split("|")
    return text, reading, negative


def check(
    proposal: str, answers: list[str], known: Known, sessions: Sequence[str]
) -> Row:
    text, reading, negative = parse_proposal(proposal)
    tokens = reading.split()
    if (
        len(tokens) != len(text)
        or not all(NUMBERED.fullmatch(t) for t in tokens)
        or len(HANZI.findall(text)) != len(text)
    ):
        return {"status": "alignment failure"}
    source = Candidate("", "", "", text, "", reading)
    votes = [Vote(role, answer) for role, answer in zip(sessions, answers, strict=True)]
    result: Row = decide(source, votes, known)
    if result["status"] != "AI-verified":
        return result
    changes = [i for i, (a, b) in enumerate(zip(text, negative)) if a != b]
    if len(negative) != len(text) or len(changes) != 1 or negative in result["answers"]:
        return {"status": "invalid negative"}
    i = changes[0]
    if not HANZI.fullmatch(negative[i]) or not any(
        s[:-1] == tokens[i][:-1] for s in known.get(negative[i], ())
    ):
        return {"status": "invalid negative"}
    result["negative"] = negative
    return result


def contrast(left: Row, right: Row) -> bool:
    return any(
        a == b
        and {r[i] for r in left["readings"]}.isdisjoint(r[j] for r in right["readings"])
        for i, a in enumerate(left["hanzi"])
        for j, b in enumerate(right["hanzi"])
    )


def build(
    proposals: list[str],
    transcripts: list[list[str]],
    known: Known,
    held: Iterable[Row],
    sessions: Sequence[str] = ROLES,
) -> tuple[list[Row], Counter[str]]:
    examples = [
        check(proposal, responses, known, sessions)
        for proposal, *responses in zip(proposals, *transcripts, strict=True)
    ]
    blocked = set()
    for row in held:
        blocked.update(signatures(row))
    rows = []
    counts = Counter()
    used = set()
    iterator = iter(examples)
    for index, pair in enumerate(zip(iterator, iterator, strict=True)):
        keys = []
        reasons = []
        for row in pair:
            reason = row["status"]
            if reason == "AI-verified":
                key = signatures({**row, "answers": [*row["answers"], row["negative"]]})
                if key & blocked:
                    reason = "held out"
                elif key & used or (keys and key & keys[0]):
                    reason = "near duplicate"
                keys.append(key)
            reasons.append(reason)
        if reasons != ["AI-verified"] * 2:
            counts.update(
                "incomplete pair" if r == "AI-verified" else r for r in reasons
            )
            continue
        if not contrast(*pair):
            counts["no contrast"] += 2
            continue
        used.update(*keys)
        for row in pair:
            row.update(
                pair=index, split="validation" if len(rows) // 2 % 5 == 4 else "train"
            )
            rows.append(row)
    return rows, counts


def replay(root: Path, directory: Path) -> dict[str, str]:
    def lines(role: str) -> list[str]:
        return (directory / f"{role}.txt").read_text().splitlines()

    sessions = lines("sessions")
    if len(sessions) != 5 or len(set(sessions)) != 5 or not all(sessions):
        raise ValueError("Expected five independent sessions")
    held = (root / "evaluation/v1/references.jsonl").read_text().splitlines()
    rows, counts = build(
        lines("source"),
        [lines(role) for role in ROLES],
        dictionary(root / "data/cedict.txt"),
        map(json.loads, held),
        sessions[1:],
    )
    outputs = {}
    for split in ("train", "validation"):
        outputs[split + ".jsonl"] = "".join(
            json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n"
            for row in rows
            if row["split"] == split
        )
    report = {"generator": sessions[0], "accepted": len(rows), "rejected": counts}
    outputs["report.json"] = json.dumps(report, sort_keys=True, indent=2) + "\n"
    return outputs


def expand(
    candidates: Iterable[Row],
    reserved: Iterable[Row],
    substitutes: dict[str, list[str]],
) -> Iterable[Row]:
    """Build new pairs only from surplus four-session decisions."""
    blocked = set()
    sources = set()
    for row in reserved:
        sources.add(row.get("source"))
        answers = [*row["answers"], row.get("negative", "")]
        blocked.update(signatures({**row, "answers": answers}))
    count = 0
    for row in candidates:
        if row["status"] != "AI-verified" or row["source"] in sources:
            continue
        sessions = row["sessions"]
        if len(sessions) != 4 or len(set(sessions)) != 4 or not all(sessions):
            continue
        text = row["hanzi"]
        if not 4 <= len(HANZI.findall(text)) <= 32 or text not in row["answers"]:
            continue
        sounds = re.findall("[a-zü]+", row["pinyin"])
        positions = [m.start() for m in HANZI.finditer(text)]
        if len(sounds) != len(positions) or len(row["readings"]) != 1:
            continue
        if len(row["readings"][0]) != len(text) or signatures(row) & blocked:
            continue
        # Rotate the changed position so a ranker can't rely on a fixed offset.
        for offset in range(len(positions)):
            j = (count + offset) % len(positions)
            i = positions[j]
            choices = substitutes.get(sounds[j], [])
            negative = next(
                (
                    text[:i] + c + text[i + 1 :]
                    for c in choices
                    if all(c != answer[i] for answer in row["answers"])
                ),
                None,
            )
            if negative is None:
                continue
            keys = signatures({**row, "answers": [*row["answers"], negative]})
            if keys & blocked:
                continue
            blocked.update(keys)
            sources.add(row["source"])
            count += 1
            yield {
                **row,
                "negative": negative,
                "split": "validation" if count % 5 == 0 else "train",
            }
            break
