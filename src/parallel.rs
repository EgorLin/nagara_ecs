use std::any::Any;
use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const DEFAULT_MAX_THREADS: usize = 8;
const MAX_POOL_WORKERS: usize = 64;
const SPIN_ITERS: usize = 64;

thread_local! {
    static IN_WORKER: Cell<bool> = const { Cell::new(false) };
}

static GLOBAL_POOL: OnceLock<WorkerPool> = OnceLock::new();
static DEFAULT_THREADS: OnceLock<usize> = OnceLock::new();

pub(crate) fn default_thread_count() -> usize {
    *DEFAULT_THREADS.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(DEFAULT_MAX_THREADS)
    })
}

pub(crate) const fn max_threads() -> usize {
    MAX_POOL_WORKERS + 1
}

/// Runs `f(0..shard_count)` across the caller and persistent pool workers,
/// returning only after all shards complete.
pub(crate) fn run_scoped<F: Fn(usize) + Sync>(shard_count: usize, f: F) {
    if shard_count == 0 {
        return;
    }
    if shard_count == 1 || IN_WORKER.with(Cell::get) {
        for idx in 0..shard_count {
            f(idx);
        }
        return;
    }

    let worker_count = (shard_count - 1).min(MAX_POOL_WORKERS);
    let pool = GLOBAL_POOL.get_or_init(WorkerPool::new);
    let mut spawned = pool.controller.lock().unwrap_or_else(|e| e.into_inner());
    pool.ensure_workers(&mut spawned, worker_count);

    let ctx = ScopedContext {
        f: &f,
        panic: Mutex::new(None),
    };

    pool.shared.remaining.store(worker_count, Ordering::Release);
    let my_gen = {
        let mut state = pool.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.active_workers = worker_count;
        state.func = run_trampoline::<F>;
        state.ctx = (&ctx as *const ScopedContext<'_, F>).cast();
        state.generation
    };
    pool.shared.work_cv.notify_all();

    let caller_panic = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let _guard = InWorkerGuard::enter();
        f(0);
        // If `shard_count - 1 > MAX_POOL_WORKERS`, run overflow shards on caller.
        for idx in (worker_count + 1)..shard_count {
            f(idx);
        }
    }))
    .err();

    pool.wait_done(my_gen);
    drop(spawned);

    if let Some(payload) = caller_panic {
        std::panic::resume_unwind(payload);
    }
    if let Some(payload) = ctx.panic.into_inner().unwrap_or_else(|e| e.into_inner()) {
        std::panic::resume_unwind(payload);
    }
}

struct InWorkerGuard(bool);

impl InWorkerGuard {
    fn enter() -> Self {
        let prev = IN_WORKER.with(|flag| {
            let prev = flag.get();
            flag.set(true);
            prev
        });
        Self(prev)
    }
}

impl Drop for InWorkerGuard {
    fn drop(&mut self) {
        IN_WORKER.with(|flag| flag.set(self.0));
    }
}

struct ScopedContext<'a, F> {
    f: &'a F,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

unsafe fn run_trampoline<F: Fn(usize) + Sync>(ctx: *const (), idx: usize) {
    // SAFETY: `ctx` points to the live stack `ScopedContext` for the duration of
    // this generation, while the caller blocks in `wait_done`.
    let ctx = unsafe { &*(ctx as *const ScopedContext<'_, F>) };
    if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| (ctx.f)(idx))) {
        let mut slot = ctx.panic.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(payload);
        }
    }
}

unsafe fn noop_trampoline(_ctx: *const (), _idx: usize) {}

struct DispatchState {
    generation: u64,
    active_workers: usize,
    func: unsafe fn(*const (), usize),
    ctx: *const (),
}

// SAFETY: `ctx` is only dereferenced by workers during the active generation
// while the caller blocks on `done_gen == my_gen` and `F: Sync`.
unsafe impl Send for DispatchState {}

struct PoolShared {
    state: Mutex<DispatchState>,
    work_cv: Condvar,
    remaining: AtomicUsize,
    done_lock: Mutex<u64>,
    done_cv: Condvar,
    done_atomic: AtomicU64,
}

struct WorkerPool {
    controller: Mutex<usize>,
    shared: Arc<PoolShared>,
}

impl WorkerPool {
    fn new() -> Self {
        Self {
            controller: Mutex::new(0),
            shared: Arc::new(PoolShared {
                state: Mutex::new(DispatchState {
                    generation: 0,
                    active_workers: 0,
                    func: noop_trampoline,
                    ctx: std::ptr::null(),
                }),
                work_cv: Condvar::new(),
                remaining: AtomicUsize::new(0),
                done_lock: Mutex::new(0),
                done_cv: Condvar::new(),
                done_atomic: AtomicU64::new(0),
            }),
        }
    }

    fn ensure_workers(&self, spawned: &mut usize, needed: usize) {
        let target = needed.min(MAX_POOL_WORKERS);
        if *spawned >= target {
            return;
        }
        let current_gen = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        while *spawned < target {
            let worker_index = *spawned + 1;
            let shared = Arc::clone(&self.shared);
            std::thread::Builder::new()
                .name(format!("nagara-ecs-worker-{worker_index}"))
                .spawn(move || worker_loop(shared, worker_index, current_gen))
                .expect("failed to spawn nagara_ecs worker thread");
            *spawned = worker_index;
        }
    }

    fn wait_done(&self, my_gen: u64) {
        for _ in 0..SPIN_ITERS {
            if self.shared.done_atomic.load(Ordering::Acquire) == my_gen {
                return;
            }
            std::hint::spin_loop();
        }
        let mut done = self
            .shared
            .done_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        while *done != my_gen {
            done = self
                .shared
                .done_cv
                .wait(done)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn worker_loop(shared: Arc<PoolShared>, worker_index: usize, mut last_gen: u64) {
    loop {
        let (my_gen, should_run, func, ctx) = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.generation == last_gen {
                state = shared
                    .work_cv
                    .wait(state)
                    .unwrap_or_else(|e| e.into_inner());
            }
            let my_gen = state.generation;
            let should_run = worker_index <= state.active_workers;
            let func = state.func;
            let ctx = state.ctx;
            last_gen = my_gen;
            (my_gen, should_run, func, ctx)
        };

        if should_run {
            let _guard = InWorkerGuard::enter();
            // SAFETY: `ctx` is valid until `remaining` reaches 0 and `done_atomic`
            // is updated below. `func` catches any panic before returning.
            unsafe { func(ctx, worker_index) };

            if shared.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                let mut done = shared.done_lock.lock().unwrap_or_else(|e| e.into_inner());
                *done = my_gen;
                shared.done_atomic.store(my_gen, Ordering::Release);
                shared.done_cv.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::run_scoped;

    #[test]
    fn run_scoped_visits_every_shard_once() {
        for shard_count in [0usize, 1, 2, 4, 8, 16] {
            let hits: Vec<AtomicUsize> = (0..shard_count).map(|_| AtomicUsize::new(0)).collect();
            run_scoped(shard_count, |idx| {
                hits[idx].fetch_add(1, Ordering::Relaxed);
            });
            for (idx, count) in hits.iter().enumerate() {
                assert_eq!(
                    count.load(Ordering::Relaxed),
                    1,
                    "shard {idx} of {shard_count} visited wrong number of times"
                );
            }
        }
    }

    #[test]
    fn nested_run_scoped_completes_without_deadlock() {
        let sum = AtomicUsize::new(0);
        run_scoped(4, |outer| {
            run_scoped(3, |inner| {
                sum.fetch_add(outer * 10 + inner + 1, Ordering::Relaxed);
            });
        });
        let expected: usize = (0..4)
            .flat_map(|o| (0..3).map(move |i| o * 10 + i + 1))
            .sum();
        assert_eq!(sum.load(Ordering::Relaxed), expected);
    }

    #[test]
    fn panics_in_worker_and_caller_propagate_and_pool_recovers() {
        let worker_panic = std::panic::catch_unwind(|| {
            run_scoped(4, |idx| {
                if idx == 2 {
                    panic!("worker boom");
                }
            });
        });
        assert!(worker_panic.is_err());

        let caller_panic = std::panic::catch_unwind(|| {
            run_scoped(4, |idx| {
                if idx == 0 {
                    panic!("caller boom");
                }
            });
        });
        assert!(caller_panic.is_err());

        let total = AtomicUsize::new(0);
        run_scoped(4, |idx| {
            total.fetch_add(idx + 1, Ordering::Relaxed);
        });
        assert_eq!(total.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn concurrent_external_callers_do_not_deadlock() {
        let total = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..4 {
                let total = Arc::clone(&total);
                s.spawn(move || {
                    for _ in 0..10 {
                        run_scoped(4, |idx| {
                            total.fetch_add(idx + 1, Ordering::Relaxed);
                        });
                    }
                });
            }
        });
        assert_eq!(total.load(Ordering::Relaxed), 4 * 10 * 10);
    }
}
