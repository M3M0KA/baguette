//! Baguette standard library runtime crate (Lane E).
//!
//! Linked into transpiled Baguette programs to provide prelude helpers, string utilities,
//! checked integer-to-`usize` indexing, collections, and IO wrappers.

pub mod prelude {
    use std::fmt::Display;

    /// Prints a single displayable value followed by a newline (`print(x)` in Baguette).
    pub fn print<T: Display>(value: T) {
        println!("{value}");
    }

    /// Checked conversion from default Baguette `int` (`i32`) to `usize` for indexing.
    #[inline]
    pub fn checked_index(idx: i32) -> usize {
        usize::try_from(idx).unwrap_or_else(|_| panic!("index out of bounds: {idx} < 0"))
    }
}

pub mod fs {
    use std::io;

    /// Reads an entire UTF-8 file to a `String`.
    pub fn read(path: &str) -> Result<String, io::Error> {
        std::fs::read_to_string(path)
    }
}
