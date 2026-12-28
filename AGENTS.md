# AGENTS.md — notes for AI coding assistants

Read [README.md](README.md) and [CONTRIBUTING.md](CONTRIBUTING.md) first; this file
only adds invariants that automated helpers must not break.

- **Scope check before editing.** Rust engine / compiler / presentation / bindings /
  desktop work belongs here; Kotlin engine work belongs to `Poboking/Kotera`,
  Android app work to `Poboking/eratw-pocket`, batch packaging to
  `Poboking/EraPorter`.
- **Specs are the source of truth.** `specs/` defines bytecode, ISA, built-ins,
  variables, RNG, save/patch formats, and engine profiles. Do not introduce
  behavior that contradicts them; when they change, record the Emuera anchor
  (`file:line`) the claim is based on.
- **Boundaries.** Kernel crates stay host-agnostic (host services through
  `rusera-vm-ports`); presentation owns `frame-ir`; `rusera-desktop` is a consumer,
  never an engine dependency.
- **Tests.** Run the targeted `cargo test --release -p <crate> --lib` for touched
  crates (plus `cargo check --workspace`), and report the exact commands and
  pass/fail counts. Do not touch unrelated crates or fixtures.
- **Never commit** game content (ERB/images/fonts/audio/saves), personal file
  paths, tokens, or signing keys. `Cargo.lock` changes only from your own
  dependency changes.
- **Manual review.** There is no triage/review bot on this repository; keep issues
  and PRs self-contained and note the scope of AI assistance in the PR.