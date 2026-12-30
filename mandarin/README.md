# Hanzi to pinyin

Run `nix develop --command bazel run //mandarin:trained_server` and open
<http://localhost:3000>. This server uses Chinese BERT for Hanzi readings.
Enter simplified Hanzi and select **Show readings**. Select a character
to choose another reading. Select it again and choose **Unlock** to restore
automatic ranking. Corrections change only the pinyin. The reader preserves
the original Hanzi, Latin text, punctuation, and line breaks.

Use the [version 3 exports](benchmark.md#train-and-export-the-models) in
`$HOME/.cache/mandarin-v3` or set `MANDARIN_MODEL_DIR` to an absolute path.
The launcher checks the hashes of `inventory.json`, `bert/vocab.txt`, and
`bert/reading-fp32.onnx` before startup. It looks for ONNX Runtime 1.22.1
in the Python 3.12 training environment under `env`. To use another installation,
set `ORT_DYLIB_PATH` to the absolute path of the shared library.

The reader reserves two tokens for sentence boundaries. If inference fails
or the input exceeds 510 Unicode scalar values, the server falls back to
the dictionary. Explicit corrections take priority over predictions.
To run without BERT, unset `MANDARIN_MODEL_DIR` and run
`bazel run //mandarin:server`.

The server loads the dictionary at startup. It keeps text and readings only
for the request and sends responses with `Cache-Control: no-store`.

## Frozen baseline

Run `(cd mandarin/data && sha256sum -c SHA256SUMS)` to verify the archived files.

- [CC-CEDICT v1](https://www.mdbg.net/chinese/dictionary?page=cc-cedict)
  from MDBG and the CC-CEDICT contributors, December 12, 2026 at 23:31:50 UTC.
  The [mirror](https://github.com/rhcarvalho/cedict/tree/7ac09d635e9ddd1de6cb7ad6c38ff6fbd7b80df3)
  supplies the original file. The header preserves the CEDICT credit.
  The service selects simplified Hanzi entries with one syllable per character,
  uses lowercase readings, and replaces tone numbers with citation tone marks.
  Neutral tones have no mark. The dictionary and these adaptations use
  [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
- [`Jieba v0.42.1`](https://github.com/fxsjy/jieba/tree/v0.42.1)
  supplies the original word counts in `jieba/dict.txt`.
  See the [MIT license](data/LICENSE). Both licenses permit commercial
  use on a server.

The converter maximizes the sum of natural logarithms of word probabilities.
It divides each count by the sum of all word counts. Missing words have a count of 1.
Ties favor fewer segments, then the first reading in Unicode code point order.
The converter copies unmatched characters unchanged.

## Contextual training data

Replay the saved Codex responses offline from the repository root.

```sh
nix develop --command bazel run //mandarin/verification:generate -- \
  "$PWD/mandarin" "$PWD/mandarin/training"
nix develop --command aspect test //mandarin/verification:training_test
```

For a new sample, replace the second path with a new directory and append
`--generate`. This option requires an authenticated Codex command-line tool. Generation
varies across runs. Keep the transcripts to reproduce the split.

The December 24, 2026 sample uses original Codex output. The generator
proposed 12 pairs after the team froze the evaluation set. Each line of
`training/source.txt` contains Hanzi, numbered citation readings, and a
candidate with one homophone substitution. Two independent Codex agents
read only the Hanzi. Two others reconstructed sentences from unmarked
pinyin alone. The files `f1.txt`, `f2.txt`, `r1.txt`, and `r2.txt` preserve
their responses in source order. The file `sessions.txt` lists the generator
and those four agents in that order. The first batch uses agent paths
within the generating conversation. The command-line tool records thread identifiers.

The builder checks readings against CC-CEDICT and screens examples against
the frozen references, including alternative answers. It compares Hanzi
characters and pinyin syllables separately, ignoring punctuation. It rejects
matches that become identical after deleting at most one unit from each
sequence. The first accepted pair wins ties. If either example fails,
the builder discards both. Every fifth accepted pair goes to validation.

Use `hanzi` and `readings` for forward prediction. For each `pinyin` input,
prefer each sentence in `answers` to `negative`. Both reverse agents must
agree on the complete answer set. They can share biases or miss a valid
alternative. The labels are AI-verified. The 16 training examples and
4 validation examples provide a small sample for testing the pipeline.
See [rejection counts](training/report.json).

The sample contains no copied benchmark sentences. CC-CEDICT supplies
reading checks under the [CC-CEDICT license](#frozen-baseline).
The [repository license](../LICENSE) covers the original project files.

## Expanded training data for the ONNX models

Run the following commands from the repository root to rebuild the
[training split](training/train-v2.jsonl) and
[validation split](training/validation-v2.jsonl).

```sh
nix develop --command bazel run //mandarin/verification:generate -- \
  "$PWD/mandarin" "$PWD/mandarin/training" --expand
nix develop --command aspect test //mandarin/verification:training_test
```

The second experiment retains the original 16 training and four validation
examples. It adds 902 training and 225 validation pairs from the archived
[blind reviews](evaluation/inputs/) that the frozen benchmark didn't use.
Each accepted sentence has four distinct verification sessions and one
agreed reading. These reviews can share model biases.

The generator checks the source ID and screens the Hanzi, pinyin,
alternative answers, and proposed negatives against the frozen references
and both existing splits. It skips near matches after deleting at most one
unit from each input. For each new sentence, it rotates the substitution position and
uses a frequent character with the same unmarked syllable. It excludes
all verified alternatives. The negative is synthetic and could still be
plausible. Every fifth accepted example goes to validation.

The new records retain the sentence ID, owner, and transcription credit.
Use the numeric part of `source` in `https://tatoeba.org/en/sentences/show/ID`.
The [source license and attribution](benchmark.md#candidate-sources)
apply to the original sentences. Adaptations include aligning tone marks,
selecting verified alternatives, and generating homophone substitutions.

## Contextual readings

At startup, the server trains a count model from the frozen dictionary
and the 16 verified training sentences. The model scores each reading
using its immediate neighbors and characters elsewhere in the sentence.
Each verified example counts as eight dictionary observations for adjacent
characters. The converter adds these scores to the phrase log probabilities
before it selects a path. The benchmark still uses the frozen dictionary alone.

For an unknown Hanzi character, the model considers the full reading inventory.
It uses verified readings for that character, neighboring characters, and
overall reading frequencies. It preserves other text.

Run `nix develop --command bazel run //mandarin:validate` to measure accuracy.
The command removes all dictionary entries that contain any character from
the four validation sentences before it trains the model. It retains the
verified training split. The model predicted 4 of 31 hidden readings correctly
(12.90%). This small sample provides little evidence about accuracy on new text.

## Offline reverse experiments

The offline benchmark counts character choices for adjacent syllables in
dictionary phrases. For each verified answer and its negative example, the
benchmark learns which characters to favor or penalize where the answers differ.
It uses each surrounding syllable and its position to the left or right.

The benchmark adds these scores to the dictionary log probabilities before
selecting up to five distinct sentences. Only dictionary entries that match
the input syllables can contribute characters. The model can change the
order of unfamiliar names, but the spelling alone might be ambiguous.
