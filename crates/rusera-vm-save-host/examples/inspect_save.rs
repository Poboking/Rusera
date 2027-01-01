use rusera_vm_save_host::{decode, encode, BinaryBody, CharacterItem};
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let save = decode(&bytes).unwrap();
    match &save {
        rusera_vm_save_host::Save::Binary(b) => {
            eprintln!("binary compressed={} type={}", b.compressed, b.file_type());
            match &b.body {
                BinaryBody::Normal { characters, variables, .. } => {
                    eprintln!("characters={} vars={}", characters.len(), variables.len());
                    for (ci, ch) in characters.iter().enumerate() {
                        for item in &ch.items {
                            if let CharacterItem::Entry(e) = item {
                                let k = e.key.to_string_lossy();
                                if k.contains("体力") || k.contains("気力") || k.contains("精力") || ci < 2 && k.len() < 24 {
                                    eprintln!("c{} tag={:02x} key={} vlen={} val={:?}", ci, e.tag, k, e.value.len(), &e.value[..e.value.len().min(24)]);
                                }
                            }
                        }
                    }
                    for var in variables {
                        let k = var.key.to_string_lossy();
                        if k.contains("体力") || k.contains("気力") || k.contains("精力") || k == "BASE" || k == "MASTER" {
                            eprintln!("var tag={:02x} key={} vlen={} val={:?}", var.tag, k, var.value.len(), &var.value[..var.value.len().min(24)]);
                        }
                    }
                }
                _ => eprintln!("other body"),
            }
        }
        _ => eprintln!("not binary"),
    }
    let _ = encode(&save);
}
