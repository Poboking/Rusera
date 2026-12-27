//! Regression wall for the pure save codec boundary.
//!
//! The codec is deliberately limited to text-semantics + compression. Store, exec,
//! runtime, ports, mod, config, vars and types are host/runtime layers and must not
//! reappear as direct dependencies. `cargo tree -p rusera-vm-save-codec --offline`
//! complements this manifest whitelist with the resolved transitive graph.

fn dependency_names(manifest: &str) -> Vec<&str> {
    let mut in_dependencies = false;
    let mut names = Vec::new();
    for raw in manifest.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_dependencies = line == "[dependencies]";
            continue;
        }
        if in_dependencies {
            if let Some((name, _)) = line.split_once('=') {
                names.push(name.trim());
            }
        }
    }
    names.sort_unstable();
    names
}

#[test]
fn manifest_dependency_whitelist_excludes_all_host_kernels() {
    let deps = dependency_names(include_str!("../Cargo.toml"));
    assert_eq!(deps, ["rusera-vm-text", "flate2"]);
    for forbidden in [
        "rusera-vm-store",
        "rusera-vm-exec",
        "rusera-vm-runtime",
        "rusera-vm-ports",
        "rusera-vm-mod",
        "rusera-vm-config",
        "rusera-vm-vars",
        "rusera-vm-types",
    ] {
        assert!(!deps.contains(&forbidden), "host dependency leaked into codec: {forbidden}");
    }
    // The one workspace dependency is itself semantics-only (no [dependencies] entries).
    assert!(dependency_names(include_str!("../../rusera-vm-text/Cargo.toml")).is_empty());
}
