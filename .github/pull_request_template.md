## Summary

<!-- What problem does this change solve, and why this way? Link the issue. -->

Closes #

## Affected areas

- [ ] Kernel / runtime (`rusera-vm-*`, `rusera-kernel-*`, `vm-native`)
- [ ] Compiler (`tools/erbcc-rs`) / `specs`
- [ ] Presentation (`frame-ir`, `canvas`, `rusera-present`)
- [ ] Bindings (`host-ffi`, `android-jni`, `rusera-kernel-ffi`, `rusera-kernel-jni`)
- [ ] Desktop reference host (`rusera-desktop`)
- [ ] Docs / tests / build config

## Verification

<!-- Run only the tests covering this change and paste the real output, including pass/fail counts. -->

```text
（粘贴 cargo test --release -p <crate> --lib / cargo clippy / cargo fmt 结果摘要）
```

## Checklist

- [ ] Specs or evidence updated when behavior or a format changes (`specs/` entry / Emuera anchor)
- [ ] No game data, personal paths, tokens, or signing keys in the diff
- [ ] No unrelated refactors or version bumps
- [ ] AI assistance, if any, is noted briefly