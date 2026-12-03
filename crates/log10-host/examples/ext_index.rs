//! Makes `extensions/index.toml` (extensions.md §4.2) from the folders of `extensions/`:
//! `cargo run -p log10-host --example ext_index -- [URL_BASE]` (run by `scripts/ext-index`).
//! A folder is listed when it is a unit that installs as files: a manifest an installed unit may
//! have, something to bring (skills, tools, roles, MCP, instructions, bin), and no crate. Its
//! archive is `<URL_BASE>/<id>-<version>.zip` and holds the folder's files at its root.

use std::fmt::Write as _;
use std::path::Path;

const BRINGS: [&str; 6] = [
    "skills/",
    "tools/",
    "roles/",
    "bin/",
    "mcp.toml",
    "AGENTS.md",
];

fn main() -> Result<(), String> {
    let base = std::env::args().nth(1).unwrap_or_else(|| {
        "https://github.com/CubeEarthWorld/log10-agent/releases/download/extensions".into()
    });
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    let mut dirs: Vec<_> = std::fs::read_dir(&root)
        .map_err(|e| format!("{}: {e}", root.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    let mut out = String::from(
        "# The official extensions (extensions.md §4.2), built into log10 with `include_str!`: a unit is\n\
         # \"official\" when its hash is the one named here. Made by `scripts/ext-index`; do not edit.\n\
         # The units in `extensions/` that are built in (browser, desktop) are not listed: they come with\n\
         # the build, not as an archive.\n",
    );
    for dir in dirs {
        let files = log10_host::ext::files(&dir)?;
        let installs = !files.contains_key("Cargo.toml")
            && files
                .keys()
                .any(|p| BRINGS.iter().any(|b| p.starts_with(b)));
        let Some(Ok(m)) = installs.then(|| {
            std::fs::read_to_string(dir.join("extension.toml"))
                .map_err(|e| e.to_string())
                .and_then(|t| log10_host::ext::Manifest::parse(&t))
        }) else {
            continue;
        };
        let hash = log10_host::ext::unit_hash(&files);
        writeln!(
            out,
            "\n[[units]]\nid = {:?}\nversion = {:?}\ndescription = {:?}\nurl = \"{base}/{}-{}.zip\"\nhash = {hash:?}",
            m.id, m.version, m.description, m.id, m.version
        )
        .map_err(|e| e.to_string())?;
    }
    std::fs::write(root.join("index.toml"), out).map_err(|e| e.to_string())
}
