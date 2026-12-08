//! Baguette Language Server Protocol (LSP) implementation.

use std::io::{BufRead, Result, Write};

/// Stateful LSP server handling JSON-RPC messages over a byte stream.
#[derive(Debug, Default)]
pub struct LspServer {
    _private: (),
}

impl LspServer {
    /// Creates a new [`LspServer`] instance.
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs the LSP JSON-RPC loop over the provided buffered reader and writer.
    pub fn run_io<R: BufRead, W: Write>(&mut self, reader: R, writer: W) -> Result<()> {
        let _ = (reader, writer);
        Ok(())
    }
}

/// Runs a [`LspServer`] on process standard input and standard output.
pub fn run_stdio() -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut server = LspServer::new();
    server.run_io(stdin.lock(), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn stub_server_runs_empty_io() {
        let mut server = LspServer::new();
        let input = Cursor::new(Vec::<u8>::new());
        let mut output = Vec::<u8>::new();
        server.run_io(input, &mut output).unwrap();
        assert!(output.is_empty());
    }
}
