//! 生成 `fixtures/title_wait.erim`：`SYSTEM_TITLE: PRINT "hello-title" + WAIT_INPUT + RETURN 7`。
//!
//! 用途：`rusera-desktop-native --erim <夹具> --script "wait:...,text:7,enter"` 可复现
//! 「等输入 → 收到一次输入（行缓冲）→ 继续执行 → Returned 7」的 CPU 链；与
//! `tests/window_input_bridge.rs::build_title_wait_bytes` 同形。
//!
//! 运行：`cargo run -p rusera-desktop --example make_title_wait_erim -- [输出路径]`

use std::path::PathBuf;

use rusera_vm_exec::{FuncMeta, ProgramBuilder, Site, OP_PRINT, OP_RETURN, OP_WAIT_INPUT};

fn meta(name: &str, entry: u32, end: u32) -> FuncMeta {
    FuncMeta {
        name: name.to_string(),
        entry,
        end,
        local_int: 0,
        local_str: 0,
        arg_int: 0,
        arg_str: 0,
        int_required: 0,
        str_required: 0,
        int_defaults: Vec::new(),
        str_defaults: Vec::new(),
    }
}

fn main() {
    let mut b = ProgramBuilder::new();
    let form = b.template_form("hello-title", &[]);
    let seven = b.int_const(7);
    b.add_func(meta("SYSTEM_TITLE", 0, 3));
    b.add_stmt(
        OP_PRINT,
        Site::Print {
            form,
            newline: true,
            wait: false,
        },
    );
    b.add_stmt(OP_WAIT_INPUT, Site::WaitInput);
    b.add_stmt(OP_RETURN, Site::Return { expr: seven });
    let bytes = b.encode().expect("encode erim");
    let out = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/title_wait.erim")
        });
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(&out, &bytes).expect("write erim");
    println!("WROTE {} ({} bytes)", out.display(), bytes.len());
}
