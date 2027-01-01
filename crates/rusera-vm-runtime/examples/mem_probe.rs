#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[link(name = "psapi")]
extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn GetProcessMemoryInfo(
        h: *mut core::ffi::c_void,
        counters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

fn mem() -> (usize, usize) {
    unsafe {
        let mut c = ProcessMemoryCounters::default();
        c.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
        (c.working_set_size, c.pagefile_usage)
    }
}

fn show(tag: &str, base: (usize, usize)) -> (usize, usize) {
    let m = mem();
    println!(
        "{tag}: WS={} MiB Priv={} MiB | dWS={:+} MiB dPriv={:+} MiB",
        m.0 / 1048576,
        m.1 / 1048576,
        (m.0 as isize - base.0 as isize) / 1048576,
        (m.1 as isize - base.1 as isize) / 1048576
    );
    m
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("erbc dir"));
    let game = std::env::temp_dir().join("rusera-mem-probe-empty-game");
    let _ = std::fs::create_dir_all(&game);
    let base = mem();
    show("base", base);
    let boot = rusera_vm_runtime::RuntimeBoot::open(
        &dir,
        &game,
        false,
        Default::default(),
    )
    .expect("boot");
    let m1 = show("after boot", base);
    let parts = boot.into_parts();
    let image = parts.image;
    let _m2 = show("after into_parts (all retained)", m1);
    drop(image);
    let m3 = show("after drop image", m1);
    drop(parts.global_plan);
    let _m4 = show("after drop global_plan", m3);
    drop(parts.game_data);
    let _m5 = show("after drop game_data", m3);
    let _adapt = parts.adapted;
    let _m6 = show("after drop adapted", m3);
}
