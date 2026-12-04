# Markdown checks

Before you complete prose changes, run this command from the repository root:

```bash
nix develop --command aspect test //tools/lint:vale_test
```

This command checks contributor-maintained English Markdown across the repository,
including READMEs, agent instructions, and design documents. It checks all lines, including lines outside the current diff.

When you add a
Bazel package with Markdown, include its Markdown filegroup in
`//tools/lint:vale_test`. Exclude generated files and vendored upstream documents.

A clean baseline returns exit code zero. A blocking Vale diagnostic returns a
nonzero exit code. Advisory suggestions do not cause failure.
Vale uses the Google style rules. For example, it suggests common contractions.

The required CI test job runs `aspect test //...`. This selection includes
`//tools/lint:vale_test` and the tests for the diagnostic policy.
The normal Aspect lint command uses a changed-line strategy by default.
Run the command in this document for complete prose validation.
