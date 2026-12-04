# P0.5 exact-revision Linux qualification

| Revision | Commit |
|---|---|
| Feature baseline | `dfe9ee58eab36fe0195e08649601dde3c21164e3` |
| Reviewed candidate | `4cb6287a607180c48d2330ca6a5f4eee92e22758` |

The [qualification workflow](../.github/workflows/p05-linux-qualification.yml)
runs on GitHub-hosted Ubuntu 24.04 with Rust 1.100.1. It starts on pull requests
targeting `feature/p04-index-and-data-safety` that change the workflow file.
Each matrix job checks out and verifies one pinned commit. The tests use
generated fixtures on the runner's local temporary filesystem.

## Run after integration approval

1. Create a temporary integration branch at the exact reviewed candidate and
   cherry-pick the CI and documentation commit from this task onto it. Keep the
   candidate commit in the branch's history so GitHub can fetch it by SHA.
2. With separate approval to publish and run CI, publish the temporary branch
   to the origin repository and open a PR against
   `feature/p04-index-and-data-safety`. The PR introduces the workflow and makes
   both pinned commits reachable. GitHub Actions and the pinned checkout action
   must be allowed by the repository's settings.
3. Record the Actions run link and both matrix job summaries. Verify the SHA in
   each revision verification log and require success for the `openat2` probe,
   locked tests and strict locked Clippy on each revision. The job summary
   lists each check separately, and the step logs include the kernel, fixture
   filesystem, Rust version and individual test counts.

The test and Clippy steps use these commands with Rust 1.100.1:

```sh
cargo test --locked --manifest-path crates/vault-core/Cargo.toml --no-fail-fast
cargo clippy --locked --manifest-path crates/vault-core/Cargo.toml --all-targets -- -D warnings
```

`--no-fail-fast` lets Cargo continue across test targets after a failure.
The suite uses Cargo's standard handling of ignored tests. The opt-in
benchmark and external Windows/SMB fixtures remain separate qualification.

## Local verification

Actionlint 1.7.7 and Bash syntax checks passed. The workflow probe compiled and
returned `ENOSYS` (`Function not implemented`) on the Cezar Linux host. The
repository has no configured alternate runner, and the documented CIFS guest
requires Docker, which is unavailable here.

The locked test command ran on both exact source trees with separate build
directories and Rust 1.100.1. It exited 101 on both revisions. The same 14
working-copy tests failed on each revision, and all 13 integration tests
passed on each. Strict locked Clippy exited 0 on both revisions.

| Revision | Unit tests passed | Unit tests failed | Unit tests ignored | Integration tests passed |
|---|---:|---:|---:|---:|
| Baseline | 11 | 14 | 2 | 13 |
| Candidate | 13 | 14 | 2 | 13 |

GitHub-hosted runner access, `openat2` support there and the hosted test and
Clippy results require the approved integration run.
