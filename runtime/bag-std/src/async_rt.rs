//! Lane 1 (`lib-async`) runtime implementation: `std.async` multi-threaded executor,
//! timer wheel, awaitable `Task[T]`, `join_all`, `timeout_ms`, async channels, and async TCP.
//!
//! Zero external dependencies and zero `unsafe` code: built purely on Rust `std` primitives
//! (`std::task::Wake`, `Arc`, `Mutex`, `Condvar`, `BinaryHeap`, and worker threads).

use std::any::Any;
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, VecDeque};
use std::fmt;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{self, AssertUnwindSafe};
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use crate::errors::{IoError, NetError};

// ---------------------------------------------------------------------------
// Thread-parking waker & `block_on`
// ---------------------------------------------------------------------------

struct ThreadWaker {
    thread: Thread,
}

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.thread.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.thread.unpark();
    }
}

/// Runs a [`Future`] to completion on the current thread.
///
/// Used directly by `async def main()` codegen and exposed as `std.async.block_on`.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker {
        thread: thread::current(),
    }));
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => thread::park(),
        }
    }
}

// ---------------------------------------------------------------------------
// Multi-threaded work-pool executor
// ---------------------------------------------------------------------------

const STATE_IDLE: u8 = 0;
const STATE_QUEUED: u8 = 1;
const STATE_RUNNING: u8 = 2;
const STATE_RUNNING_NOTIFIED: u8 = 3;
const STATE_COMPLETED: u8 = 4;

type BoxedTaskFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

struct ReadyQueue {
    queue: Mutex<VecDeque<Arc<TaskCell>>>,
    cvar: Condvar,
}

impl ReadyQueue {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            cvar: Condvar::new(),
        }
    }

    fn push(&self, task: Arc<TaskCell>) {
        {
            let mut guard = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            guard.push_back(task);
        }
        self.cvar.notify_one();
    }

    fn pop_blocking(&self) -> Arc<TaskCell> {
        let mut guard = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(task) = guard.pop_front() {
                return task;
            }
            guard = self.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct TaskCell {
    future: Mutex<Option<BoxedTaskFuture>>,
    state: AtomicU8,
    ready_queue: Arc<ReadyQueue>,
}

impl TaskCell {
    fn new(fut: BoxedTaskFuture, ready_queue: Arc<ReadyQueue>) -> Arc<Self> {
        Arc::new(Self {
            future: Mutex::new(Some(fut)),
            state: AtomicU8::new(STATE_IDLE),
            ready_queue,
        })
    }

    fn schedule(self: Arc<Self>) {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            match cur {
                STATE_IDLE => {
                    match self.state.compare_exchange_weak(
                        STATE_IDLE,
                        STATE_QUEUED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => {
                            let queue = Arc::clone(&self.ready_queue);
                            queue.push(self);
                            return;
                        }
                        Err(actual) => cur = actual,
                    }
                }
                STATE_RUNNING => {
                    match self.state.compare_exchange_weak(
                        STATE_RUNNING,
                        STATE_RUNNING_NOTIFIED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => return,
                        Err(actual) => cur = actual,
                    }
                }
                STATE_QUEUED | STATE_RUNNING_NOTIFIED | STATE_COMPLETED => return,
                _ => return,
            }
        }
    }

    fn poll_task(self: Arc<Self>) {
        if self
            .state
            .compare_exchange(
                STATE_QUEUED,
                STATE_RUNNING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }

        let mut fut = {
            let mut guard = self.future.lock().unwrap_or_else(|e| e.into_inner());
            match guard.take() {
                Some(f) => f,
                None => {
                    self.state.store(STATE_COMPLETED, Ordering::Release);
                    return;
                }
            }
        };

        let waker = Waker::from(Arc::clone(&self));
        let mut cx = Context::from_waker(&waker);

        let poll_res = panic::catch_unwind(AssertUnwindSafe(|| fut.as_mut().poll(&mut cx)));

        match poll_res {
            Ok(Poll::Ready(())) | Err(_) => {
                drop(fut);
                self.state.store(STATE_COMPLETED, Ordering::Release);
            }
            Ok(Poll::Pending) => {
                {
                    let mut guard = self.future.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(fut);
                }
                // If no wake happened while polling, return to IDLE.
                // Otherwise transition RUNNING_NOTIFIED -> QUEUED and re-enqueue fairly.
                if self
                    .state
                    .compare_exchange(
                        STATE_RUNNING,
                        STATE_IDLE,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    self.state.store(STATE_QUEUED, Ordering::Release);
                    let queue = Arc::clone(&self.ready_queue);
                    queue.push(self);
                }
            }
        }
    }
}

impl Wake for TaskCell {
    fn wake(self: Arc<Self>) {
        self.schedule();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        Arc::clone(self).schedule();
    }
}

struct Executor {
    ready_queue: Arc<ReadyQueue>,
    num_workers: usize,
}

impl Executor {
    fn init() -> Self {
        let num_workers = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .max(2);
        let ready_queue = Arc::new(ReadyQueue::new());

        for idx in 0..num_workers {
            let q = Arc::clone(&ready_queue);
            let _ = thread::Builder::new()
                .name(format!("bag-async-worker-{idx}"))
                .spawn(move || loop {
                    let task = q.pop_blocking();
                    task.poll_task();
                });
        }

        Self {
            ready_queue,
            num_workers,
        }
    }

    fn spawn_boxed(&self, fut: BoxedTaskFuture) {
        let cell = TaskCell::new(fut, Arc::clone(&self.ready_queue));
        cell.schedule();
    }
}

fn global_executor() -> &'static Executor {
    static EXECUTOR: OnceLock<Executor> = OnceLock::new();
    EXECUTOR.get_or_init(Executor::init)
}

/// Returns the number of worker threads in the global `std.async` executor pool.
pub fn worker_threads() -> i32 {
    global_executor().num_workers as i32
}

// ---------------------------------------------------------------------------
// Awaitable `Task<T>`, `spawn_task`, `join_all`
// ---------------------------------------------------------------------------

enum TaskOutput<T> {
    Pending,
    Ready(T),
    Panicked(Box<dyn Any + Send>),
    Consumed,
}

struct TaskSlot<T> {
    output: TaskOutput<T>,
    waker: Option<Waker>,
}

/// Handle to a spawned asynchronous task (`std.async.Task[T]`).
///
/// Implements [`Future<Output = T>`] so Baguette code can `await task` directly.
pub struct Task<T> {
    slot: Arc<Mutex<TaskSlot<T>>>,
}

impl<T> fmt::Debug for Task<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let finished = self.is_finished();
        f.debug_struct("Task")
            .field("finished", &finished)
            .finish()
    }
}

impl<T> Task<T> {
    /// Returns `true` if the spawned task has finished running.
    pub fn is_finished(&self) -> bool {
        let guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        !matches!(guard.output, TaskOutput::Pending)
    }
}

impl<T> Future for Task<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        match std::mem::replace(&mut guard.output, TaskOutput::Consumed) {
            TaskOutput::Ready(val) => Poll::Ready(val),
            TaskOutput::Panicked(payload) => {
                drop(guard);
                panic::resume_unwind(payload);
            }
            TaskOutput::Pending => {
                guard.output = TaskOutput::Pending;
                if !guard
                    .waker
                    .as_ref()
                    .is_some_and(|w| w.will_wake(cx.waker()))
                {
                    guard.waker = Some(cx.waker().clone());
                }
                Poll::Pending
            }
            TaskOutput::Consumed => {
                panic!("Task polled after completion");
            }
        }
    }
}

struct TaskDriver<F, T> {
    fut: Pin<Box<F>>,
    slot: Arc<Mutex<TaskSlot<T>>>,
}

impl<F, T> Future for TaskDriver<F, T>
where
    F: Future<Output = T>,
{
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        match panic::catch_unwind(AssertUnwindSafe(|| self.fut.as_mut().poll(cx))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(val)) => {
                let waker = {
                    let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
                    guard.output = TaskOutput::Ready(val);
                    guard.waker.take()
                };
                if let Some(w) = waker {
                    w.wake();
                }
                Poll::Ready(())
            }
            Err(payload) => {
                let waker = {
                    let mut guard = self.slot.lock().unwrap_or_else(|e| e.into_inner());
                    guard.output = TaskOutput::Panicked(payload);
                    guard.waker.take()
                };
                if let Some(w) = waker {
                    w.wake();
                }
                Poll::Ready(())
            }
        }
    }
}

/// Spawns a future onto the multi-threaded executor and returns an awaitable [`Task<T>`].
pub fn spawn_task<T: Send + 'static>(
    fut: impl Future<Output = T> + Send + 'static,
) -> Task<T> {
    let slot = Arc::new(Mutex::new(TaskSlot {
        output: TaskOutput::Pending,
        waker: None,
    }));
    let driver = TaskDriver {
        fut: Box::pin(fut),
        slot: Arc::clone(&slot),
    };
    global_executor().spawn_boxed(Box::pin(driver));
    Task { slot }
}

enum JoinSlot<T> {
    Pending(Task<T>),
    Done(T),
}

struct JoinHub {
    ready: Mutex<Vec<usize>>,
    parent_waker: Mutex<Option<Waker>>,
}

struct JoinSlotWaker {
    idx: usize,
    hub: Arc<JoinHub>,
}

impl Wake for JoinSlotWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        {
            let mut guard = self.hub.ready.lock().unwrap_or_else(|e| e.into_inner());
            guard.push(self.idx);
        }
        let waker = self
            .hub
            .parent_waker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// Future returned by [`join_all`] that awaits all tasks concurrently and yields results in order.
pub struct JoinAllFuture<T> {
    slots: Vec<JoinSlot<T>>,
    wakers: Vec<Option<Waker>>,
    hub: Arc<JoinHub>,
    initialized: bool,
    remaining: usize,
}

impl<T> fmt::Debug for JoinAllFuture<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JoinAllFuture")
            .field("total", &self.slots.len())
            .field("remaining", &self.remaining)
            .finish()
    }
}

impl<T> Unpin for JoinAllFuture<T> {}

impl<T> Future for JoinAllFuture<T> {
    type Output = Vec<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.as_mut().get_mut();
        if this.remaining > 0 {
            {
                let mut pw = this
                    .hub
                    .parent_waker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if !pw.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
                    *pw = Some(cx.waker().clone());
                }
            }

            if !this.initialized {
                this.initialized = true;
                for (idx, slot) in this.slots.iter_mut().enumerate() {
                    if let JoinSlot::Pending(task) = slot {
                        let waker = Waker::from(Arc::new(JoinSlotWaker {
                            idx,
                            hub: Arc::clone(&this.hub),
                        }));
                        let mut slot_cx = Context::from_waker(&waker);
                        if let Poll::Ready(val) = Pin::new(task).poll(&mut slot_cx) {
                            *slot = JoinSlot::Done(val);
                            this.remaining -= 1;
                        } else {
                            this.wakers[idx] = Some(waker);
                        }
                    }
                }
            } else {
                let ready = {
                    let mut guard = this.hub.ready.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *guard)
                };
                for idx in ready {
                    if let Some(JoinSlot::Pending(task)) = this.slots.get_mut(idx) {
                        let waker = this.wakers[idx].get_or_insert_with(|| {
                            Waker::from(Arc::new(JoinSlotWaker {
                                idx,
                                hub: Arc::clone(&this.hub),
                            }))
                        });
                        let mut slot_cx = Context::from_waker(waker);
                        if let Poll::Ready(val) = Pin::new(task).poll(&mut slot_cx) {
                            this.slots[idx] = JoinSlot::Done(val);
                            this.wakers[idx] = None;
                            this.remaining -= 1;
                        }
                    }
                }
            }
        }
        if this.remaining == 0 {
            let slots = std::mem::take(&mut this.slots);
            let mut results = Vec::with_capacity(slots.len());
            for slot in slots {
                match slot {
                    JoinSlot::Done(v) => results.push(v),
                    JoinSlot::Pending(_) => unreachable!("remaining == 0 implies all slots done"),
                }
            }
            Poll::Ready(results)
        } else {
            Poll::Pending
        }
    }
}

/// Awaits a list of spawned [`Task<T>`]s concurrently and returns their outputs in input order.
pub fn join_all<T>(tasks: Vec<Task<T>>) -> JoinAllFuture<T> {
    let remaining = tasks.len();
    let slots = tasks.into_iter().map(JoinSlot::Pending).collect();
    JoinAllFuture {
        slots,
        wakers: vec![None; remaining],
        hub: Arc::new(JoinHub {
            ready: Mutex::new(Vec::new()),
            parent_waker: Mutex::new(None),
        }),
        initialized: false,
        remaining,
    }
}

// ---------------------------------------------------------------------------
// Dedicated timer wheel: `sleep_ms`, `yield_now`, `timeout_ms`
// ---------------------------------------------------------------------------

struct TimerEntry {
    deadline: Instant,
    id: u64,
    waker: Waker,
}

impl PartialEq for TimerEntry {
    fn eq(&self, other: &Self) -> bool {
        self.deadline == other.deadline && self.id == other.id
    }
}

impl Eq for TimerEntry {}

impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for TimerEntry {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        // Min-heap: earliest deadline (then lowest id) at the top of BinaryHeap.
        other
            .deadline
            .cmp(&self.deadline)
            .then_with(|| other.id.cmp(&self.id))
    }
}

struct TimerState {
    heap: BinaryHeap<TimerEntry>,
    next_id: u64,
}

struct TimerWheel {
    state: Arc<(Mutex<TimerState>, Condvar)>,
}

impl TimerWheel {
    fn init() -> Self {
        let state = Arc::new((
            Mutex::new(TimerState {
                heap: BinaryHeap::new(),
                next_id: 0,
            }),
            Condvar::new(),
        ));
        let bg = Arc::clone(&state);
        let _ = thread::Builder::new()
            .name("bag-async-timer".to_owned())
            .spawn(move || {
                let (lock, cvar) = &*bg;
                let mut expired = Vec::new();
                loop {
                    expired.clear();
                    {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            let now = Instant::now();
                            while let Some(top) = guard.heap.peek() {
                                if top.deadline <= now {
                                    if let Some(entry) = guard.heap.pop() {
                                        expired.push(entry.waker);
                                    }
                                } else {
                                    break;
                                }
                            }
                            if !expired.is_empty() {
                                break;
                            }
                            match guard.heap.peek() {
                                None => {
                                    guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                                }
                                Some(top) => {
                                    let wait_dur = top.deadline.saturating_duration_since(now);
                                    let (new_guard, _) = cvar
                                        .wait_timeout(guard, wait_dur)
                                        .unwrap_or_else(|e| e.into_inner());
                                    guard = new_guard;
                                }
                            }
                        }
                    }
                    for waker in expired.drain(..) {
                        waker.wake();
                    }
                }
            });
        Self { state }
    }

    fn register(&self, deadline: Instant, waker: Waker) {
        let (lock, cvar) = &*self.state;
        let should_notify = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            let prev_earliest = guard.heap.peek().map(|e| e.deadline);
            let id = guard.next_id;
            guard.next_id = guard.next_id.wrapping_add(1);
            guard.heap.push(TimerEntry {
                deadline,
                id,
                waker,
            });
            prev_earliest.map_or(true, |prev| deadline < prev)
        };
        if should_notify {
            cvar.notify_one();
        }
    }
}

fn global_timer_wheel() -> &'static TimerWheel {
    static TIMER: OnceLock<TimerWheel> = OnceLock::new();
    TIMER.get_or_init(TimerWheel::init)
}

/// Non-blocking timer future returned by [`sleep_ms`].
#[derive(Debug)]
pub struct SleepFuture {
    deadline: Instant,
    registered_waker: Option<Waker>,
}

impl Future for SleepFuture {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if Instant::now() >= self.deadline {
            return Poll::Ready(());
        }
        let needs_register = self
            .registered_waker
            .as_ref()
            .map_or(true, |prev| !prev.will_wake(cx.waker()));
        if needs_register {
            let waker = cx.waker().clone();
            global_timer_wheel().register(self.deadline, waker.clone());
            self.registered_waker = Some(waker);
        }
        Poll::Pending
    }
}

/// Returns a future that sleeps asynchronously for `ms` milliseconds without blocking executor workers.
pub fn sleep_ms(ms: i64) -> SleepFuture {
    let dur = if ms <= 0 {
        Duration::from_millis(0)
    } else {
        Duration::from_millis(ms as u64)
    };
    SleepFuture {
        deadline: Instant::now() + dur,
        registered_waker: None,
    }
}

/// Cooperative yield future returned by [`yield_now`].
#[derive(Debug)]
pub struct YieldNowFuture {
    yielded: bool,
}

impl Future for YieldNowFuture {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            Poll::Ready(())
        } else {
            self.yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// Yields execution back to the async executor so other ready tasks can make progress.
pub fn yield_now() -> YieldNowFuture {
    YieldNowFuture { yielded: false }
}

/// Future returned by [`timeout_ms`] that races a future against a deadline.
pub struct TimeoutFuture<F> {
    fut: Pin<Box<F>>,
    sleep: SleepFuture,
}

impl<F> fmt::Debug for TimeoutFuture<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimeoutFuture")
            .field("sleep", &self.sleep)
            .finish()
    }
}

impl<F: Future> Future for TimeoutFuture<F> {
    type Output = Result<F::Output, IoError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Poll::Ready(val) = self.fut.as_mut().poll(cx) {
            return Poll::Ready(Ok(val));
        }
        if Pin::new(&mut self.sleep).poll(cx).is_ready() {
            return Poll::Ready(Err(IoError::new("timed out")));
        }
        Poll::Pending
    }
}

/// Races `fut` against a `ms`-millisecond timer, returning `Err(IoError::new("timed out"))` if
/// the deadline expires before `fut` resolves.
pub fn timeout_ms<F: Future>(ms: i64, fut: F) -> TimeoutFuture<F> {
    TimeoutFuture {
        fut: Box::pin(fut),
        sleep: sleep_ms(ms),
    }
}

// ---------------------------------------------------------------------------
// Async MPSC Channel (`async_channel`, `AsyncSender`, `AsyncReceiver`)
// ---------------------------------------------------------------------------

struct AsyncChannelState<T> {
    queue: VecDeque<T>,
    recv_wakers: Vec<Waker>,
    sender_count: usize,
    sender_closed: bool,
    receiver_closed: bool,
}

fn push_channel_value<T>(state: &Mutex<AsyncChannelState<T>>, val: T) -> Result<(), IoError> {
    let waker = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.receiver_closed || guard.sender_closed {
            return Err(IoError::new("channel closed"));
        }
        guard.queue.push_back(val);
        guard.recv_wakers.pop()
    };
    if let Some(w) = waker {
        w.wake();
    }
    Ok(())
}

/// Async multi-producer channel sender (`std.async.AsyncSender[T]`).
pub struct AsyncSender<T> {
    state: Arc<Mutex<AsyncChannelState<T>>>,
}

impl<T> fmt::Debug for AsyncSender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncSender").finish_non_exhaustive()
    }
}

impl<T> Clone for AsyncSender<T> {
    fn clone(&self) -> Self {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.sender_count += 1;
        }
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl<T> Drop for AsyncSender<T> {
    fn drop(&mut self) {
        let wakers = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.sender_count = guard.sender_count.saturating_sub(1);
            if guard.sender_count == 0 {
                std::mem::take(&mut guard.recv_wakers)
            } else {
                Vec::new()
            }
        };
        for w in wakers {
            w.wake();
        }
    }
}

/// Future returned by [`AsyncSender::send`].
pub struct SendFuture<T> {
    sender: Option<AsyncSender<T>>,
    value: Option<T>,
}

impl<T> Unpin for SendFuture<T> {}

impl<T> fmt::Debug for SendFuture<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendFuture")
            .field("pending", &self.value.is_some())
            .finish()
    }
}

impl<T> Future for SendFuture<T> {
    type Output = Result<(), IoError>;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let sender = self
            .sender
            .take()
            .expect("SendFuture polled after completion");
        let val = self
            .value
            .take()
            .expect("SendFuture polled after completion");
        Poll::Ready(push_channel_value(&sender.state, val))
    }
}

impl<T> AsyncSender<T> {
    /// Asynchronously sends a value into the channel, waking a waiting receiver.
    pub fn send(&self, val: T) -> SendFuture<T> {
        SendFuture {
            sender: Some(self.clone()),
            value: Some(val),
        }
    }

    /// Synchronously sends a value without awaiting.
    pub fn try_send(&self, val: T) -> Result<(), IoError> {
        push_channel_value(&self.state, val)
    }

    /// Explicitly clones this sender handle.
    pub fn clone_sender(&self) -> Self {
        self.clone()
    }

    /// Explicitly closes the channel for further sends and wakes any waiting receivers.
    pub fn close(&self) {
        let wakers = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.sender_closed = true;
            std::mem::take(&mut guard.recv_wakers)
        };
        for w in wakers {
            w.wake();
        }
    }
}

/// Async channel receiver (`std.async.AsyncReceiver[T]`).
pub struct AsyncReceiver<T> {
    state: Arc<Mutex<AsyncChannelState<T>>>,
}

impl<T> fmt::Debug for AsyncReceiver<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncReceiver").finish_non_exhaustive()
    }
}

impl<T> Drop for AsyncReceiver<T> {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.receiver_closed = true;
        guard.recv_wakers.clear();
    }
}

/// Future returned by [`AsyncReceiver::recv`].
pub struct RecvFuture<T> {
    state: Arc<Mutex<AsyncChannelState<T>>>,
}

impl<T> fmt::Debug for RecvFuture<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecvFuture").finish_non_exhaustive()
    }
}

impl<T> Future for RecvFuture<T> {
    type Output = Result<T, IoError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(val) = guard.queue.pop_front() {
            return Poll::Ready(Ok(val));
        }
        if guard.sender_count == 0 || guard.sender_closed {
            return Poll::Ready(Err(IoError::new("channel closed")));
        }
        if !guard
            .recv_wakers
            .iter()
            .any(|existing| existing.will_wake(cx.waker()))
        {
            guard.recv_wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl<T> AsyncReceiver<T> {
    /// Asynchronously receives the next value from the channel.
    pub fn recv(&self) -> RecvFuture<T> {
        RecvFuture {
            state: Arc::clone(&self.state),
        }
    }

    /// Attempts to receive a value immediately without awaiting.
    pub fn try_recv(&self) -> Option<T> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.queue.pop_front()
    }
}

/// Creates a new unbounded async MPSC channel (`std.async.async_channel[T]()`).
pub fn async_channel<T>() -> (AsyncSender<T>, AsyncReceiver<T>) {
    let state = Arc::new(Mutex::new(AsyncChannelState {
        queue: VecDeque::new(),
        recv_wakers: Vec::new(),
        sender_count: 1,
        sender_closed: false,
        receiver_closed: false,
    }));
    (
        AsyncSender {
            state: Arc::clone(&state),
        },
        AsyncReceiver { state },
    )
}

// ---------------------------------------------------------------------------
// Dedicated I/O helper pool & Async TCP (`AsyncTcpListener`, `AsyncTcpStream`)
// ---------------------------------------------------------------------------

const MAX_IO_THREADS: usize = 128;
const IO_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

type IoJob = Box<dyn FnOnce() + Send + 'static>;

struct IoPoolState {
    queue: VecDeque<IoJob>,
    idle_threads: usize,
    total_threads: usize,
    next_thread_id: usize,
}

struct IoPool {
    state: Arc<(Mutex<IoPoolState>, Condvar)>,
}

impl IoPool {
    fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(IoPoolState {
                    queue: VecDeque::new(),
                    idle_threads: 0,
                    total_threads: 0,
                    next_thread_id: 0,
                }),
                Condvar::new(),
            )),
        }
    }

    fn submit(&self, job: IoJob) {
        let (lock, cvar) = &*self.state;
        let spawn_id = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.queue.push_back(job);
            // Only skip spawning if there are already at least as many parked idle threads
            // as total queued jobs; otherwise a burst of concurrent blocking I/O calls could
            // starve waiting for a thread that hasn't woken yet to decrement `idle_threads`.
            if guard.idle_threads >= guard.queue.len() {
                None
            } else if guard.total_threads < MAX_IO_THREADS {
                guard.total_threads += 1;
                let id = guard.next_thread_id;
                guard.next_thread_id += 1;
                Some(id)
            } else {
                None
            }
        };

        if let Some(id) = spawn_id {
            let pool_state = Arc::clone(&self.state);
            let _ = thread::Builder::new()
                .name(format!("bag-async-io-{id}"))
                .spawn(move || Self::worker_loop(pool_state));
        } else {
            cvar.notify_one();
        }
    }

    fn worker_loop(state: Arc<(Mutex<IoPoolState>, Condvar)>) {
        let (lock, cvar) = &*state;
        loop {
            let job = {
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(job) = guard.queue.pop_front() {
                        break Some(job);
                    }
                    guard.idle_threads += 1;
                    let (new_guard, wait_res) = cvar
                        .wait_timeout(guard, IO_IDLE_TIMEOUT)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = new_guard;
                    guard.idle_threads = guard.idle_threads.saturating_sub(1);
                    if let Some(job) = guard.queue.pop_front() {
                        break Some(job);
                    }
                    if wait_res.timed_out() {
                        guard.total_threads = guard.total_threads.saturating_sub(1);
                        break None;
                    }
                }
            };
            match job {
                Some(run) => {
                    let _ = panic::catch_unwind(AssertUnwindSafe(run));
                }
                None => return,
            }
        }
    }
}

fn global_io_pool() -> &'static IoPool {
    static IO_POOL: OnceLock<IoPool> = OnceLock::new();
    IO_POOL.get_or_init(IoPool::new)
}

struct IoSlot<T> {
    result: Option<T>,
    waker: Option<Waker>,
}

enum IoFutureState<T> {
    Init(Option<Box<dyn FnOnce() -> T + Send + 'static>>),
    Running(Arc<Mutex<IoSlot<T>>>),
}

/// Future driven by the dedicated I/O helper pool so blocking OS socket syscalls never stall
/// async executor worker threads.
pub struct IoFuture<T> {
    state: IoFutureState<T>,
}

impl<T> fmt::Debug for IoFuture<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IoFuture").finish_non_exhaustive()
    }
}

impl<T: Send + 'static> IoFuture<T> {
    fn new<F>(job: F) -> Self
    where
        F: FnOnce() -> T + Send + 'static,
    {
        Self {
            state: IoFutureState::Init(Some(Box::new(job))),
        }
    }
}

impl<T: Send + 'static> Future for IoFuture<T> {
    type Output = T;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.as_mut().get_mut();
        match &mut this.state {
            IoFutureState::Init(job_opt) => {
                let job = job_opt.take().expect("IoFuture polled after completion");
                let slot = Arc::new(Mutex::new(IoSlot {
                    result: None,
                    waker: Some(cx.waker().clone()),
                }));
                let bg_slot = Arc::clone(&slot);
                this.state = IoFutureState::Running(slot);
                global_io_pool().submit(Box::new(move || {
                    let res = job();
                    let waker = {
                        let mut guard = bg_slot.lock().unwrap_or_else(|e| e.into_inner());
                        guard.result = Some(res);
                        guard.waker.take()
                    };
                    if let Some(w) = waker {
                        w.wake();
                    }
                }));
                Poll::Pending
            }
            IoFutureState::Running(slot) => {
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(res) = guard.result.take() {
                    return Poll::Ready(res);
                }
                guard.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Asynchronous TCP listener (`std.async.AsyncTcpListener`).
#[derive(Debug)]
pub struct AsyncTcpListener {
    inner: Arc<TcpListener>,
}

impl AsyncTcpListener {
    /// Asynchronously binds a TCP listener to `addr`.
    pub fn bind(addr: &str) -> IoFuture<Result<Self, NetError>> {
        let addr = addr.to_owned();
        IoFuture::new(move || {
            let inner = TcpListener::bind(&addr).map_err(NetError::from)?;
            Ok(Self {
                inner: Arc::new(inner),
            })
        })
    }

    /// Returns the local socket address as a string.
    pub fn local_addr(&self) -> Result<String, NetError> {
        self.inner
            .local_addr()
            .map(|a| a.to_string())
            .map_err(NetError::from)
    }

    /// Asynchronously accepts a new incoming TCP connection without blocking executor workers.
    pub fn accept(&self) -> IoFuture<Result<AsyncTcpStream, NetError>> {
        let listener = Arc::clone(&self.inner);
        IoFuture::new(move || {
            let (stream, _peer) = listener.accept().map_err(NetError::from)?;
            Ok(AsyncTcpStream {
                inner: Arc::new(stream),
            })
        })
    }
}

/// Asynchronous TCP stream (`std.async.AsyncTcpStream`).
#[derive(Debug)]
pub struct AsyncTcpStream {
    inner: Arc<TcpStream>,
}

impl AsyncTcpStream {
    /// Asynchronously connects to a remote TCP server at `addr`.
    pub fn connect(addr: &str) -> IoFuture<Result<Self, NetError>> {
        let addr = addr.to_owned();
        IoFuture::new(move || {
            let inner = TcpStream::connect(&addr).map_err(NetError::from)?;
            Ok(Self {
                inner: Arc::new(inner),
            })
        })
    }

    /// Asynchronously writes all bytes of `data` and returns the byte count written.
    pub fn write_str(&self, data: &str) -> IoFuture<Result<i32, NetError>> {
        let stream = Arc::clone(&self.inner);
        let bytes = data.as_bytes().to_vec();
        IoFuture::new(move || {
            (&*stream).write_all(&bytes).map_err(NetError::from)?;
            Ok(bytes.len() as i32)
        })
    }

    /// Asynchronously reads UTF-8 data until EOF and returns it as a `String`.
    pub fn read_to_string(&self) -> IoFuture<Result<String, NetError>> {
        let stream = Arc::clone(&self.inner);
        IoFuture::new(move || {
            let mut buf = String::new();
            (&*stream)
                .read_to_string(&mut buf)
                .map_err(NetError::from)?;
            Ok(buf)
        })
    }

    /// Shuts down the write half of this TCP connection (signals EOF to the peer).
    pub fn shutdown_write(&self) -> Result<(), NetError> {
        self.inner.shutdown(Shutdown::Write).map_err(NetError::from)
    }

    /// Returns the remote peer address as a string.
    pub fn peer_addr(&self) -> Result<String, NetError> {
        self.inner
            .peer_addr()
            .map(|a| a.to_string())
            .map_err(NetError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn block_on_executes_async_block() {
        let val = block_on(async {
            let a = async { 20 }.await;
            let b = async { 22 }.await;
            a + b
        });
        assert_eq!(val, 42);
    }

    #[test]
    fn worker_threads_at_least_two() {
        assert!(worker_threads() >= 2);
    }

    #[test]
    fn spawn_task_and_join_all_fanout_256_tasks() {
        let results = block_on(async {
            let mut tasks = Vec::with_capacity(256);
            for i in 0..256i32 {
                tasks.push(spawn_task(async move {
                    yield_now().await;
                    i * 3 + 1
                }));
            }
            join_all(tasks).await
        });
        assert_eq!(results.len(), 256);
        for (i, val) in results.into_iter().enumerate() {
            assert_eq!(val, (i as i32) * 3 + 1);
        }
    }

    #[test]
    fn join_all_empty_returns_empty() {
        let out: Vec<i32> = block_on(join_all(Vec::new()));
        assert!(out.is_empty());
    }

    #[test]
    fn timer_wheel_sleeps_run_concurrently() {
        let start = Instant::now();
        let out = block_on(async {
            let mut tasks = Vec::new();
            for i in 0..5i32 {
                tasks.push(spawn_task(async move {
                    sleep_ms(30).await;
                    i
                }));
            }
            join_all(tasks).await
        });
        let elapsed = start.elapsed();
        assert_eq!(out, vec![0, 1, 2, 3, 4]);
        // 5 sequential 30ms sleeps would take >= 150ms; concurrent timer wheel finishes far sooner.
        assert!(
            elapsed < Duration::from_millis(120),
            "5 concurrent 30ms sleeps took too long: {elapsed:?}"
        );
    }

    #[test]
    fn yield_now_interleaves_tasks() {
        let counter = Arc::new(AtomicUsize::new(0));
        let total = block_on(async {
            let mut tasks = Vec::new();
            for _ in 0..16 {
                let c = Arc::clone(&counter);
                tasks.push(spawn_task(async move {
                    for _ in 0..10 {
                        c.fetch_add(1, Ordering::Relaxed);
                        yield_now().await;
                    }
                    10usize
                }));
            }
            join_all(tasks).await.into_iter().sum::<usize>()
        });
        assert_eq!(total, 160);
        assert_eq!(counter.load(Ordering::Relaxed), 160);
    }

    #[test]
    fn timeout_ms_success_and_expiry() {
        block_on(async {
            let ok_res = timeout_ms(200, async {
                sleep_ms(10).await;
                77i32
            })
            .await;
            assert_eq!(ok_res.unwrap(), 77);

            let err_res = timeout_ms(25, async {
                sleep_ms(300).await;
                99i32
            })
            .await;
            let err = err_res.unwrap_err();
            assert_eq!(err.message, "timed out");
        });
    }

    #[test]
    fn async_channel_wakes_receiver_and_closes_cleanly() {
        let sum = block_on(async {
            let (tx, rx) = async_channel::<i32>();
            assert_eq!(rx.try_recv(), None);

            let tx2 = tx.clone_sender();
            let producer = spawn_task(async move {
                sleep_ms(15).await;
                tx2.send(10).await.unwrap();
                yield_now().await;
                tx2.try_send(20).unwrap();
                sleep_ms(10).await;
                tx2.send(12).await.unwrap();
            });

            drop(tx);

            let mut acc = 0;
            while let Ok(v) = rx.recv().await {
                acc += v;
            }
            producer.await;
            acc
        });
        assert_eq!(sum, 42);
    }

    #[test]
    fn async_channel_send_fails_when_receiver_dropped() {
        block_on(async {
            let (tx, rx) = async_channel::<i32>();
            drop(rx);
            assert!(tx.send(1).await.is_err());
            assert!(tx.try_send(2).is_err());
        });
    }

    #[test]
    fn async_channel_explicit_close_wakes_waiting_receiver() {
        block_on(async {
            let (tx, rx) = async_channel::<i32>();
            let tx2 = tx.clone_sender();
            let closer = spawn_task(async move {
                sleep_ms(10).await;
                tx2.close();
            });
            assert!(rx.recv().await.is_err());
            assert!(tx.send(5).await.is_err());
            closer.await;
        });
    }

    #[test]
    fn async_tcp_loopback_echo() {
        let echoed = block_on(async {
            let listener = AsyncTcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = spawn_task(async move {
                let stream = listener.accept().await.unwrap();
                let msg = stream.read_to_string().await.unwrap();
                let written = stream.write_str(&format!("echo:{msg}")).await.unwrap();
                assert_eq!(written as usize, msg.len() + 5);
                stream.shutdown_write().unwrap();
                msg
            });

            let client = AsyncTcpStream::connect(&addr).await.unwrap();
            assert!(!client.peer_addr().unwrap().is_empty());
            let sent = client.write_str("hello-async-tcp").await.unwrap();
            assert_eq!(sent, 15);
            client.shutdown_write().unwrap();
            let reply = client.read_to_string().await.unwrap();

            let server_seen = server.await;
            assert_eq!(server_seen, "hello-async-tcp");
            reply
        });
        assert_eq!(echoed, "echo:hello-async-tcp");
    }

    #[test]
    fn async_tcp_many_concurrent_connections() {
        let replies = block_on(async {
            let listener = AsyncTcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = spawn_task(async move {
                let mut handlers = Vec::new();
                for _ in 0..8 {
                    let stream = listener.accept().await.unwrap();
                    handlers.push(spawn_task(async move {
                        let msg = stream.read_to_string().await.unwrap();
                        stream.write_str(&format!("ok:{msg}")).await.unwrap();
                        stream.shutdown_write().unwrap();
                    }));
                }
                join_all(handlers).await;
            });

            let mut clients = Vec::new();
            for i in 0..8 {
                let a = addr.clone();
                clients.push(spawn_task(async move {
                    let stream = AsyncTcpStream::connect(&a).await.unwrap();
                    stream.write_str(&format!("c{i}")).await.unwrap();
                    stream.shutdown_write().unwrap();
                    stream.read_to_string().await.unwrap()
                }));
            }
            let out = join_all(clients).await;
            server.await;
            out
        });

        assert_eq!(replies.len(), 8);
        for (i, r) in replies.into_iter().enumerate() {
            assert_eq!(r, format!("ok:c{i}"));
        }
    }
}
