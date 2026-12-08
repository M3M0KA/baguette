//! `bag-lsp` language server binary entrypoint.

fn main() -> std::io::Result<()> {
    bag_lsp::run_stdio()
}
