//! Lean start on Windows: DLLs that only some commands use load on first call instead of at
//! process start. `--version` and `exec` paid ~2 MB of working set for user32 (crossterm's
//! keyboard calls, TUI only) and its GUI-subsystem dependencies, against a 10,000,000 B contract.

fn main() {
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc");
    if windows && msvc {
        for dll in [
            "user32.dll",
            "ws2_32.dll",
            "advapi32.dll",
            "bcrypt.dll",
            "userenv.dll",
        ] {
            println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
