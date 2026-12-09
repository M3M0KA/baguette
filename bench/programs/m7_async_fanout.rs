use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

fn compute_task(id: i32) -> i64 {
    let mut acc: i64 = 0;
    let base = id as i64;
    for j in 0..25000 {
        acc += (base * 131 + j as i64) % 997;
    }
    acc
}

struct QueueState {
    jobs: VecDeque<(usize, i32)>,
    closed: bool,
}

fn main() {
    let n_tasks = 1000usize;
    let workers = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .max(2);

    let queue = Arc::new((
        Mutex::new(QueueState {
            jobs: VecDeque::with_capacity(n_tasks),
            closed: false,
        }),
        Condvar::new(),
    ));
    let results = Arc::new(Mutex::new(vec![0_i64; n_tasks]));

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let q = Arc::clone(&queue);
        let res = Arc::clone(&results);
        handles.push(thread::spawn(move || loop {
            let job = {
                let (lock, cv) = &*q;
                let mut state = lock.lock().unwrap();
                while state.jobs.is_empty() && !state.closed {
                    state = cv.wait(state).unwrap();
                }
                state.jobs.pop_front()
            };
            let Some((idx, id)) = job else {
                break;
            };
            let val = compute_task(id);
            res.lock().unwrap()[idx] = val;
        }));
    }

    {
        let (lock, cv) = &*queue;
        let mut state = lock.lock().unwrap();
        for i in 0..n_tasks {
            state.jobs.push_back((i, i as i32));
        }
        state.closed = true;
        cv.notify_all();
    }

    for h in handles {
        h.join().unwrap();
    }

    let total: i64 = results.lock().unwrap().iter().sum();
    println!("{total}");
}
