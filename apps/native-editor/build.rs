//! Android-only link fix for `libmain.so` (T2152/T2184).
//!
//! Rust's std references `__cxa_*` symbols (`__cxa_pure_virtual`,
//! `__cxa_guard_*`, `__cxa_throw`, `__cxa_begin_catch`, ...) that are
//! provided by libc++abi, not by Android's bionic libc. Without an
//! explicit link, the cdylib's DT_NEEDED lacks `libc++abi.so`/
//! `libc++.so` (despite those undefined `__cxa_*` imports) and
//! `dlopen` fails at load with `cannot locate symbol
//! "__cxa_pure_virtual"` before `android_main` ever runs
//! (ci-logs/spike-runs/2026-12-14/T2152-49326857614.md). cargo-ndk/
//! clang does not add this link automatically, so emit it here.
//! The `TARGET` gate keeps desktop builds unaffected.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("android") {
        println!("cargo:rustc-link-lib=c++abi");
    }
}
