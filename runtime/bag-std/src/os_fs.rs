//! Runtime implementation of `std.os_fs`: runtime module: `std.path`, `std.fs` extensions, `std.os`,
//! `std.env`, `std.process`, and `std.time`.

use std::fmt;
use std::path::PathBuf;

/// Cross-platform filesystem path wrapper exposed to Baguette as `std.path.Path`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BagPath {
    inner: PathBuf,
}

impl BagPath {
    /// Creates a `Path` from a string slice.
    #[inline]
    pub fn new(s: &str) -> Self {
        Self {
            inner: PathBuf::from(s),
        }
    }

    /// Joins `part` onto this path and returns a new `Path`.
    #[inline]
    pub fn join(&self, part: &str) -> Self {
        Self {
            inner: self.inner.join(part),
        }
    }

    /// Returns the parent directory as `Some(Path)`, or `None` if there is no parent.
    #[inline]
    pub fn parent(&self) -> Option<Self> {
        self.inner
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| Self {
                inner: p.to_path_buf(),
            })
    }

    /// Returns the final component of the path, if any.
    #[inline]
    pub fn file_name(&self) -> Option<String> {
        self.inner
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// Returns the non-extension stem of the final component, if any.
    #[inline]
    pub fn stem(&self) -> Option<String> {
        self.inner
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// Returns the extension of the final component without the leading dot, if any.
    #[inline]
    pub fn extension(&self) -> Option<String> {
        self.inner
            .extension()
            .map(|s| s.to_string_lossy().into_owned())
    }

    /// Returns `true` if the path exists on disk.
    #[inline]
    pub fn exists(&self) -> bool {
        self.inner.exists()
    }

    /// Returns `true` if the path exists and points to a regular file.
    #[inline]
    pub fn is_file(&self) -> bool {
        self.inner.is_file()
    }

    /// Returns `true` if the path exists and points to a directory.
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.inner.is_dir()
    }

    /// Converts the path to a UTF-8 `String` (lossy for non-UTF-8 OS strings).
    #[inline]
    pub fn as_str(&self) -> String {
        self.inner.to_string_lossy().into_owned()
    }

    /// Returns a copy of this path with its extension replaced by `ext`.
    #[inline]
    pub fn with_extension(&self, ext: &str) -> Self {
        Self {
            inner: self.inner.with_extension(ext),
        }
    }
}

impl fmt::Display for BagPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.inner.display())
    }
}

/// Declarative `/` operator helper for `Path / str` (Python `pathlib` style).
#[inline]
pub fn path_join_op(base: &BagPath, part: &str) -> BagPath {
    base.join(part)
}

/// Extended filesystem operations for `std.fs`.
pub mod fs {
    use std::io::Write;
    use std::path::Path;

    use crate::IoError;

    /// Appends `contents` to `path`, creating the file if it does not already exist.
    pub fn append(path: &str, contents: &str) -> Result<(), IoError> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(contents.as_bytes())?;
        Ok(())
    }

    /// Reads a UTF-8 text file and returns its lines without trailing line endings.
    pub fn read_lines(path: &str) -> Result<Vec<String>, IoError> {
        let content = std::fs::read_to_string(path)?;
        Ok(content.lines().map(ToOwned::to_owned).collect())
    }

    /// Creates a single new directory at `path`.
    #[inline]
    pub fn create_dir(path: &str) -> Result<(), IoError> {
        std::fs::create_dir(path).map_err(IoError::from)
    }

    /// Recursively creates a directory and all missing parent components.
    #[inline]
    pub fn create_dir_all(path: &str) -> Result<(), IoError> {
        std::fs::create_dir_all(path).map_err(IoError::from)
    }

    /// Removes a file at `path`.
    #[inline]
    pub fn remove_file(path: &str) -> Result<(), IoError> {
        std::fs::remove_file(path).map_err(IoError::from)
    }

    /// Recursively removes a directory and all of its contents.
    #[inline]
    pub fn remove_dir_all(path: &str) -> Result<(), IoError> {
        std::fs::remove_dir_all(path).map_err(IoError::from)
    }

    /// Copies `src` to `dst`, returning the number of bytes copied.
    #[inline]
    pub fn copy(src: &str, dst: &str) -> Result<i64, IoError> {
        let bytes = std::fs::copy(src, dst)?;
        Ok(i64::try_from(bytes).unwrap_or(i64::MAX))
    }

    /// Renames or moves `src` to `dst`.
    #[inline]
    pub fn rename(src: &str, dst: &str) -> Result<(), IoError> {
        std::fs::rename(src, dst).map_err(IoError::from)
    }

    /// Lists direct child paths inside `path` in deterministic sorted order.
    pub fn read_dir(path: &str) -> Result<Vec<String>, IoError> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            entries.push(entry.path().to_string_lossy().into_owned());
        }
        entries.sort();
        Ok(entries)
    }

    /// Recursively collects all descendant paths under `path` in deterministic depth-first order.
    pub fn walk(path: &str) -> Result<Vec<String>, IoError> {
        fn visit(dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
            let mut children = Vec::new();
            for entry in std::fs::read_dir(dir)? {
                children.push(entry?);
            }
            children.sort_by_key(|e| e.path());
            for entry in children {
                let p = entry.path();
                out.push(p.to_string_lossy().into_owned());
                if entry.file_type()?.is_dir() {
                    visit(&p, out)?;
                }
            }
            Ok(())
        }

        let mut out = Vec::new();
        visit(Path::new(path), &mut out)?;
        Ok(out)
    }

    /// Returns `true` if `path` exists and is a regular file.
    #[inline]
    pub fn is_file(path: &str) -> bool {
        Path::new(path).is_file()
    }

    /// Returns `true` if `path` exists and is a directory.
    #[inline]
    pub fn is_dir(path: &str) -> bool {
        Path::new(path).is_dir()
    }

    /// Returns the size in bytes of the file or entry at `path`.
    #[inline]
    pub fn file_size(path: &str) -> Result<i64, IoError> {
        let meta = std::fs::metadata(path)?;
        Ok(i64::try_from(meta.len()).unwrap_or(i64::MAX))
    }

    /// Returns the OS temporary directory path as a `String`.
    #[inline]
    pub fn temp_dir() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    /// Prints `msg` followed by a newline to standard error.
    #[inline]
    pub fn eprint(msg: &str) {
        eprintln!("{msg}");
    }
}

/// Environment inspection and mutation functions for `std.env`.
pub mod env {
    use std::collections::HashMap;

    use crate::IoError;

    /// Returns command-line arguments passed to the current process.
    #[inline]
    pub fn args() -> Vec<String> {
        std::env::args().collect()
    }

    /// Returns the value of environment variable `key`, if set and valid UTF-8.
    #[inline]
    pub fn var(key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    /// Sets environment variable `key` to `val` for the current process.
    ///
    /// Note: callers are responsible for avoiding concurrent environment mutation across threads.
    #[inline]
    pub fn set_var(key: &str, val: &str) {
        std::env::set_var(key, val);
    }

    /// Removes environment variable `key` from the current process.
    ///
    /// Note: callers are responsible for avoiding concurrent environment mutation across threads.
    #[inline]
    pub fn remove_var(key: &str) {
        std::env::remove_var(key);
    }

    /// Returns all UTF-8 environment variables as a `HashMap`.
    #[inline]
    pub fn vars() -> HashMap<String, String> {
        std::env::vars().collect()
    }

    /// Returns the current working directory.
    #[inline]
    pub fn current_dir() -> Result<String, IoError> {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(IoError::from)
    }

    /// Returns the current user's home directory, if configured in the environment.
    pub fn home_dir() -> Option<String> {
        #[cfg(windows)]
        {
            std::env::var("USERPROFILE")
                .ok()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let drive = std::env::var("HOMEDRIVE").ok()?;
                    let path = std::env::var("HOMEPATH").ok()?;
                    let combined = format!("{drive}{path}");
                    (!combined.is_empty()).then_some(combined)
                })
                .or_else(|| std::env::var("HOME").ok().filter(|s| !s.is_empty()))
        }
        #[cfg(not(windows))]
        {
            std::env::var("HOME").ok().filter(|s| !s.is_empty())
        }
    }
}

/// Operating-system metadata and process control functions for `std.os`.
pub mod os {
    /// Returns the target operating system name (`"windows"`, `"linux"`, `"macos"`, etc.).
    #[inline]
    pub fn platform() -> String {
        std::env::consts::OS.to_owned()
    }

    /// Returns the target CPU architecture (`"x86_64"`, `"aarch64"`, etc.).
    #[inline]
    pub fn arch() -> String {
        std::env::consts::ARCH.to_owned()
    }

    /// Returns the current process ID.
    #[inline]
    pub fn pid() -> i32 {
        i32::try_from(std::process::id()).unwrap_or(i32::MAX)
    }

    /// Terminates the current process immediately with exit status `code`.
    #[inline]
    pub fn exit(code: i32) {
        std::process::exit(code);
    }

    /// Returns the estimated number of available logical CPUs (at least `1`).
    #[inline]
    pub fn cpus() -> i32 {
        std::thread::available_parallelism()
            .map(|n| i32::try_from(n.get()).unwrap_or(i32::MAX))
            .unwrap_or(1)
    }
}

/// Subprocess execution types and helpers for `std.process`.
pub mod process {
    use std::fmt;
    use std::process::{Command, Output};

    use crate::ProcessError;

    /// Captured output and exit status of a completed child process.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BagProcessOutput {
        pub status: i32,
        pub success: bool,
        pub stdout: String,
        pub stderr: String,
    }

    impl BagProcessOutput {
        fn from_std(out: Output) -> Self {
            Self {
                status: out.status.code().unwrap_or(-1),
                success: out.status.success(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            }
        }

        /// Returns the numeric exit status code (or `-1` if terminated by a signal).
        #[inline]
        pub fn status(&self) -> i32 {
            self.status
        }

        /// Returns `true` if the process exited with status code `0`.
        #[inline]
        pub fn success(&self) -> bool {
            self.success
        }

        /// Returns captured standard output as a UTF-8 string.
        #[inline]
        pub fn stdout(&self) -> String {
            self.stdout.clone()
        }

        /// Returns captured standard error as a UTF-8 string.
        #[inline]
        pub fn stderr(&self) -> String {
            self.stderr.clone()
        }
    }

    impl fmt::Display for BagProcessOutput {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "ProcessOutput(status={}, success={})",
                self.status, self.success
            )
        }
    }

    /// Runs `program` with `args` and waits for completion, returning captured output.
    pub fn run(program: &str, args: &[String]) -> Result<BagProcessOutput, ProcessError> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(ProcessError::from)?;
        Ok(BagProcessOutput::from_std(out))
    }

    /// Executes `cmd` via the platform shell (`cmd /C` on Windows, `sh -c` on Unix).
    pub fn shell(cmd: &str) -> Result<BagProcessOutput, ProcessError> {
        #[cfg(windows)]
        let out = Command::new("cmd")
            .args(["/C", cmd])
            .output()
            .map_err(ProcessError::from)?;
        #[cfg(not(windows))]
        let out = Command::new("sh")
            .args(["-c", cmd])
            .output()
            .map_err(ProcessError::from)?;
        Ok(BagProcessOutput::from_std(out))
    }
}

/// Time measurement, durations, and sleep helpers for `std.time`.
pub mod time {
    use std::fmt;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// Span of elapsed time exposed to Baguette as `std.time.Duration`.
    #[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct BagDuration {
        inner: Duration,
    }

    impl BagDuration {
        /// Creates a `Duration` from whole milliseconds (negative values clamp to `0`).
        #[inline]
        pub fn from_millis(ms: i64) -> Self {
            Self {
                inner: Duration::from_millis(u64::try_from(ms).unwrap_or(0)),
            }
        }

        /// Creates a `Duration` from whole seconds (negative values clamp to `0`).
        #[inline]
        pub fn from_secs(s: i64) -> Self {
            Self {
                inner: Duration::from_secs(u64::try_from(s).unwrap_or(0)),
            }
        }

        /// Returns the total duration in whole milliseconds.
        #[inline]
        pub fn as_millis(&self) -> i64 {
            i64::try_from(self.inner.as_millis()).unwrap_or(i64::MAX)
        }

        /// Returns the duration in fractional seconds.
        #[inline]
        pub fn as_secs_f64(&self) -> f64 {
            self.inner.as_secs_f64()
        }
    }

    impl fmt::Display for BagDuration {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}ms", self.as_millis())
        }
    }

    /// Adds two durations (`Duration + Duration`).
    #[inline]
    pub fn duration_add(lhs: BagDuration, rhs: BagDuration) -> BagDuration {
        BagDuration {
            inner: lhs.inner.saturating_add(rhs.inner),
        }
    }

    /// Subtracts two durations with saturation at zero (`Duration - Duration`).
    #[inline]
    pub fn duration_sub(lhs: BagDuration, rhs: BagDuration) -> BagDuration {
        BagDuration {
            inner: lhs.inner.saturating_sub(rhs.inner),
        }
    }

    /// Scales a duration by a non-negative integer (`Duration * i32`).
    #[inline]
    pub fn duration_mul(lhs: BagDuration, rhs: i32) -> BagDuration {
        BagDuration {
            inner: lhs.inner.saturating_mul(u32::try_from(rhs).unwrap_or(0)),
        }
    }

    /// Reverse scalar scaling of a duration (`i32 * Duration`).
    #[inline]
    pub fn duration_rmul(lhs: i32, rhs: BagDuration) -> BagDuration {
        duration_mul(rhs, lhs)
    }

    /// Divides a duration by a positive integer (`Duration / i32`).
    #[inline]
    pub fn duration_div(lhs: BagDuration, rhs: i32) -> BagDuration {
        let d = u32::try_from(rhs).unwrap_or(0);
        assert!(d > 0, "duration division by non-positive integer {rhs}");
        BagDuration {
            inner: lhs.inner / d,
        }
    }

    /// Monotonic clock timestamp exposed to Baguette as `std.time.Instant`.
    #[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct BagInstant {
        inner: Instant,
    }

    impl BagInstant {
        /// Captures the current monotonic timestamp.
        #[inline]
        pub fn now() -> Self {
            Self {
                inner: Instant::now(),
            }
        }

        /// Returns whole milliseconds elapsed since this instant was captured.
        #[inline]
        pub fn elapsed_ms(&self) -> i64 {
            i64::try_from(self.inner.elapsed().as_millis()).unwrap_or(i64::MAX)
        }

        /// Returns the [`BagDuration`] elapsed since this instant was captured.
        #[inline]
        pub fn elapsed(&self) -> BagDuration {
            BagDuration {
                inner: self.inner.elapsed(),
            }
        }
    }

    /// Sleeps the current thread for `ms` milliseconds (non-positive values return immediately).
    #[inline]
    pub fn sleep_ms(ms: i64) {
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms as u64));
        }
    }

    /// Sleeps the current thread for duration `d`.
    #[inline]
    pub fn sleep(d: BagDuration) {
        std::thread::sleep(d.inner);
    }

    /// Returns whole seconds since the Unix epoch (`1970-01-01T00:00:00Z`).
    #[inline]
    pub fn unix_timestamp_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    /// Returns whole milliseconds since the Unix epoch (`1970-01-01T00:00:00Z`).
    #[inline]
    pub fn unix_timestamp_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::env;
    use super::fs;
    use super::os;
    use super::process;
    use super::time::{
        sleep, sleep_ms, unix_timestamp_ms, unix_timestamp_secs, BagDuration, BagInstant,
    };
    use super::BagPath;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "bag_std_os_fs_{prefix}_{}_{}",
                std::process::id(),
                n
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path_str(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bag_path_operations_work() {
        let tmp = TempDirGuard::new("path");
        let base = BagPath::new(&tmp.path_str());
        assert!(base.exists());
        assert!(base.is_dir());
        assert!(!base.is_file());

        let file_path = base.join("sample.txt");
        assert_eq!(file_path.file_name().as_deref(), Some("sample.txt"));
        assert_eq!(file_path.stem().as_deref(), Some("sample"));
        assert_eq!(file_path.extension().as_deref(), Some("txt"));
        assert_eq!(file_path.parent().map(|p| p.as_str()), Some(base.as_str()));

        let renamed = file_path.with_extension("md");
        assert_eq!(renamed.file_name().as_deref(), Some("sample.md"));
        assert_eq!(renamed.extension().as_deref(), Some("md"));

        std::fs::write(file_path.as_str(), "hello").unwrap();
        assert!(file_path.exists());
        assert!(file_path.is_file());
        assert!(!file_path.is_dir());

        let bare = BagPath::new("just_a_name");
        assert_eq!(bare.parent(), None);
        assert_eq!(bare.extension(), None);
    }

    #[test]
    fn fs_extensions_roundtrip() {
        let tmp = TempDirGuard::new("fs");
        let root = BagPath::new(&tmp.path_str());
        let sub = root.join("nested").join("deep");
        fs::create_dir_all(&sub.as_str()).unwrap();
        assert!(fs::is_dir(&sub.as_str()));

        let single = root.join("single");
        fs::create_dir(&single.as_str()).unwrap();
        assert!(fs::is_dir(&single.as_str()));

        let f1 = sub.join("log.txt");
        crate::fs::write(&f1.as_str(), "line1\n").unwrap();
        fs::append(&f1.as_str(), "line2\n").unwrap();
        assert!(fs::is_file(&f1.as_str()));
        assert_eq!(fs::file_size(&f1.as_str()).unwrap(), 12);
        assert_eq!(
            fs::read_lines(&f1.as_str()).unwrap(),
            vec!["line1".to_owned(), "line2".to_owned()]
        );

        let f2 = sub.join("copy.txt");
        let copied = fs::copy(&f1.as_str(), &f2.as_str()).unwrap();
        assert_eq!(copied, 12);

        let f3 = sub.join("moved.txt");
        fs::rename(&f2.as_str(), &f3.as_str()).unwrap();
        assert!(!crate::fs::exists(&f2.as_str()));
        assert!(crate::fs::exists(&f3.as_str()));

        let dir_entries = fs::read_dir(&sub.as_str()).unwrap();
        assert_eq!(dir_entries.len(), 2);

        let walked = fs::walk(&root.as_str()).unwrap();
        assert!(walked.iter().any(|p| p.ends_with("log.txt")));
        assert!(walked.iter().any(|p| p.ends_with("moved.txt")));

        fs::remove_file(&f3.as_str()).unwrap();
        assert!(!fs::is_file(&f3.as_str()));

        fs::remove_dir_all(&root.join("nested").as_str()).unwrap();
        assert!(!fs::is_dir(&root.join("nested").as_str()));
        assert!(!fs::temp_dir().is_empty());
        fs::eprint("bag_std os_fs unit test stderr check");
    }

    #[test]
    fn env_and_os_queries_work() {
        let key = format!("BAG_STD_TEST_VAR_{}", os::pid());
        env::set_var(&key, "baguette_ok");
        assert_eq!(env::var(&key).as_deref(), Some("baguette_ok"));
        assert_eq!(
            env::vars().get(&key).map(String::as_str),
            Some("baguette_ok")
        );
        env::remove_var(&key);
        assert_eq!(env::var(&key), None);

        assert!(!env::args().is_empty());
        assert!(!env::current_dir().unwrap().is_empty());
        assert!(env::home_dir().is_some_and(|h| !h.is_empty()));

        assert!(matches!(
            os::platform().as_str(),
            "windows" | "linux" | "macos"
        ));
        assert!(!os::arch().is_empty());
        assert!(os::pid() > 0);
        assert!(os::cpus() >= 1);
    }

    #[test]
    fn process_shell_and_run_work() {
        let out = process::shell("echo baguette_proc").unwrap();
        assert!(out.success);
        assert!(out.success());
        assert_eq!(out.status, 0);
        assert_eq!(out.status(), 0);
        assert!(out.stdout.contains("baguette_proc"));
        assert!(out.stdout().contains("baguette_proc"));
        let _ = out.stderr();

        #[cfg(windows)]
        let direct = process::run(
            "cmd",
            &["/C".to_owned(), "echo".to_owned(), "direct_ok".to_owned()],
        )
        .unwrap();
        #[cfg(not(windows))]
        let direct = process::run("echo", &["direct_ok".to_owned()]).unwrap();
        assert!(direct.success);
        assert!(direct.stdout.contains("direct_ok"));

        let missing = process::run("__nonexistent_baguette_binary_xyz__", &[]);
        assert!(missing.is_err());
    }

    #[test]
    fn time_duration_instant_and_unix_timestamps_work() {
        let d_ms = BagDuration::from_millis(25);
        assert_eq!(d_ms.as_millis(), 25);
        assert!((d_ms.as_secs_f64() - 0.025).abs() < 1e-6);

        let d_s = BagDuration::from_secs(2);
        assert_eq!(d_s.as_millis(), 2000);

        let neg = BagDuration::from_millis(-5);
        assert_eq!(neg.as_millis(), 0);

        let start = BagInstant::now();
        sleep_ms(10);
        sleep(BagDuration::from_millis(5));
        assert!(start.elapsed_ms() >= 0);
        assert!(start.elapsed().as_millis() >= 0);

        let secs = unix_timestamp_secs();
        let ms = unix_timestamp_ms();
        assert!(secs > 1_700_000_000);
        assert!(ms >= secs * 1000);
    }
}
