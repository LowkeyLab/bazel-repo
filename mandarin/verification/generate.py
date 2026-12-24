"""Generate or replay a training batch."""

import argparse
import re
from pathlib import Path

from mandarin.verification.training import ROLES, parse_proposal, replay
from mandarin.verification.verify import PROMPTS, annotate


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


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--generate", action="store_true")
    args = parser.parse_args()
    if args.generate:
        generate(args.directory)
    for name, content in replay(args.root, args.directory).items():
        (args.directory / name).write_text(content)


if __name__ == "__main__":
    main()
