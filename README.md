# Rusera

**Rusera** is a reusable, Rust-native engine workspace for EraBasic-style text games. It owns compilation, deterministic execution, state and save semantics, native presentation, and the official desktop reference host. Game content and product UI stay outside this repository.

## Repository boundary

- **Compiler** — `tools/erbcc-rs`: strict/compat compilation of ERB/ERH sources into the versioned `erbc.v1` artifact (`program.erbc`, `program.meta`, `program.stmt.idx`, `manifest.txt`).
- **Engine** — `crates/rusera-vm-*`: value and IR definitions, lowering, interpreter/executor, built-ins, configuration, RNG, saves, SQL/store adapters, Mod/WASM support, diagnostics, and host ports.
- **Session and bindings** — `crates/rusera-vm-session`, `rusera-kernel-wire`, `rusera-kernel-ffi`, `rusera-kernel-jni`, `android-jni`, `host-ffi`: embeddable lifecycle APIs and stable cross-language boundaries.
- **Presentation stays here** — `crates/frame-ir`, `canvas`, and `rusera-present`: the flat frame contract, glyph/raster/image primitives, and wgpu renderer used by native hosts. This is the single source of truth for native presentation.
- **Official desktop host** — `crates/rusera-desktop`: direct Rust host (`rusera-desktop-native`) with winit/wgpu, real default-device audio through rodio/cpal/Symphonia, and TTC-aware font loading with system fallback.

The Android product application, store metadata, release credentials, and game assets belong to their host repositories. Engine crates do not include a platform UI or application shell.

## Dependency direction

```text
foundation / engine crates
        ▲                 ▲
        │                 │
presentation       cross-language bindings
        ▲                 ▲
        └──── rusera-desktop / external hosts
```

`frame-ir` is the presentation byte contract. `canvas` and `rusera-present` own the native wgpu path; the official desktop host is a consumer, never a dependency of the engine. Host-specific services are injected through `rusera-vm-ports`.

## Quick start

Requires a current stable Rust toolchain (the compiler subproject pins its own reproducible toolchain).

```bash
# Core workspace checks
cargo check --workspace --offline
cargo test --release -p rusera-vm-exec --lib --offline
cargo test --release -p rusera-desktop --lib --offline

# Official native desktop host
cargo build --release -p rusera-desktop --bin rusera-desktop-native --offline

# Compiler CLI (independent reproducible manifest)
cargo build --release --manifest-path tools/erbcc-rs/Cargo.toml --bin erbcc --offline
```

Compile a corpus with `erbcc compile --corpus <ERB directory> --out <artifact directory> --mode strict`. Runtime data, images, fonts, and audio are supplied by the user's host; no proprietary game resource is distributed here.

## Platform status

| Host | Integration |
|---|---|
| Windows desktop | In-tree reference host: direct Rust `NativeSession`, winit/wgpu presentation, rodio/cpal audio, TTC font faces and Chinese system fallback. |
| Android | Native libraries come from the binding crates (`rusera-kernel-jni` / `android-jni`); the Compose UI and platform services stay in the Android host repository. |

The renderer is intentionally not a separate repository: kernel, frame contract, canvas, wgpu, and native bindings evolve and release together.

## Specifications and conformance

`specs/` contains machine-readable contracts for bytecode, ISA, built-ins, variables, RNG, save/patch formats, and engine profiles. Behavioral claims are anchored against the reference Emuera implementation and verified by focused unit, golden, and differential tests. Compatibility notes name games only as test profiles; they are not engine API namespaces.

## Contributing

Issues and pull requests are reviewed manually by maintainers — there is no automated triage or merge bot. See [CONTRIBUTING.md](CONTRIBUTING.md) for where changes belong, build and targeted-test commands, and the help guidelines; report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

MIT. See [LICENSE](LICENSE). Third-party dependencies retain their own licenses.
