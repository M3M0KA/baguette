//! Lane 3 (`stdlib-sync-net`) runtime implementation: `std.sync` channels, atomics, barriers
//! and `std.net` TCP/UDP sockets.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use crate::errors::{IoError, NetError};

// ---------------------------------------------------------------------------
// std.sync
// ---------------------------------------------------------------------------

/// Typed MPSC channel sender (`std.sync.Sender[T]`).
#[derive(Debug)]
pub struct BagSender<T> {
    inner: mpsc::Sender<T>,
}

impl<T> Clone for BagSender<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T> BagSender<T> {
    /// Sends a value into the channel, returning `IoError` if the receiver has been dropped.
    pub fn send(&self, val: T) -> Result<(), IoError> {
        self.inner
            .send(val)
            .map_err(|e| IoError::new(e.to_string()))
    }

    /// Explicitly clones this sender handle.
    pub fn clone_sender(&self) -> Self {
        self.clone()
    }
}

/// Typed MPSC channel receiver (`std.sync.Receiver[T]`).
#[derive(Debug)]
pub struct BagReceiver<T> {
    inner: mpsc::Receiver<T>,
}

impl<T> BagReceiver<T> {
    /// Blocks until a value is received, or returns `IoError` if all senders have been dropped.
    pub fn recv(&self) -> Result<T, IoError> {
        self.inner.recv().map_err(|e| IoError::new(e.to_string()))
    }

    /// Attempts to receive a value without blocking, returning `None` if empty or disconnected.
    pub fn try_recv(&self) -> Option<T> {
        self.inner.try_recv().ok()
    }
}

/// Creates a new unbounded MPSC channel (`std.sync.channel[T]()`).
pub fn channel<T>() -> (BagSender<T>, BagReceiver<T>) {
    let (tx, rx) = mpsc::channel();
    (BagSender { inner: tx }, BagReceiver { inner: rx })
}

/// Thread-safe shared atomic 32-bit integer (`std.sync.AtomicInt`).
#[derive(Clone, Debug)]
pub struct BagAtomicInt {
    inner: Arc<AtomicI32>,
}

impl BagAtomicInt {
    pub fn new(v: i32) -> Self {
        Self {
            inner: Arc::new(AtomicI32::new(v)),
        }
    }

    pub fn load(&self) -> i32 {
        self.inner.load(Ordering::SeqCst)
    }

    pub fn store(&self, v: i32) {
        self.inner.store(v, Ordering::SeqCst);
    }

    pub fn fetch_add(&self, delta: i32) -> i32 {
        self.inner.fetch_add(delta, Ordering::SeqCst)
    }

    pub fn fetch_sub(&self, delta: i32) -> i32 {
        self.inner.fetch_sub(delta, Ordering::SeqCst)
    }

    pub fn swap(&self, v: i32) -> i32 {
        self.inner.swap(v, Ordering::SeqCst)
    }
}

/// Thread-safe shared atomic boolean (`std.sync.AtomicBool`).
#[derive(Clone, Debug)]
pub struct BagAtomicBool {
    inner: Arc<AtomicBool>,
}

impl BagAtomicBool {
    pub fn new(v: bool) -> Self {
        Self {
            inner: Arc::new(AtomicBool::new(v)),
        }
    }

    pub fn load(&self) -> bool {
        self.inner.load(Ordering::SeqCst)
    }

    pub fn store(&self, v: bool) {
        self.inner.store(v, Ordering::SeqCst);
    }

    pub fn swap(&self, v: bool) -> bool {
        self.inner.swap(v, Ordering::SeqCst)
    }
}

/// Thread synchronization barrier (`std.sync.Barrier`).
#[derive(Clone, Debug)]
pub struct BagBarrier {
    inner: Arc<Barrier>,
}

impl BagBarrier {
    pub fn new(n: i32) -> Self {
        let count = usize::try_from(n).unwrap_or(0);
        Self {
            inner: Arc::new(Barrier::new(count)),
        }
    }

    /// Blocks until all threads have reached the barrier; returns `true` for the single leader.
    pub fn wait(&self) -> bool {
        self.inner.wait().is_leader()
    }
}

// ---------------------------------------------------------------------------
// std.net
// ---------------------------------------------------------------------------

/// TCP socket server listener (`std.net.TcpListener`).
#[derive(Debug)]
pub struct BagTcpListener {
    inner: TcpListener,
}

impl BagTcpListener {
    pub fn bind(addr: &str) -> Result<Self, NetError> {
        let inner = TcpListener::bind(addr).map_err(NetError::from)?;
        Ok(Self { inner })
    }

    pub fn local_addr(&self) -> Result<String, NetError> {
        self.inner
            .local_addr()
            .map(|a| a.to_string())
            .map_err(NetError::from)
    }

    pub fn accept(&self) -> Result<BagTcpStream, NetError> {
        let (stream, _peer) = self.inner.accept().map_err(NetError::from)?;
        Ok(BagTcpStream { inner: stream })
    }
}

/// Connected TCP stream (`std.net.TcpStream`).
#[derive(Debug)]
pub struct BagTcpStream {
    inner: TcpStream,
}

impl BagTcpStream {
    pub fn connect(addr: &str) -> Result<Self, NetError> {
        let inner = TcpStream::connect(addr).map_err(NetError::from)?;
        Ok(Self { inner })
    }

    pub fn write_str(&self, data: &str) -> Result<i32, NetError> {
        let bytes = data.as_bytes();
        (&self.inner).write_all(bytes).map_err(NetError::from)?;
        Ok(bytes.len() as i32)
    }

    pub fn read_to_string(&self) -> Result<String, NetError> {
        let mut buf = String::new();
        (&self.inner)
            .read_to_string(&mut buf)
            .map_err(NetError::from)?;
        Ok(buf)
    }

    pub fn read_line(&self) -> Result<String, NetError> {
        let mut bytes = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = (&self.inner).read(&mut byte).map_err(NetError::from)?;
            if n == 0 {
                break;
            }
            bytes.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        String::from_utf8(bytes).map_err(|e| NetError::new(e.to_string()))
    }

    pub fn shutdown_write(&self) -> Result<(), NetError> {
        self.inner.shutdown(Shutdown::Write).map_err(NetError::from)
    }

    pub fn peer_addr(&self) -> Result<String, NetError> {
        self.inner
            .peer_addr()
            .map(|a| a.to_string())
            .map_err(NetError::from)
    }

    pub fn set_read_timeout_ms(&self, ms: i64) -> Result<(), NetError> {
        let dur = if ms <= 0 {
            None
        } else {
            Some(Duration::from_millis(ms as u64))
        };
        self.inner.set_read_timeout(dur).map_err(NetError::from)
    }
}

/// UDP datagram socket (`std.net.UdpSocket`).
#[derive(Debug)]
pub struct BagUdpSocket {
    inner: UdpSocket,
}

impl BagUdpSocket {
    pub fn bind(addr: &str) -> Result<Self, NetError> {
        let inner = UdpSocket::bind(addr).map_err(NetError::from)?;
        Ok(Self { inner })
    }

    pub fn local_addr(&self) -> Result<String, NetError> {
        self.inner
            .local_addr()
            .map(|a| a.to_string())
            .map_err(NetError::from)
    }

    pub fn send_to(&self, data: &str, addr: &str) -> Result<i32, NetError> {
        let n = self
            .inner
            .send_to(data.as_bytes(), addr)
            .map_err(NetError::from)?;
        Ok(n as i32)
    }

    pub fn recv_from_str(&self) -> Result<(String, String), NetError> {
        let mut buf = vec![0u8; 65535];
        let (n, peer) = self.inner.recv_from(&mut buf).map_err(NetError::from)?;
        buf.truncate(n);
        let payload = String::from_utf8(buf).map_err(|e| NetError::new(e.to_string()))?;
        Ok((payload, peer.to_string()))
    }

    pub fn set_read_timeout_ms(&self, ms: i64) -> Result<(), NetError> {
        let dur = if ms <= 0 {
            None
        } else {
            Some(Duration::from_millis(ms as u64))
        };
        self.inner.set_read_timeout(dur).map_err(NetError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn channel_send_recv_and_try_recv() {
        let (tx, rx) = channel::<i32>();
        assert_eq!(rx.try_recv(), None);

        let tx2 = tx.clone_sender();
        let h = thread::spawn(move || {
            tx2.send(10).unwrap();
            tx2.send(20).unwrap();
        });
        tx.send(5).unwrap();
        h.join().unwrap();

        let mut vals = vec![rx.recv().unwrap(), rx.recv().unwrap(), rx.recv().unwrap()];
        vals.sort();
        assert_eq!(vals, vec![5, 10, 20]);
        assert_eq!(rx.try_recv(), None);
        drop(tx);
        assert!(rx.recv().is_err());
    }

    #[test]
    fn atomics_and_barrier_across_threads() {
        let counter = BagAtomicInt::new(0);
        let flag = BagAtomicBool::new(false);
        let barrier = BagBarrier::new(3);
        let leaders = BagAtomicInt::new(0);

        let mut handles = Vec::new();
        for _ in 0..3 {
            let c = counter.clone();
            let b = barrier.clone();
            let l = leaders.clone();
            handles.push(thread::spawn(move || {
                c.fetch_add(10);
                if b.wait() {
                    l.fetch_add(1);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        assert_eq!(counter.load(), 30);
        assert_eq!(counter.fetch_sub(5), 30);
        assert_eq!(counter.swap(99), 25);
        assert_eq!(counter.load(), 99);
        counter.store(42);
        assert_eq!(counter.load(), 42);

        assert!(!flag.load());
        assert!(!flag.swap(true));
        assert!(flag.load());
        flag.store(false);
        assert!(!flag.load());

        assert_eq!(leaders.load(), 1);
    }

    #[test]
    fn tcp_loopback_echo_and_read_line() {
        let listener = BagTcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let stream = listener.accept().unwrap();
            stream.set_read_timeout_ms(5000).unwrap();
            let line = stream.read_line().unwrap();
            assert_eq!(line, "hello\n");
            let rest = stream.read_to_string().unwrap();
            assert_eq!(rest, "world");
            stream.write_str("echo:hello+world").unwrap();
            stream.shutdown_write().unwrap();
        });

        let client = BagTcpStream::connect(&addr).unwrap();
        assert!(!client.peer_addr().unwrap().is_empty());
        assert_eq!(client.write_str("hello\nworld").unwrap(), 11);
        client.shutdown_write().unwrap();
        let reply = client.read_to_string().unwrap();
        assert_eq!(reply, "echo:hello+world");

        server.join().unwrap();
    }

    #[test]
    fn udp_loopback_roundtrip() {
        let server = BagUdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout_ms(5000).unwrap();
        let server_addr = server.local_addr().unwrap();

        let client = BagUdpSocket::bind("127.0.0.1:0").unwrap();
        client.set_read_timeout_ms(5000).unwrap();

        let sent = client.send_to("ping-udp", &server_addr).unwrap();
        assert_eq!(sent, 8);

        let (msg, peer) = server.recv_from_str().unwrap();
        assert_eq!(msg, "ping-udp");
        server.send_to("pong-udp", &peer).unwrap();

        let (reply, _) = client.recv_from_str().unwrap();
        assert_eq!(reply, "pong-udp");
    }
}
