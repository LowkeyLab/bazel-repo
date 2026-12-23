# Mandarin benchmark

## Candidate sources

Contributors to [`Tatoeba`](https://tatoeba.org/) provide text and
transcriptions under [CC BY 2.0 France](https://creativecommons.org/licenses/by/2.0/fr/).
The license permits redistribution, adaptation, and commercial use with attribution.
Retain contributor names, sentence IDs, the source and license links, and a
description of changes. See the [attribution guidance](https://en.wiki.tatoeba.org/articles/show/faq).
This benchmark uses text only.

The [Mandarin exports](https://downloads.tatoeba.org/exports/per_language/cmn/)
change weekly. The December 19, 2026 snapshot has these SHA-256 digests.

```text
7e80ae8132ad6891a9c4e5effeee88003d28597da9902618827200a499433d4b  cmn_sentences_detailed.tsv.bz2
873cf4046b1696a84d5a71fac6368c4ae87249bbc3e555b9da89ebe5dfc0afb9  cmn_transcriptions.tsv.bz2
```

To prepare a review queue, join the exports by sentence ID. Keep Latin
transcriptions with a named contributor. Prefer the Hans transcription when
available. Keep the first occurrence of each resulting sentence in export order.
This yields 13,479 candidates. The following command preserves the source ID,
owner, original text, proposed simplified text, contributor, and proposed pinyin.

```sh
bzcat cmn_transcriptions.tsv.bz2 cmn_sentences_detailed.tsv.bz2 |
  awk -F '\t' 'BEGIN {OFS=FS}
    NF==5 && $3=="Latn" && $4!="" {p[$1]=$5; a[$1]=$4}
    NF==5 && $3=="Hans" {s[$1]=$5}
    NF==6 && $1 in p {
      h=($1 in s?s[$1]:$3)
      if(!seen[h]++) print $1,$4,$3,h,a[$1],p[$1]
    }' > candidates.tsv
```

## Blind verification

Run the verifier from the repository root with the Codex command-line tool signed in.
Use absolute paths. Each run can start many billed or quota-limited sessions.

```sh
dir="$HOME/Downloads/mandarin-3857"
bazel run //mandarin:verify -- "$dir/candidates.tsv" "$dir/sessions" \
  "$PWD/mandarin/data/cedict.txt" --jobs 8
```

Each batch has up to 96 sentences. Two independent, ephemeral Codex sessions
receive shuffled Hanzi inputs. Two others receive unmarked pinyin and
punctuation. Each session returns complete alternatives or marks uncertainty.
The verifier withholds source answers, contributor names, and other sessions'
outputs. It discards runs with unexpected tool activity or missing rows.
Sessions can share model biases even when they have separate contexts.

Run the same command again to resume. Add `--offline` to evaluate only saved
batches. Keep the original queue, the dictionary, the code revision, and the
session files together. A batch filename includes a digest of the prompt,
source IDs, and replica number. Each response records the Codex session ID.
Use a new output directory to start a fresh evaluation.

Inspect `summary.json` for totals and `decisions.jsonl` for individual results.
An incomplete row needs another run. The verifier compares sets of complete
answers in each direction. Any disagreement or uncertainty excludes the row.
It checks the original transcription, character alignment, exact punctuation,
and known dictionary readings. It applies the same checks to conversational
and regional variants. This pass excludes mixed scripts and readings that
would require different reverse inputs. Source text and attribution remain
in the queue. Keep the license and attribution with derived data.

Only rows with the `AI-verified` status qualify for selection. Store the two
forward session IDs followed by the two reverse IDs in `sessions`. Keep
the attribution and decision status in the audit file. Select distinct
inputs, assign categories, identify contrast pairs, and mark hidden positions
before scoring. Source additional candidates for any gaps, including
mixed-language examples. Document permissions for all adaptations.

Reserve both members of every pair and exclude all references and near
duplicates from training and validation. Freeze the verified file and its
SHA-256 digest in version control before generating training data.

## Run the benchmark

Use absolute paths. Supply one JSON object per line in each file. Run the
dictionary baseline and the model against the same verified references.

```sh
bazel run //mandarin:benchmark -- "$refs" \
  "$PWD/mandarin/data/cedict.txt" "$PWD/mandarin/data/dict.txt"
bazel run //mandarin:benchmark -- "$refs" "$predictions"
```

The following examples show the reference and prediction formats.
Replace the example metadata with the recorded session IDs.

```text
{"source": "example/1","sessions": ["f1", "f2", "r1", "r2"],"category": "everyday","hanzi": "银行","readings": [["yín", "háng"]],"pinyin": "yin hang","answers": ["银行"],"ambiguous": [1],"hidden": [1]}
```

```text
{"source": "example/1","reading": ["yín", "háng"],"ranked": ["银行"],"masked": ["yín", "行"]}
```

Use a unique source ID that links to the attribution record. Include each
input once. List all accepted complete readings and exact Hanzi answers.
Align one reading per Unicode code point. Copy spaces and punctuation.
Use zero-based positions for ambiguous readings and hidden characters.
For masked predictions, omit every dictionary entry whose simplified form
contains any hidden character from the entire set.

Use 6,000 `everyday`, 3,000 `context`, and 1,000 `edge` rows. Give each
context pair a unique ID and the same `pair` object on both rows. For example,
use `{"id":"1","input":"hanzi","local":"行"}` for a shared Hanzi input or
`{"id":"2","input":"pinyin","local":"shi"}` for a shared syllable.
Check that the same local
input needs different answers in the two contexts.

Include ambiguous and hidden positions and the five bidirectional regressions
from [the evaluation criteria](https://github.com/LowkeyLab/bazel-repo/issues/3705).

Only Hanzi contribute to tone accuracy. A pair counts in its declared input
direction. If either member has multiple answers, the pair belongs to that group.
Each output value contains the correct count followed by the total.
The scorer separates unique and multiple answers by direction. It uses
the closest complete reading by character matches, with the last reference
winning ties. A pair passes a metric only when both sentences pass.
Compare unique reverse results at ranks 1 and 1–5 with the
[acceptance targets](https://github.com/LowkeyLab/bazel-repo/issues/3705).
Flag baseline rank-one accuracy greater than 90% for review because a gain of
10 percentage points would exceed 100%.
