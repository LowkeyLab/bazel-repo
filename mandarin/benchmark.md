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
Both model cards specify the [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0).
It permits commercial use and server inference. Keep the license, notices,
and descriptions of changes with any redistributed weights. The reading
inventory uses the [dictionary attribution and license](README.md#frozen-baseline).

## Train and export the models

Use a local directory outside the repository for the checkpoints and exports.
The commands below use Linux, Python 3.12, and CPU wheels. Run them from the
repository root. Review the [dependency versions](models/requirements.txt)
and verify the checkpoint files before training.

```sh
d="$HOME/.cache/mandarin-v3"
mkdir -p "$d/bert" "$d/macbert"
bert=google-bert/bert-base-chinese/resolve/\
8f23c25b06e129b6c986331a13d8d025a92cf0ea
mac=hfl/chinese-macbert-base/resolve/a986e004d2a7f2a1c2f5a3edef4e20604a974ed1
for f in config.json vocab.txt model.safetensors; do
  curl -fLsS "https://huggingface.co/$bert/$f" -o "$d/bert/$f"
done
for f in config.json vocab.txt pytorch_model.bin; do
  curl -fLsS "https://huggingface.co/$mac/$f" -o "$d/macbert/$f"
done
manifest="$PWD/mandarin/models/checkpoints.sha256"
(cd "$d" && sha256sum -c "$manifest")
uv venv --python 3.12 "$d/env"
uv pip install --python "$d/env/bin/python" \
  --extra-index-url https://download.pytorch.org/whl/cpu \
  -r mandarin/models/requirements.txt
nix develop --command bazel run //mandarin:train -- "$d"
```

The [trainer](models/fit.py) updates the last encoder layer and task heads.
It freezes the first 11 layers and embeddings and disables dropout. Each
run uses seed 3863 and six epochs of AdamW. The learning rates are
0.00005 for the last layer and 0.003 for the heads. The trainer caches the
frozen layers once per architecture. It groups the 918 sentence pairs by
length and shuffles batches of up to 32 pairs each epoch. The loss ignores
punctuation and copied text. The 229 validation examples and 10,000 frozen
sentences contribute no training labels.

The reading head learns a distribution over 1,547 tone-marked syllables
at each character. The ranking head scores each complete Hanzi sentence
from the first token. Its loss favors the verified sentence over its
negative example. Shared training adds both losses. Separate training
starts from the same checkpoint twice and updates one head per encoder.

The trainer exports each model to ONNX operator set 17. It checks the FP32 output
against PyTorch and checks for finite outputs after dynamic INT8 quantization
of matrix multiplications. The [export checksums](models/SHA256SUMS-v3)
identify the measured files. Training on another host can change the bytes.

## Run the ONNX benchmark

Use ONNX Runtime 1.22.1 with the CPU provider. Make its shared library
and the C++ runtime available to the dynamic loader. The following commands
run one configuration. Repeat with `bert` and `macbert`, `shared` and
`separate`, and `fp32` and `int8`.

```sh
m="$PWD/mandarin"
lib="$d/env/lib/python3.12/site-packages/onnxruntime/capi"
export ORT_DYLIB_PATH="$lib/libonnxruntime.so.1.22.1"
arch=bert
layout=shared
precision=int8
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" --onnx "$d" \
  "$arch" "$layout" "$precision" "$m/data/cedict.txt" "$m/data/dict.txt"
```

The Rust benchmark loads both separate sessions before inference. It maps
each Unicode code point to the checkpoint vocabulary and adds the start and
end tokens. Unknown characters use token 100. For accuracy, it batches up
to 32 sequences by length. Dynamic quantization can depend on the batch.

For known characters, the scorer restricts the reading head to the readings
in aligned dictionary entries. For unknown characters, it searches the full
inventory. The hidden test removes entries containing any hidden character.
By default, the reverse model scores up to 16 dictionary candidates and returns
the first five after combining the neural score with dictionary rank.
Both accuracy and latency runs use the [same rule](#reverse-ranking-fix).
Ties preserve dictionary order. The
dictionary baseline and interactive corrections still return up to five.

### Check candidate coverage and validation accuracy

The first command counts inputs with an accepted answer anywhere in
the first five and first 16 candidates, before neural ranking. The second
scores a model against the validation split. It uses the same scoring code
as the frozen benchmark. Use the `all` totals for validation. The validation
examples have no category or contrast labels.

```sh
nix develop --command bazel run //mandarin:benchmark -- \
  "$m/evaluation/v1/references.jsonl" --pool \
  "$m/data/cedict.txt" "$m/data/dict.txt"
nix develop --command bazel run //mandarin:benchmark -- \
  --validation "$m/training/validation-v2.jsonl" --onnx "$d" \
  "$arch" "$layout" "$precision" "$m/data/cedict.txt" "$m/data/dict.txt"
```

### Selected server configuration

Use the separate FP32 Chinese BERT reading model with four inference threads.
Keep the existing count model and dictionary for reverse conversion. This
choice prioritizes reverse latency. It doesn't meet the accuracy requirements
for production. The experimental neural reverse models remain offline.

The [frozen results](evaluation/reader/qualified.json) cover 10,000 sentences.
The reader restores _zháo_ when the model predicts neutral `zhe` and the
other readings identify a dictionary phrase with that ending. This corrected
seven readings and passed all five mandatory examples. The HTTP comparison
found identical reverse responses to the previous server on all 10,000 inputs.

| Metric                            |                    Result |                Target |
| --------------------------------- | ------------------------: | --------------------: |
| Characters including tones        | 90,175 of 91,945 (98.07%) |                 99.5% |
| Ambiguous characters              | 48,281 of 50,051 (96.46%) |                   97% |
| Reduction in ambiguous errors     |                    47.77% |                   30% |
| Unique reverse inputs at rank one |   2,519 of 8,011 (31.44%) |                   90% |
| Unique reverse inputs within five |   4,406 of 8,011 (55.00%) |                   98% |
| Rank-one gain over the dictionary |   −8.50 percentage points | +10 percentage points |

To repeat the accuracy check, use the preceding ONNX environment and run
the following command.

```sh
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" "$m/evaluation/v1/references.jsonl" \
  --onnx "$d" bert reader fp32 "$m/data/cedict.txt" "$m/data/dict.txt" \
  "$m/training/train.jsonl"
```

The [local measurements](evaluation/reader/local.json) used persistent HTTP
connections to `/correct` on an `AMD Ryzen 7 7840U`. For each direction and
concurrency level, the test covered lengths of 9, 13, and 23 characters or syllables
(median, p90, and p99). Each group had three warm runs of 24 requests.
The table shows the highest p95 and lowest throughput across those runs.

| Concurrent requests | Forward p95 | Reverse p95 | Forward requests/s | Reverse requests/s |
| ------------------: | ----------: | ----------: | -----------------: | -----------------: |
|                   1 |    23.86 ms |     2.90 ms |              44.65 |             483.09 |
|                   4 |    98.40 ms |     3.03 ms |              46.11 |           1,743.84 |
|                   8 |   212.41 ms |     4.08 ms |              39.32 |           2,617.44 |

The earlier Railway experiment used a different configuration. Railway
latency, idle memory cost, and CPU, memory, and egress costs per 1,000
requests remain unverified for this server. On December 29, 2026, the
workspace had used $1.85 of its $20 shared allowance, leaving $18.15
before further usage. No models met the accuracy requirements, so
there's no break-even volume to compare.

### Railway runtime target

Use one Railway Pro replica with the full [per-replica limits](https://docs.railway.com/reference/scaling)
of 24 `vCPU` and 24 GB of memory for the FP32 `denoise` pipeline.
The [service totals](https://docs.railway.com/pricing/plans) include
multiple replicas. Extra replicas can serve concurrent requests but
don't split one conversion across machines.

Keep the weights fixed. Measure warm p95 against the 500 ms target
in both directions at concurrency levels 1, 4, and 8. Record the
inference thread count separately from the CPU limit. The current
warm runner uses two threads per session. Test thread counts on
Railway before drawing conclusions about latency.

### Railway pruning and batching experiment

The [Railway measurements](evaluation/denoise/railway-profile.json)
compare five search strategies on one replica with 24 virtual CPUs and 24 GB of memory.
All six FP32 networks used four threads per session. The probe used
one request at a time and timed conversion through serialization of
the readings or the ordered top five. It excluded HTTP transport.
For each direction, the probe took the first input at each benchmark
length for warmup, then up to 24 more in file order. That left 24,
24, and 22 measured inputs at lengths 9, 13, and 23.

| Reverse search                          | Pooled p95 (ms) | Top one | Top five |
| --------------------------------------- | --------------: | ------: | -------: |
| Rank 12 dictionary candidates           |             425 |   35/70 |    39/70 |
| One context pass, then rank 12          |             920 |   53/70 |    54/70 |
| Full span search and local edits        |           4,929 |   61/70 |    66/70 |
| Full pipeline with pruning and batching |          68,320 |   67/70 |    70/70 |
| Original pipeline at `21a36933`         |         100,608 |   67/70 |    70/70 |

The table follows execution order. Each row represents one run.
The pooled p95 uses rank 67 of 70 in ascending order. The sample
gives long sentences more weight than the full benchmark. Host variability and the small sample
limit comparisons. At 9 syllables, p95 rose from 23.14 to 23.89
seconds. At 13 and 23 syllables, it fell from 47.69 to 44.47 and
from 117.44 to 86.70 seconds, respectively.

The full pipelines returned identical results on all 140 requests.
Forward p95 rose from 52 to 87 ms. All 92 aggregate metrics on the
separate 229-row validation set matched. The experiment didn't rerun
the full 10,000-row accuracy benchmark or test concurrent traffic.

The original pipeline spent about 695 seconds scoring sentences,
519 seconds on beam search and related masks, and 377 seconds on
contextual corrections across 73 reverse inputs including warmups.
The revised search batches independent directions, shares identical
masked inputs within batches, and stops scoring candidates whose
maximum possible score can't affect selection. Beam search calls to
the batching function fell from 3,378 to 1,894. Sentence scoring
still received 34,513 rows across three ranking models.

A separate replay used cached predictions from 10,000 inputs.
Stopping after span search when the leading classifier score reached
10 would have skipped later stages on 3,067 inputs. It would have
lost 16 previous top-five hits and 23 previous first choices.

Only the dictionary shortcut met the pooled latency target. It missed
31 correct answers and took 572 ms at p95 for 23 syllables. A fallback
to full search on those 31 inputs would exceed the three slow requests
the pooled target allows. The full search exceeded 500 ms on every
measured reverse request. Keep the shortcuts out of the converter.

### Local timing

The following command reproduces the earlier local tests. The full
`denoise` pipeline exceeded 4 GiB in a separate local test without a
memory cap. Omit `MemoryMax=4G` for that layout.

Use the following command on a Linux host with a user systemd session
and logical CPUs 0 and 2. It limits the process to those CPUs and 4 GiB
of memory. Each session uses two inference threads.

```sh
limit="systemd-run --user --scope --quiet -p MemoryMax=4G taskset -c 0,2"
nix develop --command bazel run --run_under="$limit" \
  //mandarin:benchmark -- "$m/evaluation/v1/references.jsonl" --warm "$d" \
  "$arch" "$layout" "$precision" "$m/data/cedict.txt" "$m/data/dict.txt"
```

The local test measures conversion through JSON serialization, including
queueing for the session. It excludes HTTP transport. Each direction uses
its own nearest-rank median, p90, and p99 lengths. The test warms each
length with three requests. It then runs three repetitions of 24 requests
at each concurrency level. Each repetition reports the time at rank 23
as p95 and counts all completed requests for throughput. Other work ran
on the same host during these measurements. Use the results for diagnosis
only. The Railway latency target requires a separate run on Railway.

## Correcting complete sentences with MacBERT

The [previous search](evaluation/polish/bert-polish-fp32.json) missed
69 of 8,011 single-answer inputs. Six of the 23 missing candidates
lacked a character at the required position. Eight lacked an adjacent
pair. For nine, the pool contained every pair across different sentences
but never combined them correctly. Eleven required one edit to a
candidate. Twelve required more.

Of the 46 answers below fifth, the confidence check skipped one and
the shortlist excluded 31. Chinese BERT ranked seven below fifth.
It ranked two first and five second through fifth, but the replacement
rules protected other candidates or required a larger lead.

The optional `denoise` layout uses the original MacBERT correction
head on complete sentences. It tries up to 24 edits that preserve
the syllables and up to 32 whole-word alternatives across 16 seeds.
It scores each resulting sentence again. The first trial lost four
previous hits. The final selector keeps first place fixed, protects
the classifier's top three, and requires stronger evidence to override
agreement between search directions. An alternative with no score
keeps its slot without blocking changes to other slots.

### Results and limits

The [10,000-row run](evaluation/denoise/bert-denoise-fp32.json) reused
cached outputs from unchanged stages. These rows informed selector
tuning. The [validation run](evaluation/denoise/validation.json)
ran the full pipeline and retained all 229 top-five hits. The selector
rules stayed fixed during evaluation on the
[fresh set](evaluation/fresh/bert-denoise-fp32.json). Both layouts
used the same upstream predictions for that comparison.

| Set                        | Inputs | Previous top five | New top five | Missing | Below fifth |
| -------------------------- | -----: | ----------------: | -----------: | ------: | ----------: |
| Original, one answer       |  8,011 |             7,942 |        7,944 |      22 |          45 |
| Original, multiple answers |  1,989 |             1,971 |        1,972 |       6 |          11 |
| Fresh, one answer          |    944 |               935 |          936 |       3 |           5 |
| Fresh, multiple answers    |    350 |               345 |          345 |       1 |           4 |

Neither set lost a previous hit. In each set, one missing answer
entered the pool but ranked below fifth. All top-five gains came from
answers already in the pool. One additional hit on fresh data gives
little evidence of a general improvement. The tone and ambiguous
reading checks still fail. Keep this layout experimental.

### Independent evaluation

The sampler shuffled unused [`Tatoeba` sentences](#candidate-sources)
with seed 386314 and selected 1,920 with 5 to 25 Hanzi and aligned
transcriptions. It excluded previous source IDs and compared Hanzi
and syllable sequences without tones both intact and with one deletion.
The overlap test includes accepted alternatives and training negatives.

For each batch of 96, two independent Codex sessions supplied readings
and two reconstructed Hanzi from pinyin without tones. All 80 sessions ran
without tools. They can share model biases. The
[review](evaluation/fresh/review.json) accepted 1,294 sentences,
rejected 323 source mismatches, and excluded 241 disagreements,
60 uncertain cases, and two dictionary conflicts. The
[references](evaluation/fresh/references.jsonl) retain attribution
and session IDs. The `validation` split selects the benchmark input
format. Keep these rows separate from training and tuning.

After preparing the earlier models, set `d` to the model directory
and use the same ONNX Runtime environment as for `polish`. Replay
the archived votes offline and run both evaluations from the repository
root.

```sh
m="$PWD/mandarin"
q=$(mktemp -d)
tar -xzf "$m/evaluation/fresh/verification.tar.gz" -C "$q"
nix develop --command bazel run //mandarin/verification:verify -- \
  "$q/queue.tsv" "$q/results" "$m/data/cedict.txt" --offline
cmp "$q/results/summary.json" "$m/evaluation/fresh/review.json"
nix develop --command bazel run //mandarin:train -- "$d" --denoise
(cd "$d" && sha256sum -c "$m/models/SHA256SUMS-denoise")
args=(--onnx "$d" bert denoise fp32
      "$m/data/cedict.txt" "$m/data/dict.txt" --context)
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" "${args[@]}"
nix develop --command bazel run //mandarin:benchmark -- \
  --validation "$m/evaluation/fresh/references.jsonl" "${args[@]}"
```

## Checking more alternatives for fifth place

### Where the previous pass lost answers

The [previous run](evaluation/cloze/bert-cloze-fp32.json) missed 86
of the 8,011 inputs with one reference.

- Of 29 missing answers, eight lacked a required character at its
  position. Nine more lacked an adjacent pair. The remaining 12 had
  every pair somewhere in the pool. Sixteen were one edit away from
  an existing candidate.
- Of 57 answers below fifth, the confidence threshold skipped 16
  inputs. The contextual shortlist excluded another 21 answers.
  Chinese BERT ranked five below fifth, eight second through fifth,
  and seven first. In four of those seven cases, a selected alternative
  had no score. Treating the missing value as positive infinity
  blocked the winner.

### Search and ranking changes

The optional `polish` layout evaluates a wider search when MacBERT
scores every candidate below 4 or disagrees with the first choice.
It estimates character scores from up to two sentence contexts,
checks single substitutions across the pool, and keeps up to 192 new
candidates. Chinese BERT then scores a shortlist of existing and new
sentences at disputed positions.

First place stays fixed. A challenger for a lower slot can trail the
leading score by up to six log units if it beats the weakest eligible
alternative by at least four. The selector protects strong agreement
between search directions. When MacBERT has a confident prediction,
the selector respects its explicit rejections.

A separate check compares the preceding context winner with scored
alternatives when one of the five lacks a score. For characters
outside the encoder vocabulary, dictionary support for an adjacent
pair can justify a substitution. This check requires a negatively
scored alternative to replace and preserves first place.

### Results and stopping point

| Single-reference inputs | Previous | Wider search |
| ----------------------- | -------: | -----------: |
| Missing from the pool   |       29 |           23 |
| Present but below fifth |       57 |           46 |
| First choice            |    7,574 |        7,574 |
| First five              |    7,925 |        7,942 |

The [frozen run](evaluation/polish/bert-polish-fp32.json) retained
all 7,925 previous hits. Six missing answers entered the pool. One
reached the first five and five entered the lower ranks. Sixteen of
the 57 previous ranking misses reached the first five. On the 1,989
inputs with multiple answers, hits rose from 1,968 to 1,971 without
losses. The [validation run](evaluation/polish/validation.json) used
the complete pipeline and retained all 229 top-five hits.

The first set of safeguards reached 7,935 unique hits. Checking
2,497 additional inputs where the models disagreed raised this to
7,936. Comparing challengers with the weakest eligible alternative
raised it to 7,942. A broader dictionary rule lost five previous
hits. A follow-up replay tested 36 combinations of score margins
and slot protections on unchanged selections. None gained hits
without losses. The remaining 23 coverage failures include six
missing characters, eight missing pairs, and nine incomplete paths.
Of the 46 ranking misses, one skipped the wider pass, 31 missed
the shortlist, seven scored below fifth, and seven scored within
five but failed selection.

Use the [expanded model setup](#more-training-data-for-reverse-conversion)
and replace `bert expanded fp32` with `bert polish fp32`. The frozen
run reused unchanged predictions and replayed saved scores for the
selection trials. These comparisons reflect repeated tuning on the
same references. Use fresh, independently verified inputs to assess
generalization before further tuning. This experiment leaves the
deployed service and the forward model unchanged.

## Predicting disputed characters from context

### Diagnosis after whole-word search

Replaying the [whole-word run](evaluation/phrases/bert-phrases-fp32.json)
reproduced the saved scores. Of 33 missing answers, 12 lacked a
character at the required position. Another eight lacked an adjacent
pair. The other 13 had all the pairs across different candidates.
The nearest candidate needed one edit for 17 answers and multiple
edits for 16.

Of 61 ranking misses, the MacBERT shortlist skipped 11. MacBERT
ranked 43 below fifth. It put six in positions two through five and
one first, but the selection rules kept other candidates.

### Search across word boundaries

The optional `cloze` layout runs when the highest sentence score
is below 3. It masks spans of one to four characters in the leading
sentence. Averaging predictions for both ends lets the search cross
word boundaries without relying on a single neighboring character.
It combines these predictions with dictionary pair counts and keeps
up to 64 paths.

The search also masks individual positions in several candidates.
It keeps up to 128 edits by score improvement and sends up to eight
to the final comparison. Chinese BERT predicts each disputed character
from the rest of its sentence. The selector sums log probabilities over
the same positions for every contender and requires a lead of at least
two over the strongest selected answer. First place stays fixed.

One new edit displaced a previous hit in an early run. The selector
now requires every selected sentence to have a negative MacBERT
score before an edit that MacBERT never scored can replace one.

### Results with character prediction

| Single-reference inputs | Whole words | With character prediction |
| ----------------------- | ----------: | ------------------------: |
| Missing from the pool   |          33 |                        29 |
| Present but below fifth |          61 |                        57 |
| First choice            |       7,574 |                     7,574 |
| First five              |       7,917 |                     7,925 |

The [frozen run](evaluation/cloze/bert-cloze-fp32.json) retained all
7,917 previous hits. Four missing answers entered the pool. One
reached the first five and three entered the lower ranks. Seven
previous ranking misses reached the first five. For inputs with
multiple references, hits rose from 1,964 to 1,968 of 1,989 with
no losses.

Use the [expanded model setup](#more-training-data-for-reverse-conversion)
and replace `bert expanded fp32` with `bert cloze fp32`. The frozen
run reused unchanged stages. The final selector replay used saved
model scores and verified the previous selections for every row.
Repeated analysis of this benchmark informed the changes, so the
gains need confirmation on fresh inputs.
The [validation run](evaluation/cloze/validation.json) used the complete
pipeline and retained all 229 top-five hits.

## Whole words in reverse conversion

### Why the previous search missed answers

A replay matched the [previous report](evaluation/expanded/bert-expanded-fp32.json)
on all 10,000 inputs. Among the 8,011 inputs with one reference,
41 answers were missing. For 15, no candidate had a required character
at its position. Another 11 lacked an adjacent pair. The other 15 had
all the pairs across different candidates. Even the nearest candidate
needed multiple edits for 19 answers.

Another 64 answers were in the pool but outside the first five.
The shortlist excluded 26 before the final encoder ran. MacBERT
ranked 30 below fifth. Seven ranked second through fifth, but only
the leader could challenge the selected answers. One ranked first
with a lead below the required 0.75.

### Search and selection changes

The optional `phrases` layout replaces two to four syllables with a
dictionary word. It tries repeated words separately and together.
For example, it can replace both copies of a homophone without
keeping a partially corrected sentence in the beam. The search adds
up to 96 alternatives when the highest score is below 1, up to 32
below 4, and none otherwise.

MacBERT also scores the Chinese BERT leader and candidates supported
by two search directions if the shortlist skipped them. When the
highest original score is below 3, it revisits the first 16 candidates.
The selector keeps first place fixed and can change one alternative.
Previously rejected candidates need independent support. An initial
trial without that safeguard lost seven previous hits.

An early validation run lost one answer when two rare characters
mapped to the same unknown token. The selector now excludes new
alternatives containing Hanzi outside the encoder vocabulary.

### Results with whole words

| Single-reference inputs | Previous | With whole words |
| ----------------------- | -------: | ---------------: |
| Missing from the pool   |       41 |               33 |
| Present but below fifth |       64 |               61 |
| First choice            |    7,574 |            7,574 |
| First five              |    7,906 |            7,917 |

The [frozen run](evaluation/phrases/bert-phrases-fp32.json) kept all
7,906 previous hits. Eight missing answers entered the pool. Six
reached the first five and two joined the lower ranks. Five of the
64 previous ranking misses reached the first five. On inputs with
multiple references, hits increased from 1,960 to 1,964 out of 1,989
with no losses. The [validation run](evaluation/phrases/validation.json)
used the complete pipeline. All 229 inputs had an accepted answer
in the first five.

Use the [expanded model setup](#more-training-data-for-reverse-conversion)
and replace `bert expanded fp32` with `bert phrases fp32`. The frozen
run reused cached predictions from unchanged stages and recomputed
the new scores and selection. The search and selection changes reflect
repeated analysis of this benchmark. A new evaluation sample would
help measure how well they generalize.

## More training data for reverse conversion

### Where the previous search lost answers

The [previous run](evaluation/review/bert-listwise-fp32.json) found
7,900 of 8,011 unique answers in the first five. A replay separated
coverage failures from selection failures.

- Of 45 missing answers, 15 lacked a character at the required position.
  Another 16 lacked an adjacent pair. The remaining 14 had every pair
  somewhere in the pool, but no candidate joined them all. Only 24
  were one edit away from any candidate.
- Of 66 answers outside the first five, three missed the shortlist.
  MacBERT ranked 42 below fifth. Selection rules excluded the other
  21 despite a top-five score, including eight first choices.
- Two of those 66 had previously succeeded. A close score triggered a
  swap in both cases. One displaced candidate had support from two
  search directions. Chinese BERT ranked the other first.

### Training and selection

Four independent reviews per sentence accepted 1,319 of 1,920 unused
[`Tatoeba` sentences](#candidate-sources). The verifier rejected 285
source mismatches, 261 disagreements, 54 uncertain cases, and one
dictionary conflict. Another 29 verified sentences came from earlier
reviews. The [additional records](training/reverse-extra.jsonl) retain
attribution and review identifiers. The pipeline screened for exact and near
duplicates against existing training, validation, and evaluation data.

The 2,266 source sentences provided 3,124 positive examples including
agreed alternatives. MacBERT trained for four epochs with 21,864
negative examples. Alternative answers supply reverse training data
only. They can differ in tone from the original.

The new encoder scores candidates from earlier searches. When the
highest score falls below 3, the search combines character support,
dictionary homophones, and adjacent pair frequencies across the
sentence. It keeps up to 256 paths. If all scores remain negative,
the search tries the leading dictionary homophone at one position
at a time across the pool. It scores up to 768 additional sentences.
The selector protects the first
choice and tries to restore candidates with independent support after
a close swap when the highest score is nonnegative. A new challenger must beat the runner-up by at least
0.75 and the highest-scoring selected answer by at least 1.

Follow the [previous training steps](#reproduce-the-run) to prepare
both encoders. Train the additional ranker and check the exports.

```sh
nix develop --command bazel run //mandarin:train -- "$d" --expanded
manifest="$m/models/SHA256SUMS-expanded"
(cd "$d" && sha256sum -c "$manifest")
```

Repeat the previous benchmark command with `bert expanded fp32`
in place of `bert listwise fp32`. The frozen run reused cached scores
and candidates from unchanged stages. The validation run checked
the complete pipeline.

### Results with more training data

The [frozen run](evaluation/expanded/bert-expanded-fp32.json) kept
all 7,900 previous top-five hits. It recovered six of the 66
low-ranked answers, including both regressions. The dictionary
fallback added four missing answers to the pool. All four ranked
below fifth, leaving 41 missing and 64 below fifth.

| Unique answers | Previous | Expanded |
| -------------- | -------: | -------: |
| In the pool    |    7,966 |    7,970 |
| First choice   |    7,574 |    7,574 |
| First five     |    7,900 |    7,906 |

The 1,989 inputs with multiple answers retained 1,960 top-five hits.
On [validation](evaluation/expanded/validation.json), 174 of 185
unique answers ranked first and all 185 appeared in the first five.
Repeated analysis of the frozen errors informed the search rules.
These figures measure progress on this benchmark. A fresh sample
would help estimate accuracy on unseen inputs. Independent AI reviews
can share biases. This local experiment leaves production unchanged.

## Second pass for uncertain reverse conversions

### Why the first pass missed answers

A replay of the [first pass](evaluation/listwise/bert-listwise-fp32.json)
at `90801b7d` reproduced the 7,899 top-five hits among 8,011 inputs
with one reference.

- Of the 50 missing answers, 16 lacked a required character at its
  position. For 34, the search had the characters but missed the
  combination. The nearest candidate needed one edit for 28 answers,
  two for 16, and more for six. Only five answers were one edit from
  any of MacBERT's five leading candidates.
- Of the 62 low-ranked answers, 14 never reached MacBERT's shortlist.
  MacBERT placed 30 below fifth. It placed the other 18 in its first
  five, including seven first choices, but score margins and slot
  protections kept them out of the final five.
- The previous regression was one of the 30. Chinese BERT ranked the
  answer second, but MacBERT placed 187 candidates ahead of it. The answer had only one
  directional vote, so the first pass replaced it even though MacBERT's
  two leading alternatives differed by just 0.28 points.

### How the second pass works

The [reranking command](#reproduce-the-run) now runs a second pass.
When the previous five candidates all score below 2 on MacBERT, the
search revisits up to 48 original candidates by combined score. If all
five scores are negative, it revisits the entire original pool.

The search combines prefixes and suffixes from each model's 32 leading
candidates at matching character positions. It also distributes
homophone substitutions across syllables. The search adds up to 48
candidates, or up to 256 when all five scores are negative.

If MacBERT's top two scores differ by less than 0.5, the ranker can
restore a displaced alternative from the top three choices of Chinese BERT.
Otherwise, a challenger needs a lead of at least 0.75 and must beat
the strongest incumbent by at least one point. It can replace only
an alternative with no directional votes outside the top three choices of Chinese BERT.
The first choice stays fixed.

### Results after the second pass

Both runs reused the previous pools and model scores, checked the prior
selections, and computed new scores locally. Clean validation matched
the [replay](evaluation/review/validation.json) byte for byte. All 185
single-reference inputs retained their top-five hits and 174 matched
in first place.

The [initial run](evaluation/review/edits.json) tried single edits and
allowed swaps against alternatives with one vote. It recovered one
missing answer, promoted four low-ranked answers, and lost three hits.
The [revised run](evaluation/review/bert-listwise-fp32.json) added
prefix and suffix combinations and tightened the swap rule.

| Metric            | First pass | Revised search | Accuracy |
| ----------------- | ---------: | -------------: | -------: |
| Reference in pool |      7,961 |          7,966 |   99.44% |
| First place       |      7,574 |          7,574 |   94.55% |
| First five        |      7,899 |          7,900 |   98.61% |

The revised search recovered five of 50 missing answers. One reached
the first five. Two of 62 low-ranked answers reached the first five,
including the previous regression. The ranker retained 7,897 of 7,899
hits. That leaves 45 missing answers and 66 below fifth, including
60 earlier misses, four recovered candidates, and two new losses.
For the separate group of 1,989 inputs with multiple references,
top-five matches rose from 1,959 to 1,960 with no losses.

Both reverse targets passed. Forward tone and ambiguous reading checks
still block qualification. Earlier timings exclude this additional work.
The first frozen run informed the revision. Use fresh inputs to check
whether the small gain generalizes before deploying it.

## Reranking with a second encoder

### Diagnosis

A replay of the [independent-mask results](evaluation/mask/bert-separate-fp32.json)
at `a1144e0c` matched the 7,889 top-five hits among 8,011 inputs with
one reference. Of the 54 missing answers, 20 lacked a required character
at its position. For 34, the pool contained the characters in the right
positions but the search never retained the full combination. Only six
were one edit from an existing top-five result.

Of the 68 ranking misses, the original sentence classifier placed 46
below fifth. The other 22 fell out after combining scores or selecting
alternatives. Only 12 of the 68 reached the first five by combined
score before selection. For 29 of the 68, no directional search returned the answer.

### Training and search

The [trainer](models/fit.py) fine-tunes the last MacBERT layer and a
token error detector. It combines a loss for identifying changed tokens
with a loss for picking the verified sentence from a group of alternatives.
The 918 verified training sentences yielded 6,424 negatives, including
synthetic homophone substitutions. The trainer excludes accepted training
answers from negatives. Some substitutions could still be valid Chinese.
Training uses seed 3863 and four epochs. It reads no validation or frozen
references. Two local runs produced identical FP32 and INT8 exports.

The optional [reranking stage](models/list.rs) scores the previous top
five, the strongest classifier candidates, and up to 32 candidates by
combined score. It scores the entire pool when every classifier score
is below −8. It proposes new candidates using dictionary search,
recombined prefixes and suffixes, and homophone replacements.

MacBERT can move a previous alternative into first place with a lead
of at least three points. It compares existing alternatives separately
so similar new spellings cannot crowd them out. A challenger must clear
a score margin and can only displace an alternative with support from
fewer than two directional searches.

### Reproduce the run

Use the [training setup](#train-and-export-the-models) and
[ONNX runtime setup](#run-the-onnx-benchmark). The comparison flag is
optional and requires the previous ranker.

```sh
nix develop --command bazel run //mandarin:train -- "$d" --context
nix develop --command bazel run //mandarin:train -- "$d" --list
manifest="$m/models/SHA256SUMS-list"
(cd "$d" && sha256sum -c "$manifest")
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" --onnx "$d" \
  bert listwise fp32 "$m/data/cedict.txt" "$m/data/dict.txt" --context \
  --compare-ranker "$HOME/.cache/mandarin-v2/bert/rank-fp32.onnx"
```

### Results with a second encoder

The [validation report](evaluation/listwise/validation.json) improved
from 172 to 174 first-place hits and from 184 to 185 top-five hits out
of 185. A clean run matched the replay byte for byte. Validation informed
the margins and search depth.

The [frozen run](evaluation/listwise/bert-listwise-fp32.json) reused
the saved independent-mask pools and scores. MacBERT scored 567,231
candidates across 10,000 inputs, including 236,299 new candidates.
On the same shortlisted existing candidates, the MacBERT classifier
alone improved top-five hits from 7,543 to 7,686 but reduced first-place
hits from 6,551 to 6,378. The combined system retained Chinese BERT
and the previous search rules.

| Metric            | Independent masks | Combined models | Accuracy |
| ----------------- | ----------------: | --------------: | -------: |
| Reference in pool |             7,957 |           7,961 |   99.38% |
| First place       |             7,556 |           7,574 |   94.55% |
| First five        |             7,889 |           7,899 |   98.60% |

Among the 8,011 single-reference inputs, 27 gained a first-place match
and nine lost one. The search recovered four of the 54 missing answers.
One reached the first five. MacBERT evaluated 54 of the 68 low-ranked
answers and the combined system promoted ten. It retained 7,888 of
7,889 previous top-five hits. That leaves 50 answers outside the pool
and 62 below fifth, including three recovered answers and one new loss.

Both reverse targets passed. Forward tone and ambiguous reading checks
still block qualification. Earlier latency measurements exclude the
new encoder. Repeated evaluation on these inputs limits how well these
gains predict performance on new sentences.

## Independent masks and late swaps

### Diagnosis

Replaying the [combined evidence report](evaluation/mix/bert-separate-fp32.json)
at `3cfe7c8f` reproduced the 59 missing answers and 65 low-ranked
answers among 8,011 inputs with one reference.

- For 26 missing answers, at least one required character never appeared
  at its position. The other 33 had all required characters available,
  but the search failed to combine them into the reference sentence.
- The classifier alone placed 43 of the 65 below fifth. The other 22
  lost places when the ranker applied search evidence and selected
  alternatives. Fourteen of the 65 were still in the first five by
  combined score before the final selection.
- Both previous regressions ranked first by classifier score and fifth
  by combined score. Each had support from one directional search.
  A late swap replaced each with a candidate supported by two searches.

### Changes and tradeoffs

The [comparison command](#run-the-comparison) now masks each position
independently in the previous winner. When all classifier scores are
negative, it also tries the classifier's first choice if that differs.
The search considers dictionary homophones in the model vocabulary,
even if no previous sentence contained them. It keeps 16 combinations
per seed, or 96 when all scores are negative.

The first ranking attempt restored both regressions but lost four
other top-five hits and one first-place match on the frozen set.
The revised rule keeps the previous first choice. It reverses a late
swap when the displaced classifier winner was in the wider search's
first five and remains in the first five by combined score. A new
candidate needs a positive leading classifier score and a combined
rank of fifth or better to challenge a weak alternative.

The [validation report](evaluation/mask/validation.json) retained all
184 previous top-five matches and 172 first-place matches out of 185.
A clean run reproduced the replay report byte for byte.

### Frozen results with independent masks

The [frozen report](evaluation/mask/bert-separate-fp32.json) uses separate
FP32 Chinese BERT models. The run scored 200,626 new candidates across
10,000 inputs. All previous candidates and scores matched the saved
search exactly. The table covers inputs with one reference.

| Metric            | Combined evidence | Independent masks | Accuracy |
| ----------------- | ----------------: | ----------------: | -------: |
| Reference in pool |             7,952 |             7,957 |   99.33% |
| First place       |             7,556 |             7,556 |   94.32% |
| First five        |             7,887 |             7,889 |   98.48% |

The search recovered one answer missing a character and four missing
a combination. All five ranked below fifth. The ranking change restored
both regressions and retained all previous top-five hits. That leaves
54 missing answers and 68 below fifth, including 63 earlier misses.

Only the ranking change improved top-five accuracy. The additional
search increases computation, and earlier timings exclude it. The
ranking revision followed a frozen run, so use a fresh evaluation set
to estimate gains on unseen inputs. Both reverse targets
passed. Forward tone and ambiguous reading checks still block release.

## Combining evidence across reverse candidates

### Where answers were lost

A replay of the [wider search](evaluation/wide/bert-separate-fp32.json)
reproduced its coverage and top-five totals. The 70 missing answers
fell into three groups.

| What the previous pool contained at the required positions   | Missing | Recovered |
| ------------------------------------------------------------ | ------: | --------: |
| At least one required character was absent                   |      27 |         1 |
| All characters were present, but an adjacent pair was absent |      25 |         5 |
| All pairs were present, but the complete sentence was absent |      18 |         5 |

The previous search could only join paths at a shared character.
Even when every pair existed, the search could skip recombination
or prune the complete path.

The classifier alone ranked 37 of the 61 remaining answers below fifth.
The other 24 fell below fifth after the ranker combined search evidence
and reserved or replaced alternatives. The 61 included 12 regressions.
Of those 12, the final replacement rule displaced 7. Nine of the 12
had been in the first five by combined score before reservations and
replacements. These counts overlap.

### Changes to search and ranking

The [comparison command](#run-the-comparison) now sums evidence for
each character at each position across the scored sentences. A second
dictionary search uses those weights to propose additional words.
The search can join characters that never appeared together. It uses
pair frequencies to score combinations and keeps 64 partial paths
when all existing scores are negative, or 12 otherwise.

The ranker keeps the highest combined score and fills the remaining
slots from the previous top five. It then checks alternatives supported
by the earlier beam search or classifier. These swaps preserve the
winner and candidates from the earlier beam top five. A challenger
can replace a weakly supported alternative. To displace one supported
by two or more beams, it needs at least as much beam and pair evidence
or a positive classifier score more than two points ahead of the runner-up.

On [validation](evaluation/mix/validation.json), coverage stayed at
185 of 185 and first-place matches stayed at 172. Top-five matches
rose from 183 to 184 with all previous hits retained. A clean run
reproduced the validation replay byte for byte.

### Frozen results after combining evidence

The [frozen report](evaluation/mix/bert-separate-fp32.json) uses separate
FP32 Chinese BERT models. The run scored 81,162 additional candidates
across 10,000 inputs. A comparison confirmed that every previous
candidate and score remained unchanged. The table covers the 8,011
inputs with one reference.

| Metric            | Wider search | Combined evidence | Accuracy |
| ----------------- | -----------: | ----------------: | -------: |
| Reference in pool |        7,941 |             7,952 |   99.26% |
| First place       |        7,555 |             7,556 |   94.32% |
| First five        |        7,880 |             7,887 |   98.45% |

Two of the 11 recovered candidates reached the first five. Seven of
the 61 low-ranked answers reached the first five, all from the 12
previous regressions. The ranker retained 7,878 of 7,880 previous
hits. That leaves 59 missing answers and 65 below fifth, including
9 recovered candidates, 54 previous misses, and 2 new regressions.

Both reverse targets passed. Forward tone and ambiguous reading checks
still block qualification. Earlier latency measurements exclude this
additional search. Repeated evaluation on the same frozen inputs limits
what these gains predict about performance on new sentences.

## Wider reverse search and ranking safeguards

### Why the previous beam search missed answers

A replay of the [beam report](evaluation/beam/bert-separate-fp32.json)
at `220337fe` reproduced the 110 missing answers and 42 ranking misses
among 8,011 inputs with one reference.

- The confidence cutoff skipped beam search for 16 of the 110 inputs.
  For 73, candidates contained every required character at the correct
  position, but no path combined them all. For 37, at least one required
  character was absent at its position. These groups overlap with the
  skipped inputs.
- The sentence classifier alone placed 29 of the 42 below fifth.
  The remaining 13 lost places after the ranker applied search evidence
  and reserved slots. Four of the 42 would have made the first five
  before the ranker reserved slots.
- All three regressions fell within those 13. Two ranked first and one
  ranked fifth by classifier score. The combined scores placed them
  fourth, seventh, and eighth. Reserved slots displaced the fourth.

### Search and ranking changes

The [comparison command](#run-the-comparison) now also runs a single-mask
search from right to left on every input. It keeps five paths, or 12
if every previous sentence score is negative. In that case, the search
also combines paths at shared characters. Every adjacent pair must occur
at the same position in a candidate. The search weighs pair counts from
the frequency dictionary and the candidate pool. It keeps up to 64 paths
at each step, or 256 if all previous scores are below −5.

The ranker can replace the weakest unreserved alternative with a candidate
from the first ten. It preserves the winner and consensus slots. When
all original span scores are negative, it considers the classifier's
first choice if the span ranker also placed it in the first five. Other
classifier top-five choices also need support from two beams. Otherwise,
a challenger needs stronger dictionary pair evidence and at least as
many supporting beams as the displaced result, with a minimum of two.

On the [validation set](evaluation/wide/validation.json), coverage rose
from 183 to 185 of 185. First-place matches rose from 169 to 172.
Top-five matches rose from 182 to 183, retaining every previous hit.
Both recovered candidates still ranked below fifth.

### Frozen results with wider search

The [frozen report](evaluation/wide/bert-separate-fp32.json) uses separate
FP32 Chinese BERT models. The run reused the previous candidates and
scores for all 10,000 inputs and scored 296,353 new candidates. A check
confirmed that every previous candidate and score remained unchanged.
A clean validation run reproduced the replay report byte for byte.

| Metric            | Previous beam search | Wider search | Accuracy |
| ----------------- | -------------------: | -----------: | -------: |
| Reference in pool |                7,901 |        7,941 |   99.13% |
| First place       |                7,511 |        7,555 |   94.31% |
| First five        |                7,859 |        7,880 |   98.36% |

The search recovered 40 of 110 missing candidates and placed 27 in the
first five. It promoted 6 of the 42 low-ranked answers, including all
3 previous regressions. It retained 7,847 of 7,859 previous hits.
That leaves 70 missing answers and 61 below fifth, including 13 newly
recovered candidates, 36 previous misses, and 12 new regressions.

Both reverse targets passed. The forward tone and ambiguous reading
checks still block production qualification. The earlier latency
measurements exclude the wider search.

## Reverse beam search

This section describes the search at `220337fe`.

### Why answers disappeared

A replay of the [paired-mask benchmark](evaluation/spans/bert-separate-fp32.json)
at `6b6e5913` reproduced the stored scores. Among
8,011 inputs with one reference, three overlapping groups explain the
top-five misses.

- The pool lacked 353 answers. A sentence score of at least 4 stopped
  local edits on 33 inputs. The other 320 still missed after two rounds
  of edits to the leading sentence. The search tried only four frequent
  replacements per span. For 141 of the 353 inputs, even the closest
  candidate differed from the reference in at least two characters.
- The pool contained 62 answers that ranked below fifth. The classifier
  alone placed 60 below fifth. Rank adjustments pushed the other two
  below fifth. Local edits displaced 21 of the 62 from the first five.
- Those 62 included all 30 answers that the earlier contextual search
  had placed in the first five. The classifier alone ranked all 30 below
  fifth. The search order alone would have kept 29. Local edits displaced
  13 of the 30.

### How the benchmark keeps alternatives

With `--context`, the benchmark keeps the previous pool. If every sentence
score is below 10, it runs three searches from the leading sentence.
Two mask adjacent characters and move in opposite directions. One masks
a single character and moves forward. Each search considers every matching
dictionary character in the model vocabulary and keeps five partial
sentences by cumulative log probability. This lets the search change
several characters together. It adds up to 15 distinct sentences.

The ranker rewards characters that appear at the same position across
those lists and the previous top five. It also accounts for each sentence's
rank in each search. It reserves up to four places for candidates that
appear in the first five of at least four searches, then for candidates
that both the original single-mask search and the previous ranker placed
in the first five. The highest combined score always gets a place.

On the [validation set](evaluation/beam/validation.json), coverage rose
from 171 to 183 of 185 unique inputs. First-place matches rose from 161
to 169. Top-five matches rose from 168 to 182, with all 168 retained.
A clean run reproduced the validation replay byte for byte.

### Frozen results with beam search

The [frozen report](evaluation/beam/bert-separate-fp32.json) uses separate
FP32 Chinese BERT models. The run reused the verified paired-mask pools
and scores and evaluated the new search on all 10,000 inputs. The table
covers the 8,011 inputs with one reference.

| Metric            | Paired masks | Beam search | Accuracy |
| ----------------- | -----------: | ----------: | -------: |
| Reference in pool |        7,658 |       7,901 |   98.63% |
| First place       |        7,155 |       7,511 |   93.76% |
| First five        |        7,596 |       7,859 |   98.10% |

The pool recovered 243 of 353 missing answers. Of those, 229 reached the
first five. Another 37 of the 62 low-ranked answers reached the first
five, including 21 of the 30 earlier regressions. The new ranking kept
7,593 of 7,596 previous hits. That leaves 110 answers outside the pool
and 42 below fifth. These 42 include 14 recovered candidates, 25 previous misses, and
3 new regressions.

Both reverse accuracy checks passed. The forward model still failed the
tone and ambiguous reading checks and missed the tones in 他睡着了 and
我今晚睡得着. The model doesn't qualify for production. The
[comparison command](#run-the-comparison) now runs beam search. Earlier
timings exclude this work.

## Paired masks and corrected token IDs

This section describes the search at `6b6e5913`.

The vocabulary contains the Unicode line separator `U+2028` in two tokens.
Python's `splitlines()` split those tokens. Rust split the vocabulary on
line feeds. For the 918 positive and negative training pairs, 17,131 of
17,148 common Hanzi positions used an ID one higher in training than in
inference. The trainer now splits only on line feeds and checks the token
count against the encoder's embedding table. Both architectures use the
same vocabulary. All shared and separate models have new weights.

### How the search works

One wrong character can reinforce the wrong reading of its neighbor.
For example, masking only one character in 河北 can favor the place name
even when the sentence calls for 喝杯. The search keeps all candidates
from the [previous search](#contextual-candidate-search). It also masks
two adjacent Hanzi together in the leading sentence, then adds a round of
single-character predictions if the result changes. Masks stop at sentence
boundaries, punctuation, and copied text.

The ranker adds up to 16 distinct candidates from this search. It scores
each sentence using the corrected model and subtracts
`ln(previous rank) + 0.5 × ln(paired rank)`. Ranks start at one. An absent
sentence gets rank 33 in the previous pool or 17 in the paired list.

When every raw neural score is below 4, the search tries replacing one
span of the leading sentence at a time. It considers up to four dictionary
entries per span, keeps distinct sentences, and scores only new candidates.
It repeats once if all scores stay below 4. This threshold comes from
validation with separate FP32 Chinese BERT. The new search increases the
amount of CPU work. The interactive server still uses the count model.

### Validation

On the 185 unique inputs, the previous search found 161 accepted answers.
Paired masks raised coverage to 167. The corrected ranker placed 166 of
these answers within five. All 18 missing answers were among the 93 of
229 validation rows where every raw score fell below 4.
[Local substitutions](evaluation/spans/validation.json) raised coverage
to 171 and placed 161 answers first and 168 within five.

### Frozen results with paired masks

The [frozen comparison](evaluation/spans/bert-separate-fp32.json) replayed
the old ranker on the previous pool for each of the same 10,000 inputs.
The table covers 8,011 inputs with one accepted answer.

| Metric             |       Previous |      Corrected |
| ------------------ | -------------: | -------------: |
| Candidate coverage | 7,175 (89.56%) | 7,658 (95.59%) |
| First choice       | 5,778 (72.13%) | 7,155 (89.31%) |
| Within five        | 6,574 (82.06%) | 7,596 (94.82%) |

The leading candidate had adjacent incorrect Hanzi in 770 of 836 pool
misses and 526 of 601 ranking misses. Only 20 of the 601 started in the
first five before the old neural sort. The other 581 started lower and
the old ranker failed to promote them.

The expanded pool recovered 483 missing answers, of which 469 reached
the first five. The new ranker promoted 583 previous ranking misses and
displaced 30 previous hits. That leaves 353 answers outside the pool and
62 below fifth place. The comparison measures the combined effect of
training, search, and ranking changes.

The model passed the targets for first-choice improvement and ambiguous
error reduction. It missed the four absolute accuracy targets. It also
missed the required pronunciations for 他睡着了 and 我今晚睡得着 and
the first reverse choice for 我今晚睡得着.

### Run the comparison

Use the model directory and runtime from the training and benchmark
commands. Export the span model from the pinned Chinese BERT
checkpoint. The optional `--compare-ranker` flag replays the previous
ranker on the original candidates for diagnostics. It doesn't affect
candidate selection or ranking. Omit the flag and its argument if the
[previous weights](models/SHA256SUMS-v2) are unavailable.

```sh
nix develop --command bazel run //mandarin:train -- "$d" --context
manifest="$PWD/mandarin/models/SHA256SUMS-v3"
(cd "$d" && sha256sum -c "$manifest")
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" --onnx "$d" \
  bert separate fp32 "$m/data/cedict.txt" "$m/data/dict.txt" --context \
  --compare-ranker "$HOME/.cache/mandarin-v2/bert/rank-fp32.onnx"
```

Use `--context` without the comparison flag for warm measurements.
The old latency results exclude the paired masks and local substitutions.

## Contextual candidate search

This section describes the previous implementation at commit `400db258`.
Use that revision and a separate `mandarin-v2` directory to reproduce it.

The [dictionary diagnostic](evaluation/context/dictionary.json) found that
all 2,303 missing unique answers had valid paths. To check reachability,
`--pool` locks the Hanzi of each missed answer to its input syllables and
compares the complete output with the reference. Only the diagnostic uses
these locks. Word frequencies alone put these paths below the search limit
before the neural ranker could score them.

With `--context`, the benchmark starts with the dictionary's leading sentence.
It masks one Hanzi at a time and asks the original Chinese BERT masked
language model to predict it. Each homophone in the model vocabulary
receives a bonus of up to 12 points. Each point below the leading homophone's
raw score reduces the bonus by one, down to zero. The decoder adds these
bonuses to dictionary scores before pruning. If the leading sentence changes,
the decoder repeats the process once with that sentence and adds the new
bonuses to the first round.

The ranker scores the 16 leading contextual candidates followed by any
distinct candidates from the original 16. It uses the combined list order
in the [ranking formula](#reverse-ranking-fix). The interactive server
still uses the original dictionary and count model.

On 185 unique validation inputs, [one pass](evaluation/context/one-pass.json)
recovered 27 of 54 misses. [Two passes](evaluation/context/validation.json)
recovered 30. Both displaced six previous hits within the first 16.
Including the original candidates restored all six, for 161 hits in the
merged pool. The report fields `retained` and `recovered` describe the
first 16. The field `pool32` covers the merged pool.

### Frozen results with contextual search

The [frozen rerun](evaluation/context/bert-separate-fp32.json) used the
same separate FP32 Chinese BERT reading and ranking heads. The table
covers the 8,011 inputs with one accepted answer.

| Search                           | First 16 | Full pool | Rank one | Within five |
| -------------------------------- | -------: | --------: | -------: | ----------: |
| Dictionary with reranking        |    5,708 |     5,708 |    3,199 |       4,889 |
| Context with dictionary fallback |    6,935 |     7,175 |    5,778 |       6,574 |

Context recovered 1,467 of the 2,303 missing answers. The fallback kept
the 240 original hits that context displaced. Of the remaining top-five
misses, 836 answers fell outside the merged pool and 601 fell below
fifth place during ranking.

First-choice accuracy rose to 72.13% and top-five accuracy to 82.06%.
The gain over the dictionary exceeds ten percentage points. The model
still misses the other five accuracy targets and fails the mandatory
examples as a group. Forward scores stayed unchanged.

### Reproduce the search

Use the environment and model directory from the ONNX benchmark.
The extra export uses the pinned Chinese BERT checkpoint and requires
no training. It uses FP32 because INT8 conversion transposes the
shared input embeddings. Verify the [checksum](models/SHA256SUMS-context)
before running the benchmark.

```sh
nix develop --command bazel run //mandarin:train -- "$d" --context
manifest="$PWD/mandarin/models/SHA256SUMS-context"
(cd "$d" && sha256sum -c "$manifest")
nix develop --command bazel run //mandarin:benchmark -- \
  --qualify "$m/evaluation/baseline-v1.json" \
  "$m/evaluation/v1/references.jsonl" --onnx "$d" \
  bert separate fp32 "$m/data/cedict.txt" "$m/data/dict.txt" --context
```

Append `--context` to the validation or warm command to run the same
search with FP32 Chinese BERT. The additional session and masked
predictions increase memory and computation. The original latency
measurements exclude this work.

## Reverse ranking fix

The neural ranker learned to distinguish each training sentence from one
synthetic homophone substitution. Sorting all 16 candidates by that score
alone discarded the dictionary's word frequency information. On the 185
unique validation inputs, that sort displaced 41 of the dictionary's 110
correct answers from the first five and recovered 11 others.

The validation runs varied the weight of the neural score and kept the
separate FP32 Chinese BERT weights fixed. The table counts correct
answers for unique inputs. The combined score is
`weight × neural score − ln(dictionary rank)`, where ranks start at one.

| Neural weight | Rank one | Within five | Displaced | Recovered |
| ------------: | -------: | ----------: | --------: | --------: |
|             0 |       75 |         110 |         0 |         0 |
|        0.0625 |       75 |         111 |         0 |         1 |
|         0.125 |       76 |         112 |         0 |         2 |
|          0.25 |       78 |         111 |         2 |         3 |
|           0.5 |       73 |         108 |         6 |         4 |
|             1 |       58 |         108 |        12 |        10 |

A weight of 0.125 recovered the most additional answers without displacing
any correct dictionary answers from the first five. The
[validation report](evaluation/rerank/validation.json)
also covers inputs with multiple accepted answers.

### Frozen results with dictionary rank

The [frozen rerun](evaluation/rerank/bert-separate-fp32.json) used the
same 10,000 sentences, weights, and candidate pool. For the 8,011 inputs
with one accepted answer, the combined score improved the first choice
by 2,376 answers and the first five by 1,576 over neural scoring alone.

| Ranking method | Rank one | Within five |
| -------------- | -------: | ----------: |
| Dictionary     |    3,200 |       4,796 |
| Neural only    |      823 |       3,313 |
| Combined       |    3,199 |       4,889 |

The combined score placed 93 more answers within five than the dictionary
but missed one more first choice overall. Of the 3,122 remaining misses
within five, 2,303 answers never entered the candidate pool and 819 fell
below fifth place. Forward scores stayed unchanged. The model still
misses all six accuracy targets.

## Expanded training and candidate search

To reproduce the original neural ranking in this experiment, use commit
`6ab720f6`.

The [second training split](README.md#expanded-training-data-for-the-onnx-models)
increased the number of training examples from 16 to 918. The scorer now
considers 16 reverse candidates before selecting five.

On the frozen benchmark, the correct sentence appeared among the 16 for
5,708 of 8,011 unique inputs (71.25%). The original five included 4,796
(59.87%). This recovers 912 possible answers. The ranker still has to
place them in the first five. Even perfect ranking would fall short of
the 98% target. See [candidate coverage](evaluation/onnx-v2/coverage.json).

### Validation results

The [validation scores](evaluation/onnx-v2/validation.json) cover 229
sentences. The table reports percentages for 2,114 characters, 1,138
ambiguous positions, and 185 unique reverse inputs. The file reports
the other 44 reverse inputs separately. All neural models use the same
16 candidates. The original model row uses the first experiment's
separate FP32 Chinese BERT weights. The dictionary row uses the frozen
baseline.

| Configuration                 | Tones | Ambiguous | Rank one | Within five |
| ----------------------------- | ----: | --------: | -------: | ----------: |
| `dictionary`                  | 96.26 |     93.06 |    40.54 |       59.46 |
| `original-bert-separate-fp32` | 73.27 |     50.35 |     7.03 |       32.97 |
| `bert-shared-fp32`            | 80.37 |     63.53 |     7.03 |       34.59 |
| `bert-shared-int8`            | 82.17 |     66.87 |     8.11 |       35.14 |
| `bert-separate-fp32`          | 79.56 |     62.04 |     8.65 |       43.24 |
| `bert-separate-int8`          | 82.12 |     66.78 |     7.03 |       37.30 |
| `macbert-shared-fp32`         | 78.29 |     59.67 |     7.03 |       32.43 |
| `macbert-shared-int8`         | 80.79 |     64.32 |     5.41 |       32.97 |
| `macbert-separate-fp32`       | 79.52 |     61.95 |     3.78 |       32.43 |
| `macbert-separate-int8`       | 82.17 |     66.87 |     4.32 |       26.49 |

Separate FP32 Chinese BERT led the retrained models on unique reverse
inputs. With the same 16 candidates, retraining raised correct first
choices from 13 to 16 and matches within five from 61 to 80. The dictionary
returned 75 correct first choices and 110 matches within five. These
results guided model selection, so use the frozen set to assess the
selected configuration.

### Frozen results for separate FP32 Chinese BERT

The [retrained configuration](evaluation/onnx-v2/bert-separate-fp32.json)
missed all six accuracy targets on the 10,000 frozen sentences. Keep the
production server unchanged. Only the leading reverse configuration from
validation ran on this set in the second experiment.

| Configuration                     |  Tones | Ambiguous | Rank one | Within five |
| --------------------------------- | -----: | --------: | -------: | ----------: |
| Frozen dictionary                 | 96.31% |    93.23% |   39.95% |      59.87% |
| Original weights, five candidates | 72.66% |    49.78% |   13.42% |      59.87% |
| Retrained weights, 16 candidates  | 78.64% |    60.77% |   10.27% |      41.36% |

The retrained model pronounced 5,499 more characters correctly. It ranked
823 unique inputs correctly at rank one and 3,313 within five. Of the
5,708 unique inputs with an accepted candidate, 2,395 lost that answer
during ranking. In the first experiment, every candidate reached the
first five by construction. The frozen comparison changes both the
weights and the candidate count. The validation comparison keeps the
candidate count fixed.

## First experiment

The following tables describe the original 16 training sentences, five
reverse candidates, and 24 full-batch updates. To reproduce that experiment,
use commit `af4e7cb5` and the [original checksums](models/SHA256SUMS).

**No configuration qualifies for production.** All eight missed every
accuracy target on the 10,000 frozen sentences. All eight fell short of the deployment requirements.
The [detailed scores](evaluation/onnx-v1/) include category breakdowns,
contrast pairs, hidden characters, and the five mandatory examples.

Every variant returned a correct answer within five for 4,796 of the
8,011 unique pinyin inputs (59.87%). The target is 98%. Reranking cannot
recover the other 3,215 answers. Expand the candidate set before training
another ranker. The 16 training sentences also cover only a small fraction
of the reading inventory.

The table gives percentages except for the last column, which shows the
change in percentage points from the dictionary at rank one. Negative
error reduction means the model made more errors than the dictionary.

| Encoder      | Layout   | Precision | Tones | Ambiguous | Error reduction | Rank one |   Gain |
| ------------ | -------- | --------- | ----: | --------: | --------------: | -------: | -----: |
| Chinese BERT | Shared   | FP32      | 72.63 |     49.72 |         -642.64 |    14.22 | -25.73 |
| Chinese BERT | Shared   | INT8      | 72.35 |     49.20 |         -650.28 |    10.46 | -29.48 |
| Chinese BERT | Separate | FP32      | 72.66 |     49.78 |         -641.66 |    13.42 | -26.53 |
| Chinese BERT | Separate | INT8      | 72.37 |     49.23 |         -649.75 |    10.20 | -29.75 |
| MacBERT      | Shared   | FP32      | 71.55 |     47.74 |         -671.82 |     8.28 | -31.67 |
| MacBERT      | Shared   | INT8      | 71.92 |     48.42 |         -661.79 |     9.21 | -30.73 |
| MacBERT      | Separate | FP32      | 71.46 |     47.58 |         -674.21 |     8.38 | -31.57 |
| MacBERT      | Separate | INT8      | 71.95 |     48.46 |         -661.14 |     7.39 | -32.56 |

### Local CPU results

The [432 measurements](evaluation/onnx-v1/local.csv) cover both directions
on an `AMD Ryzen 7 7840U`. The median, p90, and p99 lengths were 9, 13, and
23 in both directions. Each latency column gives the worst p95 in
milliseconds across directions, lengths, and repetitions at that
concurrency. The last column gives the lowest throughput in requests per
second at concurrency 8.

| Encoder      | Layout   | Precision |     1 |      4 |      8 | Throughput |
| ------------ | -------- | --------- | ----: | -----: | -----: | ---------: |
| Chinese BERT | Shared   | FP32      | 722.2 | 1350.1 | 3152.7 |        3.2 |
| Chinese BERT | Shared   | INT8      | 158.9 |  541.7 | 1221.2 |        9.5 |
| Chinese BERT | Separate | FP32      | 254.7 |  952.3 | 1820.1 |        4.5 |
| Chinese BERT | Separate | INT8      | 142.2 |  415.8 |  830.1 |       11.7 |
| MacBERT      | Shared   | FP32      | 276.2 |  704.3 | 2345.9 |        4.3 |
| MacBERT      | Shared   | INT8      | 134.6 |  714.9 |  767.0 |       14.3 |
| MacBERT      | Separate | FP32      | 246.6 |  968.5 | 2026.2 |        4.0 |
| MacBERT      | Separate | INT8      | 227.0 |  500.8 |  803.9 |       10.2 |

### Hosting decision

No candidate passed accuracy, so none qualified for a larger replica or a
cost comparison. There is no break-even volume between eligible models.
The experiment used no Railway resources. The local measurements cannot
establish Railway latency, idle memory cost, or cost per 1,000 requests.
Revisit CPU and GPU hosting after a model qualifies on accuracy.
