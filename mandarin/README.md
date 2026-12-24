# Mandarin dictionary

Run `bazel run //mandarin:server` and open <http://localhost:3000>.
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
