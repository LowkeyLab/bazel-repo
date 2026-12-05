# Repository Nix tools in CI

`install-nix-tool` installs `aspect` or `lcov` from this checkout's locked
flake. It returns the exact store `path` and adds its `bin` directory to
`GITHUB_PATH`. It accepts public `cache-name` and `public-key` inputs only;
readers receive no Cachix upload credential. When both public values are
absent or empty, the helper uses the committed verified `lowkey-lab` cache
name and signing key. This makes signed public reads available to fork PRs,
where repository variables are unavailable. A complete explicit pair overrides
the default; a partial or malformed pair fails with a configuration error.
Nix signature verification remains enabled.

`prepare-nix-tools.yml` builds the selected package first, without the upload
token or unrelated CI credentials. Only its publication step receives
`CACHIX_AUTH_TOKEN`. Main pushes and PRs whose head and base both belong to
this repository may publish, including Renovate PRs. Forks only read.
Repository variables `CACHIX_CACHE_NAME` and `CACHIX_PUBLIC_KEY` may override
the default with a complete verified public pair. The scoped repository secret
`CACHIX_AUTH_TOKEN` is for uploads only; no token has a committed default.

When rotating the cache or signing key, independently verify and update both
`DEFAULT_CACHIX_CACHE_NAME` and `DEFAULT_CACHIX_PUBLIC_KEY` in
`.github/scripts/nix_tool.py`, and update both repository variables if they
are configured. Forks use the committed pair, so changing repository variables
alone does not rotate their trust configuration. Never place upload tokens or
private signing keys alongside these public defaults. Ordinary source fallback
and the existing main/same-repository publication guard remain unchanged.

After publication, the helper enumerates the local runtime closure and
checks each path's remote NAR hash and references against Cachix or
`cache.nixos.org`. Aspect's root must exist on Cachix itself. Cachix omits
paths already on the upstream cache, so checking only Cachix recursively
would incorrectly reject some complete closures. The helper writes the
chosen source, signatures, hash, and references into
`$RUNNER_TEMP/nix-TOOL-closure.json`. This metadata comparison is not the fresh
signed download acceptance test. Ordinary build success never asserts that
a tool was substituted.

An HTTP 404 is diagnosed as a cache miss. Connection errors, other HTTP
errors, failed downloads with present metadata and failed uploads are
reported separately. Ordinary cache/publication failure warns and permits
source fallback; an evaluation or tool-build failure exits unsuccessfully.
Preparation must finish before consumers fan out, including on a degraded
cache run. Degraded runs explicitly do not claim a verified warm cache.

Configured readers use a 5 second connection timeout, 30 second stalled
download timeout and two download attempts. Diagnostic HTTP probes use a
5 second connection timeout, 30 second maximum per attempt and one retry.
These settings limit individual transfers, not the whole closure or source
build. Preparation has a 90 minute Actions job limit; hitting that limit
cancels the job instead of guaranteeing fallback. Uploads use a 15 minute
process limit. Actual outage elapsed times and fresh Actions substitution
remain pilot acceptance evidence to collect after provisioning.

## Strict pilot acceptance (ticket #2244)

The **Nix cache acceptance** workflow has an optional run before merge. Apply the
`nix-cache-acceptance` label to a PR containing this workflow. A regular
`pull_request` event (`opened`, `labeled`, `synchronize` or `reopened`) runs
from the PR merge revision, so this route works on a draft PR before the file
exists on main. Both pilot jobs require the label; PRs without it skip all
pilot work. Later pushes to a labeled PR repeat the validation. No default-branch
registration, main merge, bootstrap PR or deployment is needed for this route.

For a labeled PR, an Aspect/`lcov` matrix calls the existing preparation
workflow. Only preparation receives the optional `CACHIX_AUTH_TOKEN`; its
existing guard permits publication from same-repository PRs, including
Renovate, and leaves forks read-only. Both preparation jobs must succeed
before the independent fresh-reader matrix starts. Preparation may build from
source, and optional publication failures may warn, as in ordinary CI. Only
successful strict download evidence establishes acceptance; successful
preparation alone does not establish a cache hit or remote availability.

Each strict reader uses a fresh hosted runner and the shared installer with
`install-only: 'true'`, which installs Nix without building the requested
package. Readers receive no upload, Aspect-service, BuildBuddy or Docker
secret, persist no checkout credentials, and restore no Nix store. The pilot
never invokes coverage or production deployment. Existing Bazel Tests and
Coverage triggers and ordinary source fallback remain unchanged. A strict
pilot failure is reported by this separate opt-in workflow.

After successful strict Aspect download, the Aspect reader also executes
the Deploy workflow’s exact `install -Dm755 "$ASPECT_PATH/bin/aspect" /usr/local/bin/aspect`
command using the output recorded by strict acceptance, then runs
`/usr/local/bin/aspect --version`. Installation stdout, stderr and combined
installation/smoke exit status are retained alongside strict evidence. This
checks binary installation only; it performs no delivery, registry login or
production deployment, and does not change the earlier evidence for downloads with compilation turned off.

The manual route skips preparation and reads the existing cache. Its
`always()` plus explicit event/result guard allows fresh readers to run after
intentionally skipped preparation, while blocking them after a failed or
cancelled PR preparation. [GitHub requires the manual workflow to exist on
the default branch](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)
before `workflow_dispatch` is available. Once the file exists on main,
`gh workflow run nix-cache-acceptance.yml --repo LowkeyLab/bazel-repo --ref REVISION`
selects the intended branch revision. This manual discovery requirement does
not prevent the labeled PR route described in this section.

The command `python3 .github/scripts/nix_tool.py strict aspect` (or `lcov`)
uses the verified committed public pair or a complete override, evaluates the
exact locked output and
rejects a preexisting output rather than deleting it. It realizes only that
raw non-derivation store path with local jobs and remote builders turned off,
source fallback turned off, and signature verification required. Nix's raw-path
realization contract fetches its runtime closure; it does not build the derivation that produced it. Ordinary consumers retain their existing source fallback behavior.

Artifacts retain Nix version, effective configuration, exact evaluation,
initial valid paths, full realization stdout/stderr, command statuses and
elapsed times, closure metadata, remote availability and executable smoke
checks. The provenance gate reads Nix internal JSON substitution activity
records (path and source fields for type 108), rejects build activities (105),
and fails on missing, malformed, or ambiguous source evidence. A substitution
start alone is an attempt: acceptance also requires command success, output
validity, an initially absent output and successful executable checks. All
attempts for a newly downloaded path must name the same source. Aspect's root
must name the intended Cachix URL; `lcov` and other closure paths may accurately
name `cache.nixos.org`. Dependencies already present with the installer are
recorded as preexisting, never claimed as downloaded. Remote metadata query
sources are stored separately and are not download provenance. A changed
Nix logging schema requires investigation; absent evidence does not pass.

Do not run the strict command in a credential-bearing environment. It rejects
Cachix credentials and clears Nix access-token, `netrc`, and signing-key providers
for read-only evidence collection. Reusing a developer store can intentionally
fail the absence gate; the hosted workflow is the acceptance seam.

### Provisioning and evidence still required

A maintainer must create a public cache under their own Cachix account using
the free allowance and managed signing, confirm the actual available name and
public key, and provide one write token restricted to that cache. Set Actions
variables `CACHIX_CACHE_NAME` and `CACHIX_PUBLIC_KEY` and Actions secret
`CACHIX_AUTH_TOKEN` in `LowkeyLab/bazel-repo`. Never put the token in chat,
tracker text, logs, or a public variable. Public metadata cannot prove ownership;
the maintainer must compare it against their account. No purchase, paid trial,
custom retention, private signing key or production deployment is required.
These steps are a setup handoff, not a claim that provisioning occurred.

After authorized provisioning, collect this matrix with revision, exact paths,
run URL, attempt, timestamps and result. Every row remains **pending live
execution** until linked evidence exists:

| Evidence                                    | Required observation                                                                                  |
| ------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Main preparation                            | Successful upload and recursive remote availability before consumers                                  |
| Fresh download                              | Both strict matrix jobs pass; Aspect root from intended Cachix; actual `lcov`/closure sources         |
| Warm fan-out, twice                         | Concurrent format/lint/test consumers, same warmed output, no Aspect compilation or ResourceExhausted |
| Changed-output same-repository PR           | Changed exact path published and remotely available before consumers                                  |
| Renovate same-repository PR                 | Same publication behavior observed for actual bot event                                               |
| Fork public reader                          | No upload token or upload attempt; signed public download succeeds                                    |
| Coverage installation                       | Exact repository `lcov`, `genhtml`, and `geninfo` run; separate workflow retained                     |
| Deployment installation                     | Exact repository Aspect runs through installer; no production deployment                              |
| Missing output and unavailable binary cache | Strict failure; ordinary fallback diagnostics and measured elapsed time                               |
| Failed publication/build                    | Upload failure reported distinctly; genuine build failure remains fatal                               |

The manual route supplies the fresh-download row only and does not warm a
cache. The labeled PR route additionally exercises preparation before fresh
readers for that PR revision. Neither route by itself proves main publication,
Renovate behavior, fork behavior, twice-concurrent format/lint/test fan-out, or the
broader live matrix. Keep their evidence separate and require actual logs;
structural workflow checks do not complete any live row.
The `lcov` strict reader runs all three coverage tools; the Aspect reader
additionally exercises the Deploy workflow’s exact binary-install command.
Require their hosted logs before recording installation evidence, and do not
dispatch a production deployment workflow merely to gather it. Keep #2244 open until the complete
live matrix is met. Record compressed occupancy and actual available download
and eviction observations separately under #2245; uncompressed closure sizes
and client transfers are not account-wide storage or traffic measurements.

### Outage and free-allowance measurements

Apply `nix-cache-failures` to a PR to run the opt-in `cache-failures` job.
It uses real Nix against isolated loopback binary-cache endpoints returning
404, 503, connection refusal and a stalled response. It records the production
HTTP diagnostic, each exact output path, effective Nix settings, raw native
activity logs, command exit status and elapsed seconds. Each output starts
absent: realization with compilation turned off must fail without a build activity,
then ordinary `--fallback` must build and execute the tiny fixture. This is
failure-path evidence, separate from signed public-tool download acceptance.
The input-free host-shell fixture alone uses `sandbox=false`; production
sandbox and trust settings remain unchanged.

The same job invokes the production publication script with the real pinned
Cachix command-line tool routed exclusively to an unavailable loopback API. Its synthetic
marker is public test data, carries no cache authority and is never routed to
Cachix. The isolated client has a separate 10-second TERM deadline and five-second
grace period before `SIGKILL`; its actual exit status is retained. The script must report publication
failure while permitting ordinary fallback. Separately, the production tool reader runs an intentionally failing
source derivation; builder exit 23 must remain fatal. No production cache is
corrupted or taken offline and no upload credential is supplied to this job.
Partial evidence is retained even if a later assertion fails.

The pilot configures a 5-second connection timeout, 30-second stalled-download
timeout and two download attempts. The diagnostic curl independently uses
5-second connection/30-second total request limits and one retry. These are
per-transfer settings, **not a total fallback deadline**. Repeated metadata or
closure requests, retry backoff, active slow transfers and source compilation
can exceed them. Publication sends TERM at 15 minutes and sends `SIGKILL` after another five seconds;
the opt-in fault job has a 20-minute overall limit. Refusal proves a connection
failure, not a measured five-second connection timeout. Hosted command timings
must be reported from the artifacts before calling the outage matrix complete.

The human setup baseline at `2026-10-15T22:23:07Z` recorded the following:

| Account measurement          | Recorded value |
| ---------------------------- | -------------- |
| Free allowance               | unavailable    |
| Compressed account occupancy | unavailable    |
| Observed account eviction    | unavailable    |
| Account download volume      | unavailable    |

These values were unavailable in the captured setup evidence; they do not
establish that the selected tier forbids those metrics. Public `.narinfo` NAR
sizes describe individual compressed objects and cannot establish account
occupancy, eviction, or download totals. No paid-plan recommendation or purchase
follows from these missing measurements. Preserve that limit unless actual
account measurements become available.
