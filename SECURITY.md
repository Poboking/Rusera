# Security Policy

## Supported versions

Security fixes target the `main` branch (latest commit). This project has no
published release line yet.

## Reporting a vulnerability

Please do not open a public issue with exploit details. Use GitHub private
vulnerability reporting:

- **Preferred**: <https://github.com/Poboking/Rusera/security/advisories/new>
- If that entry is unavailable, open a public issue that only says
  "security-related, please contact privately" and describes the rough impact
  without reproductions or sensitive data.

Useful details: commit/version, platform, minimal reproduction, and impact
(compiler/kernel memory safety, crash, data corruption, sandbox escape, etc.).

## Scope

In scope: the ERB compiler, kernel and runtime crates, save and patch codecs,
FFI/JNI bindings, untrusted Mod/WASM execution paths, and the native presentation
stack when processing untrusted inputs. Game content, the Android app, and batch
packaging belong to their host repositories.