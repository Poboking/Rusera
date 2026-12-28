# Contributing to Rusera

Thanks for helping improve Rusera. This guide covers where changes belong, how to
build and test them, and how review works. Module descriptions and the full command
list live in [README.md](README.md).

## Where does a change belong?

| Repository | Owns |
| --- | --- |
| **Rusera** (this repo, MIT) | Rust engine crates (`crates/rusera-*`), the Rust compiler (`tools/erbcc-rs`), presentation (`frame-ir`, `canvas`, `rusera-present`), native bindings (`rusera-kernel-wire`, `rusera-kernel-ffi`, `rusera-kernel-jni`, `android-jni`, `host-ffi`), and the reference desktop host (`rusera-desktop`). |
| [Kotera](https://github.com/Poboking/Kotera) (MIT) | Kotlin/JVM compatibility engine, differential oracle, and transitional facade. |
| [EraTW Pocket](https://github.com/Poboking/eratw-pocket) (GPL-3.0) | The Android product app: Compose UI, asset unpacking, save import/export, app lifecycle. |
| [EraPorter](https://github.com/Poboking/EraPorter) (GPL-3.0) | Batch packaging of third-party ERA games into standalone APKs. |

Rusera contains no game content: do not commit ERB scripts, images, fonts, audio,
saves, or any other proprietary game asset.

## Ground rules

- **Specs first.** Bytecode, ISA, built-in functions, variables, RNG, save and patch
  formats, and engine profiles are specified in `specs/` and anchored to the
  reference Emuera implementation (see `specs/verify-notes.md`). When behavior is
  unclear, open an issue with a minimal reproduction instead of guessing.
- **Keep the layers separated.** Kernel crates stay host-agnostic: host-specific
  services are injected through `rusera-vm-ports`. Presentation owns the
  `frame-ir` byte contract (`canvas`, `rusera-present`), and `rusera-desktop` is a
  consumer, never a dependency of the engine.
- **No leaks.** Do not add machine-specific paths, tokens, signing keys, or user
  data to code, tests, fixtures, or commit messages.
- **One topic per PR.** Keep unrelated refactors out of a focused change.

## Build and targeted tests

The workspace uses the stable toolchain pinned by `rust-toolchain.toml`
(`rustfmt` and `clippy` included). The compiler subproject in `tools/erbcc-rs`
has its own manifest and toolchain pin.

```bash
cargo fmt --check
cargo clippy -p <touched-crate> --all-targets
cargo check --workspace --offline

# Targeted tests for the crates you touched (the release profile is what the project uses)
cargo test --release -p rusera-vm-exec --lib --offline
cargo test --release -p rusera-desktop --lib --offline

# Compiler (independent manifest)
cargo build --release --manifest-path tools/erbcc-rs/Cargo.toml --bin erbcc --offline
cargo test --manifest-path tools/erbcc-rs/Cargo.toml --offline
```

Drop `--offline` when dependencies need to be fetched. Run only the tests that
cover your change, and paste the real commands and result counts (for example
`test result: ok. 715 passed; ...`) in the PR. A bare "it compiles" is not enough.

## Review and help guidelines (manual review, no bot)

This repository is maintained by a small team and has **no automated triage,
review, or merge bot**: every issue and pull request is read manually on a
best-effort basis. There is no response-time guarantee, and nothing is merged
automatically.

- File bugs with the bug-report template: include the area, commit, minimal
  ERB/CLI reproduction, expected PC Emuera behavior, and observed Rusera behavior.
- Open an issue before a large refactor, a public API change, or a new crate.
- Pull requests should follow `.github/pull_request_template.md`: state the
  affected crates, the spec/evidence anchor, and the targeted test readings.
- AI-assisted contributions are welcome. You are responsible for the submitted
  content; briefly note the scope of AI assistance in the PR description.
- Do not bump versions, tags, or `Cargo.lock` entries unrelated to your change.

### How you can help without writing code

- Reproduce reported failures on your own corpus/toolchain and post the exact
  command output.
- Check docs and `specs/` against the current code.
- Test the desktop host or the bindings on a platform the maintainers do not have.
- Triage existing issues: confirm, deduplicate, or add a minimal reproduction.

## License

By submitting a contribution you agree that it is licensed under the MIT License
(see [LICENSE](LICENSE)).