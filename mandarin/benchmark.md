# Mandarin benchmark

## Frozen evaluation set

Use [version 1](evaluation/v1/references.jsonl) for both directions.
Each line has four independent Codex session IDs. The
[attribution file](evaluation/v1/sources.tsv) follows the same order. Its
columns contain the source ID, sentence owner, transcription contributor,
and edge category. A hyphen marks rows outside the edge category.
The source ID links a sentence to its original record at
`https://tatoeba.org/en/sentences/show/ID`. The label `automatic` identifies
an export transcription with no named contributor. The five `issue-3705`
regressions come from [the project specification](https://github.com/LowkeyLab/bazel-repo/issues/3705#issuecomment-7684404997).

The `Tatoeba` text uses the license and attribution terms in Candidate sources.
Adaptations include selecting simplified forms, aligning syllables, marking
tones, and recording alternative answers. The additional candidates come
from the same December export. They include 4,224 sentences with common
everyday vocabulary and 258 mixed-language sentences. Each automatic
transcription serves as a cross-check after blind annotation.

The selector drops duplicate unmarked inputs and Hanzi inputs that differ
only in punctuation or spaces. It limits each input to 40 letters or digits.
It reserves the five regressions and orders other candidates by the SHA-256
digest of the source ID. Edge cases cover Latin text, names, and internal
punctuation. Names come from a fixed list of people and places.

For contrast pairs, the selector tries longer spans first. Each span occurs
once per sentence and covers two to five Hanzi or unmarked syllables.
Every accepted answer for a member must agree on that span. The other
member must require a different answer. Both inputs include surrounding
context. The selector uses a local input in at most four pairs. It fills the
everyday category from the remaining sentences. Characters that occur only
once in the selected set supply the hidden dictionary positions.

Verify the snapshot and pinned dictionary from the repository root.

```sh
(cd mandarin/evaluation/v1 && sha256sum -c SHA256SUMS)
(cd mandarin/data && sha256sum -c SHA256SUMS)
bazel test //mandarin/verification:frozen_test
```

To reproduce the selection from the archived decisions, use a new output
directory. Keep all version 1 rows and their near duplicates out of training
and validation. The verification records describe model agreement. They
cannot rule out shared errors. The additional decisions include a second
blind check of `Tatoeba/413248`. The sessions disagreed, so the selector
excludes that sentence.

```sh
inputs="$PWD/mandarin/evaluation/inputs"
(cd "$inputs" && sha256sum -c SHA256SUMS)
out=$(mktemp -d)
bazel run //mandarin/verification:freeze -- "$out" \
  "$inputs/regression.jsonl.gz" "$inputs/mixed.jsonl.gz" \
  "$inputs/distinct.jsonl.gz" "$inputs/additional.jsonl.gz"
diff -r mandarin/evaluation/v1 "$out"
```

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
Set `refs="$PWD/mandarin/evaluation/v1/references.jsonl"` for version 1.
Use absolute paths. Each run can start many billed or quota-limited sessions.

```sh
dir="$HOME/Downloads/mandarin-3857"
bazel run //mandarin/verification:verify -- "$dir/candidates.tsv" "$dir/sessions" \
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
and regional variants. With `--mixed`, the verifier preserves Latin literals.
Each forward reading must pass the dictionary checks. The reverse test uses
the unmarked source reading even when another accepted forward reading has
different syllables. Source text and attribution remain
in the queue. Keep the license and attribution with derived data.

Only rows with the `AI-verified` status qualify for selection. Store the two
forward session IDs followed by the two reverse IDs in `sessions`. Keep
the attribution and decision status in the audit file. Select distinct
inputs, assign categories, identify contrast pairs, and mark hidden positions
before scoring. Keep both directions independent for
mixed-language examples. Document permissions for all adaptations.

Reserve both members of every pair and exclude all references and near
duplicates from training and validation. Freeze the verified file and its
SHA-256 digest in version control before generating training data.

## Dictionary baseline for version 1

The dictionary produced the correct reading and tone for 88,556 of 91,945
Hanzi (96.31%). It missed 3,389 of 50,051 ambiguous readings. For the
8,011 unmarked inputs with one accepted sentence, it returned the exact
sentence first 39.95% of the time and within five results 59.87% of the time.
The required gain of 10 percentage points remains possible.

The [complete results](evaluation/baseline-v1.json) include contrast pairs,
hidden characters, and regressions. The table groups each direction by
its own number of accepted answers. Each fraction shows a count and its
total. Copied Hanzi and unmatched syllables count as errors.

| Category | Answers  | Correct tones | Ambiguous reading errors | First match at rank 1 | Match within five |
| -------- | -------- | ------------- | ------------------------ | --------------------- | ----------------- |
| Everyday | One      | 47,921/49,870 | 1,949/26,303             | 1,934/4,661           | 2,875/4,661       |
| Everyday | Multiple | 431/446       | 15/266                   | 626/1,339             | 870/1,339         |
| Context  | One      | 28,219/29,179 | 960/16,539               | 969/2,528             | 1,471/2,528       |
| Context  | Multiple | 214/217       | 3/123                    | 183/472               | 258/472           |
| Edge     | One      | 11,720/12,182 | 462/6,788                | 297/822               | 450/822           |
| Edge     | Multiple | 51/51         | 0/32                     | 62/178                | 89/178            |

Run `bazel test //mandarin:benchmark_test --nocache_test_results` to compare
a fresh run with all recorded counts. The dictionary command warns on
standard error if rank-one accuracy for unique reverse inputs exceeds 90%.

## Run the benchmark

Set `refs="$PWD/mandarin/evaluation/v1/references.jsonl"` for version 1.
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
Check each mandatory example separately in the `regression/<sentence>/` results.
The scorer reports exact forward readings and reverse matches at ranks 1 and 1–5.
Each value contains the correct count followed by the total, except for
`ambiguous_errors`, which counts errors followed by the total.
The scorer separates unique and multiple answers by direction. It uses
the closest complete reading by character matches, with the last reference
winning ties. A pair passes a metric only when both sentences pass.
Compare unique reverse results at ranks 1 and 1–5 with the
[acceptance targets](https://github.com/LowkeyLab/bazel-repo/issues/3705).
Flag baseline rank-one accuracy greater than 90% for review because a gain of
10 percentage points would exceed 100%.

## Production accuracy checks

The [count model](evaluation/count-v1.json) passed all five examples in
both directions but missed all six targets on the frozen set. It returned
681 fewer correct first choices than the dictionary for the 8,011 unique
pinyin inputs. Exclude this model from production.

| Metric                            |             Count model |              Minimum |
| --------------------------------- | ----------------------: | -------------------: |
| Characters with correct tones     |                  96.81% |                99.5% |
| Correct ambiguous readings        |                  94.14% |                  97% |
| Reduction in ambiguous errors     |                  13.48% |                  30% |
| Unique inputs correct at rank one |                  31.44% |                  90% |
| Unique inputs correct within five |                  55.00% |                  98% |
| Gain at rank one                  | −8.50 percentage points | 10 percentage points |

Run the count model from the repository root.

```sh
m="$PWD/mandarin"
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" \
  "$m/data/cedict.txt" "$m/data/dict.txt" "$m/training/train.jsonl"
```

To score another model, replace the last three paths with its prediction
file. Run each variant separately. The scorer pools character counts across
both answer groups for forward accuracy. It checks the reverse targets only
on unique inputs. It compares integer counts before rounding. A result of
`"qualified": true` means the model passed the accuracy checks and all five
examples in both directions.

The [model plan](https://github.com/LowkeyLab/bazel-repo/issues/3706)
links to base checkpoints for
[Chinese BERT](https://huggingface.co/google-bert/bert-base-chinese/tree/8f23c25b06e129b6c986331a13d8d025a92cf0ea)
and [MacBERT](https://huggingface.co/hfl/chinese-macbert-base/tree/a986e004d2a7f2a1c2f5a3edef4e20604a974ed1).
Both predict masked tokens. Neither provides the trained conversion models
for the shared or separate configurations. All eight variants remain
untested. Each architecture needs a shared model and two separate models
in both FP32 and dynamic INT8. No Railway latency or cost measurements
are available.
