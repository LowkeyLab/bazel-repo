"""Generate or replay a training batch."""

import argparse
import gzip
import json
import re
from pathlib import Path

from mandarin.verification.training import ROLES, expand, parse_proposal, replay
from mandarin.verification.verify import HANZI, PROMPTS, annotate, dictionary


def generate(directory: Path) -> None:
    directory.mkdir()
    session, source = annotate(
        "Generate original simplified Mandarin training examples. Return only 24 lines, "
        "each Hanzi|space separated lowercase numbered citation pinyin (ü, neutral5, "
        "yi1 bu4 no sandhi)|incorrect homophone sentence (replace one character by a "
        "plausible but clearly wrong same untoned syllable). No punctuation, 7-10 Hanzi. "
        "Consecutive pairs contrast different readings of 行 重 长 乐 还 觉 数 调 种 好 空 便 "
        "respectively. Avoid names and ambiguity."
    )
    sessions = [session]
    proposals = source.strip().splitlines()
    if len(proposals) != 24:
        raise ValueError("Incomplete source batch")
    (directory / "source.txt").write_text(source.strip() + "\n")
    for role in ROLES:
        forward = role.startswith("f")
        inputs = []
        for proposal in proposals:
            text, reading, _ = parse_proposal(proposal)
            inputs.append(text if forward else re.sub("[1-5]", "", reading))
        prompt = (
            PROMPTS["forward" if forward else "reverse"]
            + "Return one line per input in order. Separate alternatives with |. Use ? if uncertain. No commentary.\n"
        )
        for _ in range(3):
            session, response = annotate(prompt + "\n".join(inputs))
            if len(response.strip().splitlines()) == len(inputs):
                break
        else:
            raise ValueError("Incomplete verification")
        sessions.append(session)
        (directory / f"{role}.txt").write_text(response.strip() + "\n")
    (directory / "sessions.txt").write_text("\n".join(sessions) + "\n")


def expand_archive(root: Path, directory: Path) -> None:
    known = dictionary(root / "data/cedict.txt")
    frequencies = {}
    for line in (root / "data/dict.txt").read_text().splitlines():
        word, count, *_ = line.split()
        if HANZI.fullmatch(word):
            frequencies[word] = int(count)
    substitutes: dict[str, list[str]] = {}
    for char in sorted(frequencies, key=lambda c: -frequencies[c]):
        for sound in sorted({s[:-1] for s in known.get(char, set())}):
            substitutes.setdefault(sound, []).append(char)
    reserved = [
        json.loads(line)
        for line in (root / "evaluation/v1/references.jsonl").read_text().splitlines()
    ]
    splits = {}
    for name in ("train", "validation"):
        rows = [
            json.loads(line)
            for line in (root / f"training/{name}.jsonl").read_text().splitlines()
        ]
        reserved.extend(rows)
        splits[name] = rows
    for row in expand(
        (
            json.loads(line)
            for name in ("distinct", "additional", "mixed")
            for line in gzip.decompress(
                (root / f"evaluation/inputs/{name}.jsonl.gz").read_bytes()
            )
            .decode()
            .splitlines()
        ),
        reserved,
        substitutes,
    ):
        splits[row["split"]].append(row)
    for name, rows in splits.items():
        (directory / f"{name}-v2.jsonl").write_text(
            "".join(
                json.dumps(row, ensure_ascii=False, sort_keys=True) + "\n"
                for row in rows
            )
        )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("directory", type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--generate", action="store_true")
    modes.add_argument("--expand", action="store_true")
    args = parser.parse_args()
    if args.expand:
        expand_archive(args.root, args.directory)
        return
    if args.generate:
        generate(args.directory)
    for name, content in replay(args.root, args.directory).items():
        (args.directory / name).write_text(content)


if __name__ == "__main__":
    main()
