//! Embeds the screen: every file `scripts/build-ui.ps1` wrote to `crates/log10-ui/dist`. Without a
//! built screen the table is empty and the shell shows how to build it.
#![allow(
    clippy::print_stdout,
    reason = "the cargo build-script protocol is stdout"
)]
use std::path::{Path, PathBuf};

fn files(dir: &Path, root: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, root, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let name = rel.to_string_lossy().replace('\\', "/");
            out.push((name, path));
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let dist = manifest.join("../log10-ui/dist");
    println!("cargo::rerun-if-changed={}", dist.display());
    let mut found = Vec::new();
    files(&dist, &dist, &mut found);
    found.sort();
    let mut table = String::from("pub(crate) static BUILT: &[(&str, &[u8])] = &[\n");
    for (name, path) in &found {
        println!("cargo::rerun-if-changed={}", path.display());
        table.push_str(&format!(
            "    ({name:?}, include_bytes!({:?})),\n",
            path.to_string_lossy()
        ));
    }
    table.push_str("];\n");
    std::fs::write(
        PathBuf::from(std::env::var("OUT_DIR")?).join("built.rs"),
        table,
    )?;
    Ok(())
}
