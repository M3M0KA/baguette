//! Baguette standard library runtime crate.
//!
//! Linked into transpiled Baguette programs to provide prelude helpers, string utilities,
//! checked integer-to-`usize` indexing, collections, and IO wrappers.
//!
//! Also exposes [`EMBEDDED_PRELUDE`] so standalone `rustc` invocations can compile generated
//! `.rs` files directly without needing a Cargo manifest.

pub mod async_rt;
pub mod collections;
pub mod data;
pub mod dataframe;
pub mod errors;
pub mod http;
pub mod json_traits;
pub mod ndarray;
pub mod os_fs;
pub mod parallel;
pub mod sync_net;
pub mod text_util;

pub use errors::{
    CsvError, HttpError, IoError, JsonError, NetError, ParseError, ProcessError, RegexError,
    TomlError,
};
pub use json_traits::{BagFromJson, BagToJson};

pub mod prelude {
    pub use std::cell::RefCell;
    pub use std::collections::HashMap;
    pub use std::fmt::{self, Display};
    pub use std::hash::Hash;
    pub use std::ops::{
        Add, BitAnd, BitOr, BitXor, Div, Mul, Neg, Not, Range, RangeInclusive, Rem, Shl, Shr, Sub,
    };
    pub use std::rc::Rc;
    pub use std::sync::{Arc, Mutex, RwLock};

    pub use super::errors::{
        CsvError, HttpError, IoError, JsonError, NetError, ParseError, ProcessError, RegexError,
        TomlError,
    };
    pub use super::fs;
    pub use super::json_traits::{BagFromJson, BagToJson};

    /// Prints a single displayable value followed by a newline (`print(x)` in Baguette).
    #[inline]
    pub fn print<T: Display>(value: T) {
        println!("{value}");
    }

    /// Prints a single displayable value followed by a newline.
    #[inline]
    pub fn bag_print<T: Display>(value: T) {
        println!("{value}");
    }

    /// Prints a single displayable value followed by a newline.
    #[inline]
    pub fn bag_println<T: Display>(value: T) {
        println!("{value}");
    }

    /// Checked conversion from default Baguette `int` (`i32`) to `usize` for indexing.
    #[inline]
    pub fn checked_index(idx: i32) -> usize {
        usize::try_from(idx).unwrap_or_else(|_| panic!("index out of bounds: {idx} < 0"))
    }

    /// Checked immutable slice indexing with `i32`.
    #[inline]
    pub fn bag_index<T>(slice: &[T], idx: i32) -> &T {
        let len = slice.len();
        let i = usize::try_from(idx)
            .unwrap_or_else(|_| panic!("index out of bounds: negative index {idx} for len {len}"));
        slice
            .get(i)
            .unwrap_or_else(|| panic!("index out of bounds: index {idx} for len {len}"))
    }

    /// Checked mutable slice indexing with `i32`.
    #[inline]
    pub fn bag_index_mut<T>(slice: &mut [T], idx: i32) -> &mut T {
        let len = slice.len();
        let i = usize::try_from(idx)
            .unwrap_or_else(|_| panic!("index out of bounds: negative index {idx} for len {len}"));
        slice
            .get_mut(i)
            .unwrap_or_else(|| panic!("index out of bounds: index {idx} for len {len}"))
    }

    /// Length trait returning Baguette default `int` (`i32`).
    pub trait BagLen {
        fn bag_len(&self) -> i32;
    }

    impl<T> BagLen for [T] {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<T> BagLen for Vec<T> {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl BagLen for str {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl BagLen for String {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<K, V> BagLen for HashMap<K, V> {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<T: BagLen + ?Sized> BagLen for &T {
        #[inline]
        fn bag_len(&self) -> i32 {
            (**self).bag_len()
        }
    }

    impl<T: BagLen + ?Sized> BagLen for &mut T {
        #[inline]
        fn bag_len(&self) -> i32 {
            (**self).bag_len()
        }
    }

    /// Returns the length of a collection or string as `i32`.
    #[inline]
    pub fn bag_len<T: BagLen + ?Sized>(val: &T) -> i32 {
        val.bag_len()
    }

    /// Half-open integer range `[start, end)`.
    #[inline]
    pub fn bag_range(start: i32, end: i32) -> Range<i32> {
        start..end
    }

    /// Closed integer range `[start, end]`.
    #[inline]
    pub fn bag_range_inclusive(start: i32, end: i32) -> RangeInclusive<i32> {
        start..=end
    }

    /// Converts any `Display` value to a `String`.
    #[inline]
    pub fn bag_str<T: Display>(value: T) -> String {
        format!("{value}")
    }

    /// Concatenates two string slices into a new `String`.
    #[inline]
    pub fn bag_str_concat(a: &str, b: &str) -> String {
        let mut out = String::with_capacity(a.len() + b.len());
        out.push_str(a);
        out.push_str(b);
        out
    }

    /// Splits a string by separator into a `Vec<String>`.
    #[inline]
    pub fn bag_str_split(s: &str, sep: &str) -> Vec<String> {
        s.split(sep).map(ToOwned::to_owned).collect()
    }

    /// Joins a slice of strings with a separator.
    #[inline]
    pub fn bag_str_join(parts: &[String], sep: &str) -> String {
        parts.join(sep)
    }

    /// Pushes an element onto a `Vec<T>`.
    #[inline]
    pub fn bag_list_push<T>(list: &mut Vec<T>, item: T) {
        list.push(item);
    }

    /// Pops the last element from a `Vec<T>`.
    #[inline]
    pub fn bag_list_pop<T>(list: &mut Vec<T>) -> Option<T> {
        list.pop()
    }

    /// Constructs a `HashMap` from an array of key-value pairs.
    #[inline]
    pub fn bag_dict_from<K: Eq + Hash, V, const N: usize>(pairs: [(K, V); N]) -> HashMap<K, V> {
        HashMap::from(pairs)
    }

    /// Python-style floor division for `i32`.
    #[inline]
    pub fn bag_floor_div_i32(a: i32, b: i32) -> i32 {
        let q = a / b;
        let r = a % b;
        if r != 0 && ((r < 0) != (b < 0)) {
            q - 1
        } else {
            q
        }
    }

    /// Python-style floor division for `i64`.
    #[inline]
    pub fn bag_floor_div_i64(a: i64, b: i64) -> i64 {
        let q = a / b;
        let r = a % b;
        if r != 0 && ((r < 0) != (b < 0)) {
            q - 1
        } else {
            q
        }
    }

    /// Integer exponentiation for `i32`.
    #[inline]
    pub fn bag_pow_i32(base: i32, exp: i32) -> i32 {
        let e = u32::try_from(exp)
            .unwrap_or_else(|_| panic!("negative exponent {exp} not supported for integer pow"));
        base.pow(e)
    }

    /// Integer exponentiation for `i64`.
    #[inline]
    pub fn bag_pow_i64(base: i64, exp: i64) -> i64 {
        let e = u32::try_from(exp)
            .unwrap_or_else(|_| panic!("negative exponent {exp} not supported for integer pow"));
        base.pow(e)
    }

    pub mod math {
        #[inline]
        pub fn min<T: PartialOrd>(a: T, b: T) -> T {
            if a < b {
                a
            } else {
                b
            }
        }

        #[inline]
        pub fn max<T: PartialOrd>(a: T, b: T) -> T {
            if a > b {
                a
            } else {
                b
            }
        }

        #[inline]
        pub fn abs(x: i32) -> i32 {
            x.abs()
        }

        #[inline]
        pub fn sqrt(x: f64) -> f64 {
            x.sqrt()
        }

        pub const PI: f64 = std::f64::consts::PI;
        pub const E: f64 = std::f64::consts::E;
    }

    pub mod async_rt {
        struct __BagThreadWaker(std::thread::Thread);
        impl std::task::Wake for __BagThreadWaker {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
            let waker = std::task::Waker::from(std::sync::Arc::new(__BagThreadWaker(
                std::thread::current(),
            )));
            let mut cx = std::task::Context::from_waker(&waker);
            let mut fut = std::pin::pin!(fut);
            loop {
                match fut.as_mut().poll(&mut cx) {
                    std::task::Poll::Ready(val) => return val,
                    std::task::Poll::Pending => std::thread::park(),
                }
            }
        }
    }
}

pub mod fs {
    use super::IoError;

    /// Reads an entire UTF-8 file to a `String`.
    #[inline]
    pub fn read(path: &str) -> Result<String, IoError> {
        std::fs::read_to_string(path).map_err(IoError::from)
    }

    /// Writes a UTF-8 string slice to a file.
    #[inline]
    pub fn write(path: &str, contents: &str) -> Result<(), IoError> {
        std::fs::write(path, contents).map_err(IoError::from)
    }

    /// Returns `true` if a path exists on disk.
    #[inline]
    pub fn exists(path: &str) -> bool {
        std::path::Path::new(path).exists()
    }
}

/// Self-contained, warning-free runtime prelude embedded into standalone emitted `.rs` files
/// so `rustc` can compile generated code directly without a Cargo manifest.
pub const EMBEDDED_PRELUDE: &str = r#"#[allow(dead_code, unused_imports)]
mod __bag_rt {
    pub use std::cell::RefCell;
    pub use std::collections::HashMap;
    pub use std::fmt::{self, Display};
    pub use std::hash::Hash;
    pub use std::ops::{
        Add, BitAnd, BitOr, BitXor, Div, Mul, Neg, Not, Range, RangeInclusive, Rem, Shl, Shr, Sub,
    };
    pub use std::rc::Rc;
    pub use std::sync::{Arc, Mutex, RwLock};

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct IoError {
        pub message: String,
    }

    impl IoError {
        #[inline]
        pub fn new(message: impl Into<String>) -> Self {
            Self { message: message.into() }
        }
    }

    impl fmt::Display for IoError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.message)
        }
    }

    impl std::error::Error for IoError {}

    impl From<std::io::Error> for IoError {
        fn from(err: std::io::Error) -> Self {
            Self { message: err.to_string() }
        }
    }

    #[inline]
    pub fn bag_print<T: Display>(value: T) {
        println!("{value}");
    }

    #[inline]
    pub fn bag_println<T: Display>(value: T) {
        println!("{value}");
    }

    #[inline]
    pub fn checked_index(idx: i32) -> usize {
        usize::try_from(idx).unwrap_or_else(|_| panic!("index out of bounds: {idx} < 0"))
    }

    #[inline]
    pub fn bag_index<T>(slice: &[T], idx: i32) -> &T {
        let len = slice.len();
        let i = usize::try_from(idx)
            .unwrap_or_else(|_| panic!("index out of bounds: negative index {idx} for len {len}"));
        slice
            .get(i)
            .unwrap_or_else(|| panic!("index out of bounds: index {idx} for len {len}"))
    }

    #[inline]
    pub fn bag_index_mut<T>(slice: &mut [T], idx: i32) -> &mut T {
        let len = slice.len();
        let i = usize::try_from(idx)
            .unwrap_or_else(|_| panic!("index out of bounds: negative index {idx} for len {len}"));
        slice
            .get_mut(i)
            .unwrap_or_else(|| panic!("index out of bounds: index {idx} for len {len}"))
    }

    pub trait BagLen {
        fn bag_len(&self) -> i32;
    }

    impl<T> BagLen for [T] {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<T> BagLen for Vec<T> {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl BagLen for str {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl BagLen for String {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<K, V> BagLen for HashMap<K, V> {
        #[inline]
        fn bag_len(&self) -> i32 {
            self.len() as i32
        }
    }

    impl<T: BagLen + ?Sized> BagLen for &T {
        #[inline]
        fn bag_len(&self) -> i32 {
            (**self).bag_len()
        }
    }

    impl<T: BagLen + ?Sized> BagLen for &mut T {
        #[inline]
        fn bag_len(&self) -> i32 {
            (**self).bag_len()
        }
    }

    #[inline]
    pub fn bag_len<T: BagLen + ?Sized>(val: &T) -> i32 {
        val.bag_len()
    }

    #[inline]
    pub fn bag_range(start: i32, end: i32) -> Range<i32> {
        start..end
    }

    #[inline]
    pub fn bag_range_inclusive(start: i32, end: i32) -> RangeInclusive<i32> {
        start..=end
    }

    #[inline]
    pub fn bag_str<T: Display>(value: T) -> String {
        format!("{value}")
    }

    #[inline]
    pub fn bag_str_concat(a: &str, b: &str) -> String {
        let mut out = String::with_capacity(a.len() + b.len());
        out.push_str(a);
        out.push_str(b);
        out
    }

    #[inline]
    pub fn bag_str_split(s: &str, sep: &str) -> Vec<String> {
        s.split(sep).map(ToOwned::to_owned).collect()
    }

    #[inline]
    pub fn bag_str_join(parts: &[String], sep: &str) -> String {
        parts.join(sep)
    }

    #[inline]
    pub fn bag_list_push<T>(list: &mut Vec<T>, item: T) {
        list.push(item);
    }

    #[inline]
    pub fn bag_list_pop<T>(list: &mut Vec<T>) -> Option<T> {
        list.pop()
    }

    #[inline]
    pub fn bag_dict_from<K: Eq + Hash, V, const N: usize>(pairs: [(K, V); N]) -> HashMap<K, V> {
        HashMap::from(pairs)
    }

    #[inline]
    pub fn bag_floor_div_i32(a: i32, b: i32) -> i32 {
        let q = a / b;
        let r = a % b;
        if r != 0 && ((r < 0) != (b < 0)) { q - 1 } else { q }
    }

    #[inline]
    pub fn bag_floor_div_i64(a: i64, b: i64) -> i64 {
        let q = a / b;
        let r = a % b;
        if r != 0 && ((r < 0) != (b < 0)) { q - 1 } else { q }
    }

    #[inline]
    pub fn bag_pow_i32(base: i32, exp: i32) -> i32 {
        let e = u32::try_from(exp)
            .unwrap_or_else(|_| panic!("negative exponent {exp} not supported for integer pow"));
        base.pow(e)
    }

    #[inline]
    pub fn bag_pow_i64(base: i64, exp: i64) -> i64 {
        let e = u32::try_from(exp)
            .unwrap_or_else(|_| panic!("negative exponent {exp} not supported for integer pow"));
        base.pow(e)
    }

    pub mod fs {
        use super::IoError;

        #[inline]
        pub fn read(path: &str) -> Result<String, IoError> {
            std::fs::read_to_string(path).map_err(IoError::from)
        }

        #[inline]
        pub fn write(path: &str, contents: &str) -> Result<(), IoError> {
            std::fs::write(path, contents).map_err(IoError::from)
        }

        #[inline]
        pub fn exists(path: &str) -> bool {
            std::path::Path::new(path).exists()
        }
    }

    pub mod math {
        #[inline]
        pub fn min<T: PartialOrd>(a: T, b: T) -> T {
            if a < b { a } else { b }
        }

        #[inline]
        pub fn max<T: PartialOrd>(a: T, b: T) -> T {
            if a > b { a } else { b }
        }

        #[inline]
        pub fn abs(x: i32) -> i32 {
            x.abs()
        }

        #[inline]
        pub fn sqrt(x: f64) -> f64 {
            x.sqrt()
        }

        pub const PI: f64 = std::f64::consts::PI;
        pub const E: f64 = std::f64::consts::E;
    }

    pub mod async_rt {
        struct __BagThreadWaker(std::thread::Thread);
        impl std::task::Wake for __BagThreadWaker {
            fn wake(self: std::sync::Arc<Self>) { self.0.unpark(); }
            fn wake_by_ref(self: &std::sync::Arc<Self>) { self.0.unpark(); }
        }
        pub fn block_on<F: std::future::Future>(fut: F) -> F::Output {
            let waker = std::task::Waker::from(std::sync::Arc::new(__BagThreadWaker(std::thread::current())));
            let mut cx = std::task::Context::from_waker(&waker);
            let mut fut = std::pin::pin!(fut);
            loop {
                match fut.as_mut().poll(&mut cx) {
                    std::task::Poll::Ready(val) => return val,
                    std::task::Poll::Pending => std::thread::park(),
                }
            }
        }
    }
}
#[allow(unused_imports)]
use __bag_rt::*;
"#;

#[cfg(test)]
mod tests {
    use super::prelude::*;
    use super::{fs, EMBEDDED_PRELUDE};

    #[test]
    fn checked_indexing_and_len_work() {
        let mut xs = vec![10, 20, 30];
        assert_eq!(bag_len(&xs), 3);
        assert_eq!(*bag_index(&xs, 1), 20);
        *bag_index_mut(&mut xs, 2) = 99;
        assert_eq!(*bag_index(&xs, 2), 99);
        assert_eq!(checked_index(0), 0);
        assert_eq!(bag_len("baguette"), 8);
    }

    #[test]
    #[should_panic(expected = "negative index -1")]
    fn negative_index_panics_cleanly() {
        let xs = vec![1, 2, 3];
        let _ = bag_index(&xs, -1);
    }

    #[test]
    #[should_panic(expected = "index 5 for len 3")]
    fn oob_index_panics_cleanly() {
        let xs = vec![1, 2, 3];
        let _ = bag_index(&xs, 5);
    }

    #[test]
    fn ranges_math_and_collections_work() {
        let sum: i32 = bag_range(1, 5).sum();
        assert_eq!(sum, 10);
        let inc_sum: i32 = bag_range_inclusive(1, 5).sum();
        assert_eq!(inc_sum, 15);

        assert_eq!(bag_floor_div_i32(7, 2), 3);
        assert_eq!(bag_floor_div_i32(-7, 2), -4);
        assert_eq!(bag_floor_div_i32(7, -2), -4);
        assert_eq!(bag_pow_i32(2, 10), 1024);

        let d = bag_dict_from([("a".to_owned(), 1), ("b".to_owned(), 2)]);
        assert_eq!(bag_len(&d), 2);
        assert_eq!(d.get("a"), Some(&1));

        let parts = bag_str_split("a,b,c", ",");
        assert_eq!(bag_str_join(&parts, "-"), "a-b-c");
    }

    #[test]
    fn fs_read_missing_file_returns_io_error() {
        let res = fs::read("__definitely_nonexistent_baguette_test_file__.txt");
        assert!(res.is_err());
        assert!(!res.unwrap_err().to_string().is_empty());
        assert!(EMBEDDED_PRELUDE.contains("pub fn bag_print"));
    }

    #[test]
    fn standard_errors_and_json_traits_roundtrip() {
        let e = JsonError::new("bad token");
        assert_eq!(e.to_string(), "bad token");
        let pe = ParseError::new("nan");
        assert_eq!(pe.message, "nan");

        assert_eq!(42i32.to_json(), "42");
        assert_eq!(i32::from_json(" 42 ").unwrap(), 42);
        assert_eq!(true.to_json(), "true");
        assert!(!bool::from_json("false").unwrap());
        assert_eq!("hi \"world\"\n".to_json(), "\"hi \\\"world\\\"\\n\"");
        assert_eq!(
            String::from_json("\"hi \\\"world\\\"\\n\"").unwrap(),
            "hi \"world\"\n"
        );
        let xs = vec![1i32, 2, 3];
        let j = xs.to_json();
        assert_eq!(j, "[1,2,3]");
        assert_eq!(Vec::<i32>::from_json(&j).unwrap(), xs);
        assert_eq!(Option::<i32>::None.to_json(), "null");
        assert_eq!(Option::<i32>::from_json("null").unwrap(), None);
        assert_eq!(Option::<i32>::from_json("7").unwrap(), Some(7));
    }
}
