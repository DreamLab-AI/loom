# REVIEW — external review of 28 December 2026, read against the code

- **Date:** 2026-12-28
- **Base git SHA (read):** `c9613c1ecd5569b931bf9eb5dda2eea710786e27` (`main`)
- **Conduct:** read-only. Every verdict below comes from reading the tree at that
  commit. Nothing was built, run or measured for this record; the memory figures
  are the repository's own, from `docs/design/RUST-ARCHITECTURE.md` §8.1.
- **Remediation:** none in this change. It is documentation only. Fixes named
  below are suggestions with a judgement of their size, not decisions.

## What was reviewed

An external review of the estate, passed on by the owner, made three claims about
this repository. It cites them under identifiers of the form `LM-nn.n`; no
document or source file here carries those identifiers, so they are the review's
own and nothing in this repository can be looked up by them. Each claim was split
into the statements it makes and each statement was checked.

Verdicts: **confirmed**, **partly** (which part is said), **stale**, **wrong**.

## Findings

### 1. The typed-decision endpoint and `LOOM_JEV_LOCAL`

| Statement | Verdict | Evidence at the commit read |
|---|---|---|
| `LOOM_JEV_LOCAL=1` skips the check of the endpoint's address | confirmed, for an explicit `LOOM_JEV_ENDPOINT` only | `crates/loom-facade/src/jev.rs:220-224`; asserted as intended by the test at `:991-995` |
| Both compose profiles set it to 1 | confirmed; it is a literal, not a default an operator's environment overrides | `deploy/compose.profile-a.yml:69-70`, `deploy/compose.profile-b.yml:35-36` |

The flag does what `docs/jev-option.md` says it does. The weakness is in the
profiles, which declare every explicit endpoint local while taking the endpoint
from the operator's environment. The shipped values stay local. Severity: medium
to low, since it takes an operator placing a non-local URL in `LOOM_JEV_ENDPOINT`.

Suggested: remove the two `LOOM_JEV_LOCAL` lines from the profiles (Profile B's
endpoint passes the address test without it). Whether the flag should exist at
all is a design question for the owner.

Now recorded in: `docs/jev-option.md` (the paragraph after endpoint resolution),
`docs/README.md` (typed-decision deployment).

### 2. Memory and the SPARQL evaluator

| Statement | Verdict | Evidence at the commit read |
|---|---|---|
| The shape guard has been broken three times in review | confirmed, as this repository's own statement | `crates/loom-graph-oxigraph/src/lib.rs:59-63`; `RUST-ARCHITECTURE.md` §8.1 |
| A valid query can allocate about 10 GB before the 5 s deadline | partly: the figure is this repository's, and the review misquotes it | `lib.rs:47-57`; §8.1 table |
| A sort under way cannot be cancelled | confirmed | `lib.rs:36-38`, `:48-49`, `:1203-1208`, `:1250-1251` |
| The memory-capped child process is not built | confirmed, and nothing else caps memory | `lib.rs:61-63`; no memory or process limit under `deploy/` |

What the repository says is that one such query was measured at 10 GB with a
10 s deadline, and that at the defaults (5 s, two slots) the worst case is near
10 GB as an estimate: two queries at once, about 5 GB each. It is not one query
inside one deadline.

The guard refuses `SERVICE`, a cross product of three or more unrelated groups,
more than 1,000 rows made without the store, large computed values, more than 64
patterns, a sequence inside a path closure and heavy work per row
(`shape.rs:10-74`). It serves a two-way product and a sort that buffers its
input (`MAX_CROSS_WIDTH`, `shape.rs:102`; "not a cost model and not a memory
bound", `:76-79`). The deadline answers the caller on time, but the evaluator
looks at its cancellation token only when it reads from the store, and the slot
is given back by the query thread, not by the timeout.

Reach: the two HTTP routes (`loom-facade/src/routes/mod.rs:69-70`) and the
`loom.sparql` tool. Neither profile sets `LOOM_AUTH_TOKENS_FILE`, and
`docs/auth-and-signed-attest.md` says the routes are open without it. The token
middleware was not traced. Severity: high on a node that other machines can reach
without caller tokens; lower where tokens are on, since a caller is then named.

Suggested: the child process with a memory limit, killed at the deadline, which
is the repository's own stated fix and the only bound that does not depend on
naming shapes. It is a sizeable piece of work and needs a decision, because the
store is in memory and a child needs its own copy or a long-lived worker. A
container memory limit in the profiles is two lines and changes the failure from
the host to the façade; it does nothing for a held slot.

Now recorded in: `docs/design/RUST-ARCHITECTURE.md` §8.1, the erratum of
2026-12-28 under "Known gap". The lack of fairness between callers was already
stated there and is unchanged.

### 3. CI and the image

| Statement | Verdict | Evidence at the commit read |
|---|---|---|
| CI does not run `cargo deny` | confirmed | `.github/workflows/rust-contracts.yml:39-63` against `justfile:48-56` |
| CI does not build with `--no-default-features` | confirmed | the same workflow `:53`, `:57`; `justfile:35-37` |
| The image is built without `.git`, so `--build-info` fails | confirmed | `deploy/Dockerfile.dockerignore:18`, `:28`; `crates/loom-facade/build.rs:79-91`; `src/main.rs:26-34` |
| The image build does not run `check-ruvector-source.sh` | confirmed; CI does run it, on its own checkout | `deploy/Dockerfile`; `justfile:62-63`; workflow `:39-41` |

Found beside these, not in the review: the image is compiled with Rust 1.97
while `rust-toolchain.toml` pins 1.98.0 and is deleted before the build
(`deploy/Dockerfile:39`, `:106`); the dependency layer ends in `|| true`
(`:96`), which hides only a broken cache layer because the build at `:113`
still fails on a real error; and CI runs the tests on default features only,
where `just test` uses `--all-features`.

Severity: medium. Nothing here is reachable by a caller. The cost is that a
change `just ci` would refuse can merge, and that a served image cannot say what
it was built from.

Suggested: add the two builds, `--all-features` tests and `cargo deny check` to
the workflow (a few lines; `cargo-deny` has to be installed on the runner); pass
both revisions into the image build as arguments `build.rs` prefers, make
`docker-build` depend on the source check, and assert `--build-info` in the
smoke stage. No design decision in either; the toolchain of the image is one
(match the pin, or state that the image leads it).

Now recorded in: `docs/design/RUST-ARCHITECTURE.md` §13 and §14, the errata of
2026-12-28.

## Counts

Ten statements: nine confirmed, one partly, none stale or wrong.
