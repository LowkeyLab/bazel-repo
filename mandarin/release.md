# Mandarin release review

[Issue #3864](https://github.com/LowkeyLab/bazel-repo/issues/3864)
tracks the standalone website. Keep the release on hold.
The [selected configuration](benchmark.md#selected-server-configuration)
misses the overall tone and ambiguous reading targets in
[the specification](https://github.com/LowkeyLab/bazel-repo/issues/3711).
Only Hanzi-to-pinyin conversion affects release. The website accepts
Hanzi from the keyboard and lets readers correct individual readings.
The local latency measurements don't establish Railway performance or cost.

## Sources and notices

- Keep the [CC-CEDICT header](data/cedict.txt) and the
  [`Jieba` MIT notice](data/LICENSE). The website credits MDBG, CC-CEDICT
  contributors, and `Paul Andrew Denisowski`. Serve the simplified entries
  and adapted readings under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).
  The [dictionary notes](README.md#frozen-baseline) describe the changes.
- The [Chinese BERT checkpoint and vocabulary](benchmark.md#production-accuracy-checks)
  use [Apache 2.0](https://www.apache.org/licenses/LICENSE-2.0).
  The project trained a reading classifier and exported the model to ONNX.
  Keep the license, applicable upstream notices, and change history with
  any redistributed model. The server doesn't ship weights to the browser.
- Keep the [ONNX Runtime license](https://github.com/microsoft/onnxruntime/blob/v1.22.1/LICENSE)
  and the bundled `ThirdPartyNotices.txt` with the runtime.
- The [expanded training records](README.md#expanded-training-data-for-the-onnx-models)
  retain the sentence IDs and credits for `Tatoeba` text and transcriptions.
  Keep the [source links and adaptation notes](benchmark.md#candidate-sources)
  under [CC BY 2.0 France](https://creativecommons.org/licenses/by/2.0/fr/).

These licenses allow commercial use and server inference subject to their
terms. Before release, confirm which agreement covered the Codex sessions
that generated examples and verified labels. Check the restrictions on
training other models in the applicable [terms of use](https://openai.com/policies/terms-of-use/)
or [services agreement](https://openai.com/policies/services-agreement/).
The saved transcripts alone don't establish commercial clearance.

## Earlier local acceptance evidence

The December 29 check used the version 3 launcher and the selected model
from commit `c06f0534` with the privacy changes for #3864. All 10 Mandarin
test targets passed, including the browser correction and retry tests.
The browser retry test supplies a prepared fallback response.

The trained server returned the expected results for all five examples in
both directions. It preserved uppercase text, digits, punctuation, and a
line break. Unlocking restored the automatic reading. A 512-character
request triggered dictionary fallback and preserved the lock. A shorter
request with the same lock restored contextual conversion.

All 17 HTTP responses included `Cache-Control: no-store`. Invalid JSON field
types produced an empty HTTP 422 response. The server wrote only its local
address to standard output and nothing to standard error. The launcher
checks model hashes, and the server disables ONNX Runtime telemetry before
loading the model. These checks cover the local process only.

## Deployment checks

On December 29, 2026, neither Railway project for the earlier benchmark
had a service. No deployed retention settings were available to inspect.
Before opening the site to users, verify the following on the release replica.

1. Check the model hashes with the [trained launcher](models/serve.sh).
   Keep the model and runtime files read-only.
2. Enter the five Hanzi examples from the specification. Check the pinyin.
   Check mixed text, lock a correction, unlock it, and repeat after a
   dictionary fallback. Verify that retry preserves the input and lock.
3. Send unique synthetic phrases through normal, fallback, and invalid
   requests. Inspect app and proxy logs, traces, and error reports
   for both the input and the result. Check that no service stores bodies,
   query strings, or results. Record the retention periods and keep only
   metrics such as status counts and latency.
4. Record the revision, replica limits, results, and remaining gaps in
   the acceptance record. Exclude request content.
