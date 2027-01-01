//! `AdaptedImage` 壳 + mmap 映射池懒降级 vs 全量 owned 语句池懒降级的等价对拍。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::{AdaptedImage, GlobalPlan};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("rusera-vm-ir/tests/data/erbc.v1")
}

fn open_fixture() -> ProgramImage {
    let d = fixture_dir();
    ProgramImage::open(
        &d.join("program.erbc"),
        &d.join("program.meta"),
        &d.join("program.stmt.idx"),
        &LoadOptions::default(),
    )
    .expect("fixture open")
}

#[test]
fn from_image_mapped_lazy_matches_owned_pool_lazy_per_function() {
    let image = open_fixture();
    let full_owned = image.decoded().expect("full decode").into_owned();
    let mut owned_adapted =
        AdaptedImage::from_owned_image_program(&image, full_owned, GlobalPlan::default())
            .expect("owned lazy adapt");
    // 生产 `from_image` 即走壳 + mmap 池路径。
    let mut mapped_adapted =
        AdaptedImage::from_image_with_global_plan(&image, GlobalPlan::default())
            .expect("mapped from_image_with_global_plan adapt");

    assert_eq!(
        owned_adapted.entry_function_id(),
        mapped_adapted.entry_function_id()
    );
    assert_eq!(
        owned_adapted.flat().checkpoint(),
        mapped_adapted.flat().checkpoint(),
        "入口预降后的初始 FlatImage 检查点必须一致"
    );

    let n_funcs = image.decoded().unwrap().functions.len();
    for fi in 0..n_funcs as u32 {
        let before_o = owned_adapted.lazy_stats().unwrap();
        let before_m = mapped_adapted.lazy_stats().unwrap();
        let ro = owned_adapted.ensure_function(fi);
        let rm = mapped_adapted.ensure_function(fi);
        assert_eq!(
            ro.is_ok(),
            rm.is_ok(),
            "函数 {fi} ensure_function 成败不一致: {ro:?} vs {rm:?}"
        );
        if let (Err(eo), Err(em)) = (&ro, &rm) {
            assert_eq!(
                format!("{eo:?}"),
                format!("{em:?}"),
                "函数 {fi} 错误文案不一致"
            );
        }
        let after_o = owned_adapted.lazy_stats().unwrap();
        let after_m = mapped_adapted.lazy_stats().unwrap();
        assert_eq!(
            after_o.lowered_statements - before_o.lowered_statements,
            after_m.lowered_statements - before_m.lowered_statements,
            "函数 {fi} lowered_statements 增量不一致"
        );
        assert_eq!(
            after_o.deferred_gaps - before_o.deferred_gaps,
            after_m.deferred_gaps - before_m.deferred_gaps,
            "函数 {fi} deferred_gaps 增量不一致"
        );
        assert_stats_except_ns(&after_o, &after_m, fi);
        assert_eq!(
            owned_adapted.flat().checkpoint(),
            mapped_adapted.flat().checkpoint(),
            "函数 {fi} 降级后 FlatImageCheckpoint 不一致"
        );
    }
}

#[test]
fn from_shell_owned_matches_owned_pool_lazy() {
    let image = open_fixture();
    let full_owned = image.decoded().expect("full decode").into_owned();
    let mut owned_adapted =
        AdaptedImage::from_owned_image_program(&image, full_owned, GlobalPlan::default())
            .expect("owned adapt");
    let mapped_pool = Arc::new(image.mapped_stmt_pool().expect("mapped pool"));
    let mapped_expr = Arc::new(image.mapped_expr_pool().expect("mapped expr pool"));
    let shell = image
        .decoded_lazy_shell_compact()
        .expect("compact shell")
        .into_owned();
    assert!(shell.stmts.as_ref().unwrap().stmts.is_empty());
    assert!(shell.stmts.as_ref().unwrap().nodes.is_empty());
    if let Some(ep) = shell.exprs.as_ref() {
        assert!(ep.nodes.is_empty());
    }
    let mut shell_adapted = AdaptedImage::from_shell_owned_with_expr(
        &image,
        shell,
        GlobalPlan::default(),
        mapped_pool,
        Some(mapped_expr),
    )
    .expect("compact shell adapt");

    let n_funcs = image.decoded().unwrap().functions.len();
    for fi in 0..n_funcs as u32 {
        let ro = owned_adapted.ensure_function(fi);
        let rs = shell_adapted.ensure_function(fi);
        assert_eq!(ro.is_ok(), rs.is_ok());
    }
    assert_stats_except_ns(
        &owned_adapted.lazy_stats().unwrap(),
        &shell_adapted.lazy_stats().unwrap(),
        u32::MAX,
    );
    assert_eq!(
        owned_adapted.flat().checkpoint(),
        shell_adapted.flat().checkpoint()
    );
}

fn assert_stats_except_ns(
    a: &rusera_vm_runtime::LazyStats,
    b: &rusera_vm_runtime::LazyStats,
    fi: u32,
) {
    assert_eq!(
        (
            a.lowered_functions,
            a.failed_functions,
            a.lowered_statements,
            a.deferred_gaps
        ),
        (
            b.lowered_functions,
            b.failed_functions,
            b.lowered_statements,
            b.deferred_gaps
        ),
        "函数 {fi} LazyStats（除计时字段外）不一致"
    );
}
