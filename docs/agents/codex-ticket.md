# codex-ticket profile

Project rules for the `codex-ticket` skill. The orchestrator reads this file at the start of every invocation; Codex never reads it directly, the orchestrator copies the parts it needs into the prompt.

## Defaults

- Base branch: `main` (remote `git@github.com:niklasonfire/oca_rust_opus.git`)
- Worktree root: `.claude/worktrees` (worktree `codex-<N>`; git-ignored via `.gitignore`)
- Model / effort: `gpt-6.2-sol` / `high`
- Sandbox: `workspace-write` (probe `codex sandbox -c sandbox_mode='"workspace-write"' -- touch .probe` passed on this host). Add `WRITABLE="<repo>/.git $HOME/.cargo $HOME/.local"` so Codex can commit from the worktree and use the cargo cache.
- Report language: English (code, comments and commit messages English)
- Commit style: imperative English title ending in `(#N)`; no attribution lines, no model names

## Tracker

GitHub issues on `niklasonfire/oca_rust_opus` (conventions: `docs/agents/issue-tracker.md`). On this host only `gh api` (REST) works; `gh issue`/`gh pr` porcelain and GraphQL fail:

- Read: `gh api repos/niklasonfire/oca_rust_opus/issues/<n>` and `.../issues/<n>/comments`
- Comment: `gh api repos/niklasonfire/oca_rust_opus/issues/<n>/comments -F body=@<file>`
- Close: `gh api -X PATCH repos/niklasonfire/oca_rust_opus/issues/<n> -f state=closed -f state_reason=completed`
- Blockers: native issue dependencies (see `docs/agents/issue-tracker.md`)

## Orchestrator reading

- `CONTEXT.md` (glossary, conformance floor, wire facts, constraints)
- `docs/adr/` index; the ADRs touching the ticket's area
- `docs/dev/conformance-status.md`, `docs/dev/golden-trace.md` for anything that changes wire behaviour

## Codex reading

- `CONTEXT.md` (use its terms)
- `docs/adr/*.md` touching the area (always 0001, 0004, 0006, 0007 for core/device changes)
- `docs/dev/golden-trace.md`, `docs/dev/conformance-status.md` when behaviour on the wire changes
- `.agents/skills/rust-best-practices/SKILL.md`
- `$HOME/.claude/skills/tdd/SKILL.md` (test-first)

## Invariants

- `oca-types`, `oca-codec`, `oca-core`, `oca-classes`, `oca-device` stay `#![no_std]`, `alloc` optional; `oca-ffi` builds `--no-default-features` with no allocator (`scripts/check-no-allocator.sh`, ADR-0006/0007).
- No `unsafe` outside `oca-ffi` (`#![forbid(unsafe_code)]`).
- Class/type definitions are generated (`tools/generate_classes.py` from `docs/spec/*.json`), never hand-transcribed; regenerate, do not hand-edit `src/generated/`.
- Golden trace `tests/golden/conformance-trace.txt` changes only when wire behaviour is meant to change; the diff is the behaviour diff (ADR-0008).
- Value+range getters report real bounds on every construction path (CONTEXT.md, conformance floor).
- Nothing vendor- or gateway-specific in the stack: seams stay generic.

## Checks

Output into `$R/verify/`:

- `cargo fmt --all --check`
- `cargo clippy --all-targets --locked -- -D warnings` (default members; never `--workspace`, which unifies `alloc` into `oca-ffi` and fails by design)
- `cargo clippy --locked -p oca-ffi --no-default-features -- -D warnings`
- `cargo build --locked -p oca-ffi --no-default-features && scripts/check-no-allocator.sh target/debug/liboca_ffi.a`
- `cargo build -p oca-device --no-default-features`
- Full test suite: `cargo test --locked` (default members; baseline after #20: 684 passed, 0 failed, 5 ignored)
- Known failures (not ours, acceptable): none. Ignored by design: 3 `oca-net` and 1 `oca-factory` (`runtime_mdns`) real-mDNS tests, 1 doctest; run the mDNS ones with `-- --ignored` when discovery code changes.
- AES70.js oracle and golden trace: `scripts/run-golden-trace.sh` needs `.reference/aes70js-testsuite` (not present on this host); CI (`.github/workflows/zephyr-conformance.yml`) runs the oracle and golden-trace diff on the Zephyr build of `crates/oca-factory/examples/realistic.yaml`, then `scripts/run-multi-runtime-conformance.sh` (oracle against two `DeviceRuntime`s of one host process) in the pinned image, for every push. CI runs no cargo test/clippy/fmt; those are the orchestrator's job.
- CI gate: push `codex/issue-<N>`, require a green run on its head SHA (`gh api "repos/niklasonfire/oca_rust_opus/actions/runs?head_sha=<sha>"`) before ff-merge; delete the remote branch after merge.

## Forbidden paths

- `.reference/`, `target/`, `.claude/worktrees/`
- Store source standards as local reference inputs. See [model regeneration](../spec/README.md).

## Lab

none (Zephyr runs only in the pinned container in CI; no boards).

## Close

Resolution comment in English: Resolution, Built, Checks (table), Acceptance, Not reached with evidence, Next. Parent map: teq-nn/oca_router#1 (do not edit from here). Keep no evidence beyond the comment.

## Lessons

- Run clippy on default members, not `--workspace`: `oca-ffi` fails to link without an allocator under feature unification (Cargo.toml comment).
- Codex cannot update a linked worktree's index; run `git reset -q` in the worktree before verifying.
- Pre-check busy runs by this project's run dirs (`events.jsonl` without `exit_code`), not `pgrep -f "codex exec"` (other projects' Codex runs give false positives).
- No AES70.js oracle on this host (the orchestrator's clone was refused by the permission system); never let Codex fetch it. Conformance evidence comes from CI. When wire behaviour changes on purpose (#21), push, let the Zephyr step fail with exit 3 while the oracle reports all OK, take `trace.txt` from the run's `zephyr-conformance-<run>` artifact, check the multiset diff by ONo/MethodID (only the intended objects may differ), commit it as `tests/golden/conformance-trace.txt` and re-pin `command_count` in `crates/oca-factory/tests/trace.rs`.
- The multi-runtime oracle step catches host-runtime bugs the Zephyr gate cannot see: it found the writer dropping sessions on PropertyChanged bursts (#22).
- Send core/concurrency diffs to an independent review before merge: the #20 review found a Major (published-value cache never evicting) that all tests passed.
