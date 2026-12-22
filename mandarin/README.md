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
