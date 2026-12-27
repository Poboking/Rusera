//! `Site` 内存布局收口回归：普通站点保持内联零分配，五个稀有宽载荷才装箱。
//!
//! ERIM 磁盘格式不随内存布局改变；内存态数组族/W21L4 仍由原
//! `ProgramBuilder::finish` 校验并明确拒绝磁盘编码。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use rusera_vm_exec::{
    ArrayRemoveSite, ArrayShiftSite, ArraySortSite, FlatStmtSource, FuncMeta, ProgramBuilder, Site,
    SwapSite, VarRef, W21L4Site, NO_EXPR, OP_ARRAY_REMOVE, OP_ARRAY_SHIFT, OP_ARRAY_SORT,
    OP_ASSIGN, OP_RETURN, OP_SWAP, OP_W21_L4,
};

thread_local! {
    static ALLOC_COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

fn note_alloc() {
    let _ = ALLOC_COUNT.try_with(|count| {
        if let Some(current) = count.get() {
            count.set(Some(current + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_alloc();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_alloc();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count_allocations<T>(f: impl FnOnce() -> T) -> (T, usize) {
    ALLOC_COUNT.with(|count| count.set(Some(0)));
    let value = f();
    let allocations = ALLOC_COUNT.with(|count| count.replace(None).unwrap());
    (value, allocations)
}

#[test]
fn site_layout_is_compact_and_only_rare_payloads_are_boxed() {
    let site_size = std::mem::size_of::<Site>();
    assert_eq!(
        site_size, 24,
        "Site layout drifted from the compact 24-byte contract"
    );
    assert_eq!(std::mem::align_of::<Site>(), std::mem::align_of::<usize>());
    // 五个稀有载荷都明显宽于紧凑 Site；枚举内只能是细 Box 指针。
    for payload_size in [
        std::mem::size_of::<ArrayShiftSite>(),
        std::mem::size_of::<ArrayRemoveSite>(),
        std::mem::size_of::<SwapSite>(),
        std::mem::size_of::<ArraySortSite>(),
        std::mem::size_of::<W21L4Site>(),
    ] {
        assert!(
            payload_size >= 32,
            "unexpected narrow rare payload {payload_size}"
        );
        assert!(payload_size > site_size);
    }
    assert_eq!(
        std::mem::size_of::<Box<ArrayShiftSite>>(),
        std::mem::size_of::<usize>()
    );
}

#[test]
fn ordinary_sites_never_allocate_but_rare_boxes_allocate_once_per_owner() {
    let (assign, allocations) = count_allocations(|| Site::Assign {
        dst: VarRef::GlobalInt(0),
        expr: 1,
    });
    assert_eq!(allocations, 0);
    let (assign_clone, allocations) = count_allocations(|| assign.clone());
    assert_eq!(allocations, 0, "ordinary clone must stay inline");
    assert_eq!(assign, assign_clone);

    let (print_data, allocations) = count_allocations(|| Site::PrintData {
        dest: Some(VarRef::GlobalInt(1)),
        newline: true,
        wait: false,
        is_d: true,
        is_k: false,
    });
    assert_eq!(allocations, 0);
    drop(print_data);
    drop(assign_clone);
    drop(assign);

    let (array_shift, allocations) = count_allocations(|| {
        Site::ArrayShift(Box::new(ArrayShiftSite {
            dst: VarRef::GlobalInt(0),
            len: 4,
            is_str: false,
            shift: 1,
            fill: 2,
            start: 0,
            end: 3,
        }))
    });
    assert_eq!(allocations, 1);
    let (cloned, allocations) = count_allocations(|| array_shift.clone());
    assert_eq!(
        allocations, 1,
        "clone copies the rare box, not ordinary sites"
    );
    assert_eq!(array_shift, cloned);
    drop(cloned);
    drop(array_shift);

    let (array_remove, allocations) = count_allocations(|| {
        Site::ArrayRemove(Box::new(ArrayRemoveSite {
            dst: VarRef::GlobalStr(0),
            len: 3,
            is_str: true,
            start: 1,
            count: 1,
        }))
    });
    assert_eq!(allocations, 1);
    drop(array_remove);

    let (swap, allocations) = count_allocations(|| {
        Site::Swap(Box::new(SwapSite {
            a: VarRef::GlobalInt(0),
            b: VarRef::GlobalInt(1),
        }))
    });
    assert_eq!(allocations, 1);
    drop(swap);

    let (array_sort, allocations) = count_allocations(|| {
        Site::ArraySort(Box::new(ArraySortSite {
            dst: VarRef::GlobalInt(0),
            len: 2,
            is_str: false,
            order: 1,
            start: 0,
            end: 2,
        }))
    });
    assert_eq!(allocations, 1);
    drop(array_sort);

    let (w21, allocations) = count_allocations(|| {
        Site::W21L4(Box::new(W21L4Site {
            kind: 7,
            a: 11,
            b: 12,
            c: 13,
            d: 14,
            dst: VarRef::GlobalInt(4),
            num_dst: u32::MAX,
            args_start: 9,
            arg_count: 2,
        }))
    });
    assert_eq!(allocations, 1);
    let Site::W21L4(payload) = &w21 else {
        panic!("expected W21L4 payload");
    };
    assert_eq!(
        (payload.kind, payload.a, payload.b, payload.c),
        (7, 11, 12, 13)
    );
    assert_eq!(
        (
            payload.d,
            payload.dst,
            payload.args_start,
            payload.arg_count
        ),
        (14, VarRef::GlobalInt(4), 9, 2)
    );
    drop(w21);
}

fn main_meta(end: u32) -> FuncMeta {
    FuncMeta {
        name: "MAIN".into(),
        entry: 0,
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

fn erim_fixture() -> ProgramBuilder {
    let mut b = ProgramBuilder::new();
    b.globals(1, 0);
    let value = b.int_const(0x1234_5678);
    b.add_stmt(
        OP_ASSIGN,
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: value,
        },
    );
    b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
    let end = b.stmt_count();
    b.add_func(main_meta(end));
    b
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

#[test]
fn encodable_erim_bytes_roundtrip_identically_after_site_compaction() {
    let builder = erim_fixture();
    let bytes = builder.encode().expect("encodable ordinary Site");
    let bytes_again = builder.encode().expect("same deterministic ERIM encode");
    assert_eq!(
        bytes_again, bytes,
        "ERIM emission must be stable byte-for-byte"
    );
    let decoded = ProgramBuilder::decode(&bytes).expect("decode ERIM");
    let expected = builder.finish().expect("finish reference image");
    assert_eq!(
        decoded, expected,
        "decoded image must equal the original whole image"
    );
    assert_eq!(
        decoded.site(0),
        Site::Assign {
            dst: VarRef::GlobalInt(0),
            expr: 0
        }
    );
    // 锁住普通内联 Site（Assign + Return）的 ERIM 原始字节。
    // 本夹具不触及稀有 Box 分支；内存布局整改不得影响磁盘表示。
    assert_eq!(bytes.len(), 170);
    assert_eq!(fnv1a64(&bytes), 0x066d_a0bc_59e4_7aff);
}

#[test]
fn memory_only_boxed_sites_remain_rejected_before_erim_emission() {
    let cases = [
        (
            OP_ARRAY_SHIFT,
            Site::ArrayShift(Box::new(ArrayShiftSite {
                dst: VarRef::GlobalInt(0),
                len: 1,
                is_str: false,
                shift: NO_EXPR,
                fill: NO_EXPR,
                start: NO_EXPR,
                end: NO_EXPR,
            })),
            "ArrayShift",
        ),
        (
            OP_ARRAY_REMOVE,
            Site::ArrayRemove(Box::new(ArrayRemoveSite {
                dst: VarRef::GlobalInt(0),
                len: 1,
                is_str: false,
                start: NO_EXPR,
                count: NO_EXPR,
            })),
            "ArrayRemove",
        ),
        (
            OP_SWAP,
            Site::Swap(Box::new(SwapSite {
                a: VarRef::GlobalInt(0),
                b: VarRef::GlobalInt(0),
            })),
            "Swap",
        ),
        (
            OP_ARRAY_SORT,
            Site::ArraySort(Box::new(ArraySortSite {
                dst: VarRef::GlobalInt(0),
                len: 1,
                is_str: false,
                order: 1,
                start: NO_EXPR,
                end: NO_EXPR,
            })),
            "ArraySort",
        ),
        (
            OP_W21_L4,
            Site::W21L4(Box::new(W21L4Site {
                kind: 1,
                a: NO_EXPR,
                b: NO_EXPR,
                c: NO_EXPR,
                d: 0,
                dst: VarRef::GlobalInt(0),
                num_dst: u32::MAX,
                args_start: 0,
                arg_count: 0,
            })),
            "W21L4",
        ),
    ];
    for (op, site, name) in cases {
        let mut b = ProgramBuilder::new();
        b.globals(0, 0);
        b.add_stmt(op, site);
        b.add_stmt(OP_RETURN, Site::Return { expr: NO_EXPR });
        let end = b.stmt_count();
        b.add_func(main_meta(end));
        let err = b
            .encode()
            .expect_err("memory-only Site must not enter ERIM");
        assert!(err.contains("memory-only site"), "{name}: {err}");
        assert!(err.contains(name), "{name}: {err}");
    }
}
