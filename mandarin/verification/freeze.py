"""Select a deterministic held-out set from saved, independently verified decisions."""

import argparse
import gzip
import hashlib
import json
import re
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass
from pathlib import Path


@dataclass
class Candidate:
    source: str
    owner: str
    transcriber: str
    sessions: list[str]
    hanzi: str
    pinyin: str
    readings: list[list[str]]
    answers: list[str]
    ambiguous: list[int]


def candidates(files: list[Path]) -> list[Candidate]:
    rows = []
    seen = set()
    inputs = set()
    for path in files:
        content = (
            gzip.decompress(path.read_bytes()).decode()
            if path.suffix == ".gz"
            else path.read_text()
        )
        for line in content.splitlines():
            data = json.loads(line)
            if data.pop("status") != "AI-verified":
                continue
            row = Candidate(**data)
            key = "".join(c for c in row.hanzi if c.isalnum())
            if key in seen or row.pinyin in inputs or len(key) > 40:
                continue
            if len(set(row.sessions)) != 4:
                raise ValueError(row.source)
            rows.append(row)
            seen.add(key)
            inputs.add(row.pinyin)
    # Reserve the mandatory regressions and avoid favoring early alphabetic inputs.
    return sorted(
        rows,
        key=lambda row: (
            row.source.startswith("Tatoeba/"),
            hashlib.sha256(row.source.encode()).digest(),
        ),
    )


def edge_type(text: str) -> str:
    if re.search("[A-Za-z]", text):
        return "mixed"
    if re.search(
        "汤姆|玛丽|约翰|杰克|北京|上海|纽约|东京|巴黎|伦敦|台湾|美国|日本|法国|德国|英国|中国|加拿大|意大利|澳大利亚",
        text,
    ):
        return "name"
    if re.search('[“”‘’《》：「」…；、—()（）"·]', text) or text.count("，") >= 2:
        return "punctuation"
    return ""


def edge_rows(rows: list[Candidate]) -> dict[str, str]:
    chosen = {}
    for kind, limit in [("mixed", 250), ("name", 500), ("punctuation", 1000)]:
        matches = [row for row in rows if edge_type(row.hanzi) == kind]
        for row in matches[: min(limit, 1000 - len(chosen))]:
            chosen[row.source] = kind
    if len(chosen) < 1000:
        for row in rows:
            if "，" in row.hanzi and not edge_type(row.hanzi):
                chosen.setdefault(row.source, "punctuation")
                if len(chosen) == 1000:
                    break
    return chosen


def contrasts(rows: list[Candidate]) -> dict[str, dict[str, str]]:
    # Restrict matching to aligned runs and a single unambiguous position.
    paired: dict[str, dict[str, str]] = {}
    used: Counter[str] = Counter()
    for width in (5, 4, 3, 2):
        for direction in ("hanzi", "pinyin"):
            groups: dict[str, dict[str, list[str]]] = defaultdict(
                lambda: defaultdict(list)
            )
            for row in rows:
                if row.source in paired or not re.fullmatch(
                    "[一-鿿]{4,30}[。！？]?", row.hanzi
                ):
                    continue
                length = len(row.hanzi.rstrip("。！？"))
                sounds = row.pinyin.rstrip("。！？").split()
                if len(sounds) != length or length <= width:
                    continue
                for i in range(length - width + 1):
                    end = i + width
                    if direction == "hanzi":
                        local = row.hanzi[i:end]
                        if (
                            row.hanzi.find(local) != row.hanzi.rfind(local)
                            or len(row.readings) != 1
                        ):
                            continue
                        output = " ".join(row.readings[0][i:end])
                    else:
                        local = " ".join(sounds[i:end])
                        full = " " + " ".join(sounds) + " "
                        part = " " + local + " "
                        if end == length or full.find(part) != full.rfind(part):
                            continue
                        answers = {answer[i:end] for answer in row.answers}
                        if len(answers) != 1:
                            continue
                        output = next(iter(answers))
                    groups[local][output].append(row.source)
            for local, variants in sorted(
                groups.items(), key=lambda item: (-len(item[1]), item[0])
            ):
                if len(variants) < 2:
                    continue
                while used[local] < 4:
                    for bucket in variants.values():
                        while bucket and bucket[-1] in paired:
                            bucket.pop()
                    available = sorted(
                        (v for v in variants.values() if v), key=len, reverse=True
                    )
                    if len(available) < 2:
                        break
                    pair = {
                        "id": f"contrast-{len(paired) // 2 + 1:04}",
                        "input": direction,
                        "local": local,
                    }
                    for bucket in available[:2]:
                        paired[bucket.pop()] = pair
                    used[local] += 1
                    if len(paired) == 3000:
                        return paired
    return paired


def freeze(rows: list[Candidate], output: Path) -> None:
    regular = [row for row in rows if row.source.startswith("Tatoeba/")]
    edges = edge_rows(regular)
    pairs = contrasts([r for r in regular if r.source not in edges])
    print(
        len(rows),
        Counter(edges.values()),
        Counter(
            (
                p["input"],
                len(p["local"].split()) if p["input"] == "pinyin" else len(p["local"]),
            )
            for p in pairs.values()
        ),
    )
    daily = [
        r
        for r in rows
        if r.source not in edges and r.source not in pairs and not edge_type(r.hanzi)
    ]
    print("everyday candidates", len(daily))
    if (
        len(edges) != 1000
        or len(pairs) != 3000
        or len(daily) < 6000
        or len({r.source for r in rows}) != len(rows)
    ):
        raise ValueError("Insufficient qualifying rows")
    selected = {r.source for r in daily[:6000]} | set(edges) | set(pairs)
    counts = Counter(c for row in rows if row.source in selected for c in row.hanzi)
    references = []
    attribution = []
    for row in rows:
        if row.source not in selected:
            continue
        data = asdict(row)
        origin = [
            row.source,
            data.pop("owner"),
            data.pop("transcriber"),
            edges.get(row.source, "-"),
        ]
        attribution.append("\t".join(origin))
        data["category"] = "everyday"
        if row.source in edges:
            data["category"] = "edge"
        if row.source in pairs:
            data["category"] = "context"
            data["pair"] = pairs[row.source]
        data["hidden"] = [
            i for i, c in enumerate(row.hanzi) if "一" <= c <= "鿿" and counts[c] == 1
        ]
        references.append(json.dumps(data, ensure_ascii=False, separators=(",", ":")))
    output.mkdir(parents=True, exist_ok=True)
    if (output / "SHA256SUMS").exists():
        raise FileExistsError("Use a new directory for a new snapshot")
    (output / "references.jsonl").write_text("\n".join(references) + "\n")
    (output / "sources.tsv").write_text("\n".join(attribution) + "\n")
    manifest = "".join(
        f"{hashlib.sha256((output / name).read_bytes()).hexdigest()}  {name}\n"
        for name in ("references.jsonl", "sources.tsv")
    )
    (output / "SHA256SUMS").write_text(manifest)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("files", type=Path, nargs="+")
    args = parser.parse_args()
    freeze(candidates(args.files), args.output)
