//! The cell executor as a standalone binary: serves the tools over JSONL on stdin/stdout
//! (the body of `log10 --role cell-exec`). The host launches it inside the cell with the
//! workspace as the working directory; the shell is [`log10_cell::Shell::for_executor`].

fn main() -> std::io::Result<()> {
    let tools = log10_cell::Tools::for_executor(std::env::current_dir()?);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(log10_cell::exec::serve_stdio(tools))
}
