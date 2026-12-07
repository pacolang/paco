use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::join::{self, JoinHandle};
use crate::scheduler::Runtime;

const IDLE_TIMEOUT: Duration = Duration::from_secs(5);

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    jobs: Mutex<std::collections::VecDeque<Job>>,
    signal: (Mutex<()>, std::sync::Condvar),
    idle: AtomicUsize,
    threads: AtomicUsize,
}

pub struct BlockingPool {
    pool: Arc<Pool>,
}

impl Default for BlockingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockingPool {
    pub fn new() -> Self {
        Self {
            pool: Arc::new(Pool {
                jobs: Mutex::new(std::collections::VecDeque::new()),
                signal: (Mutex::new(()), std::sync::Condvar::new()),
                idle: AtomicUsize::new(0),
                threads: AtomicUsize::new(0),
            }),
        }
    }

    pub fn spawn<T, F>(&self, runtime: &Runtime, f: F) -> JoinHandle<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let slot = join::new_slot();
        let body_slot = slot.clone();
        self.submit(Box::new(move || {
            let result = crate::locals::run_with(&mut crate::locals::Locals::new(), || join::run_body(f));
            join::complete(&body_slot, result);
        }));
        JoinHandle::from_parts(slot, runtime.shared().clone())
    }

    fn submit(&self, job: Job) {
        self.pool.jobs.lock().expect("blocking job queue lock is never held across a panic").push_back(job);
        if self.pool.idle.load(Ordering::Acquire) == 0 {
            self.spawn_worker();
        }
        let (lock, cv) = &self.pool.signal;
        let _guard = lock.lock().expect("blocking signal lock is never held across a panic");
        cv.notify_one();
    }

    fn spawn_worker(&self) {
        self.pool.threads.fetch_add(1, Ordering::AcqRel);
        let pool = self.pool.clone();
        std::thread::spawn(move || worker_loop(pool));
    }
}

fn worker_loop(pool: Arc<Pool>) {
    loop {
        let job = pool.jobs.lock().expect("blocking job queue lock is never held across a panic").pop_front();
        match job {
            Some(job) => job(),
            None => {
                pool.idle.fetch_add(1, Ordering::AcqRel);
                let (lock, cv) = &pool.signal;
                let guard = lock.lock().expect("blocking signal lock is never held across a panic");
                if !pool.jobs.lock().expect("blocking job queue lock is never held across a panic").is_empty() {
                    pool.idle.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let (_guard, timeout) =
                    cv.wait_timeout(guard, IDLE_TIMEOUT).expect("blocking signal lock is never held across a panic");
                pool.idle.fetch_sub(1, Ordering::AcqRel);
                if timeout.timed_out()
                    && pool.jobs.lock().expect("blocking job queue lock is never held across a panic").is_empty()
                {
                    pool.threads.fetch_sub(1, Ordering::AcqRel);
                    return;
                }
            }
        }
    }
}
