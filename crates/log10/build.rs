//! Lean start on Windows: DLLs that only some commands use load on first call instead of at
//! process start, against the 10,000,000 B RSS contract. Only DLLs the binary actually imports
//! belong here; the linker ignores the rest with LNK4199.
//!
//! Never delay-load ws2_32.dll: with it delay-loaded, the first model connection dies with an
//! access violation (0xC0000005); loaded normally it works. user32.dll is imported by crossterm
//! and its dependencies, so delaying it saves working set for `--version` and `exec`.

fn main() {
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc");
    if windows && msvc {
        for dll in ["user32.dll", "advapi32.dll", "userenv.dll"] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
