use std::cell::UnsafeCell;
use std::marker::PhantomData;
use std::panic::AssertUnwindSafe;

use crate::parallel;
use crate::storage::{BLOCKS_PER_SEGMENT, SEGMENTS_PER_CHUNK};
use crate::{QueryData, QueryFilter, RunData, World};

use super::data::RunMeta;
use super::iter::{BlockIter, BlockView, DenseIter, QueryIter};

const DEFAULT_MIN_CHUNKS: usize = 2;
const INLINE_SHARD_SLOTS: usize = 16;

#[derive(Copy, Clone)]
struct ParConfig {
    threads: usize,
    min_chunks: usize,
}

impl ParConfig {
    fn new() -> Self {
        Self {
            threads: parallel::default_thread_count(),
            min_chunks: DEFAULT_MIN_CHUNKS,
        }
    }

    fn effective_shards(self, chunk_count: usize, total_segs: usize) -> usize {
        if chunk_count < self.min_chunks || self.threads <= 1 {
            1
        } else {
            self.threads.min(total_segs).min(parallel::max_threads())
        }
    }
}

fn total_active_segments(world: &World, chunks: &[usize]) -> usize {
    let last = *chunks.last().expect("chunks non-empty");
    let last_alive = world.entity_dir.chunk_alive_not_empty(last);
    let last_segs = if last_alive == 0 {
        SEGMENTS_PER_CHUNK
    } else {
        let highest_bit = 63 - last_alive.leading_zeros() as usize;
        (highest_bit / BLOCKS_PER_SEGMENT) + 1
    };
    (chunks.len() - 1) * SEGMENTS_PER_CHUNK + last_segs
}

fn segment_shard(
    chunks: &[usize],
    shard_index: usize,
    shard_count: usize,
    total_segs: usize,
) -> (&[usize], u64, u64) {
    let base = total_segs / shard_count;
    let rem = total_segs % shard_count;
    let start_seg = shard_index * base + shard_index.min(rem);
    let end_seg = if shard_index + 1 == shard_count {
        chunks.len() * SEGMENTS_PER_CHUNK
    } else {
        start_seg + base + usize::from(shard_index < rem)
    };
    let first_chunk = start_seg / SEGMENTS_PER_CHUNK;
    let first_seg = start_seg % SEGMENTS_PER_CHUNK;
    let last_chunk = (end_seg - 1) / SEGMENTS_PER_CHUNK;
    let last_seg = (end_seg - 1) % SEGMENTS_PER_CHUNK;
    let first_mask = u64::MAX << (first_seg * BLOCKS_PER_SEGMENT);
    let last_mask = u64::MAX >> ((SEGMENTS_PER_CHUNK - 1 - last_seg) * BLOCKS_PER_SEGMENT);
    (&chunks[first_chunk..=last_chunk], first_mask, last_mask)
}

enum ShardSlots<T> {
    Inline {
        len: usize,
        slots: [UnsafeCell<Option<T>>; INLINE_SHARD_SLOTS],
    },
    Heap(Box<[UnsafeCell<Option<T>>]>),
}

// SAFETY: callers guarantee each shard index `0..len` is accessed by at most one
// thread at a time during `run_scoped`.
unsafe impl<T: Send> Sync for ShardSlots<T> {}

impl<T> ShardSlots<T> {
    fn new(len: usize) -> Self {
        if len <= INLINE_SHARD_SLOTS {
            Self::Inline {
                len,
                slots: [const { UnsafeCell::new(None) }; INLINE_SHARD_SLOTS],
            }
        } else {
            let slots = (0..len)
                .map(|_| UnsafeCell::new(None))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            Self::Heap(slots)
        }
    }

    fn new_with(len: usize, mut make: impl FnMut(usize) -> T) -> Self {
        if len <= INLINE_SHARD_SLOTS {
            let slots = [const { UnsafeCell::new(None) }; INLINE_SHARD_SLOTS];
            for (i, cell) in slots.iter().take(len).enumerate() {
                // SAFETY: `self` is uniquely owned here during construction.
                unsafe { *cell.get() = Some(make(i)) };
            }
            Self::Inline { len, slots }
        } else {
            let slots = (0..len)
                .map(|i| UnsafeCell::new(Some(make(i))))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            Self::Heap(slots)
        }
    }

    /// # Safety
    ///
    /// Caller must ensure exclusive access to slot `index`.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get_or_init_mut(&self, index: usize) -> &mut T {
        let cell = match self {
            Self::Inline { slots, .. } => &slots[index],
            Self::Heap(slots) => &slots[index],
        };
        // SAFETY: caller guarantees exclusive access to `cell`.
        let opt = unsafe { &mut *cell.get() };
        opt.as_mut().expect("shard slot initialized")
    }

    /// # Safety
    ///
    /// Caller must ensure exclusive access to slot `index`.
    unsafe fn set(&self, index: usize, value: T) {
        let cell = match self {
            Self::Inline { slots, .. } => &slots[index],
            Self::Heap(slots) => &slots[index],
        };
        // SAFETY: caller guarantees exclusive access to `cell`.
        unsafe { *cell.get() = Some(value) };
    }

    fn for_each_present(self, mut f: impl FnMut(T)) {
        match self {
            Self::Inline { len, slots } => {
                for cell in slots.into_iter().take(len) {
                    if let Some(val) = cell.into_inner() {
                        f(val);
                    }
                }
            }
            Self::Heap(slots) => {
                for cell in Vec::from(slots) {
                    if let Some(val) = cell.into_inner() {
                        f(val);
                    }
                }
            }
        }
    }

    fn reduce_all(self, reduce: impl FnMut(T, T) -> T) -> T {
        match self {
            Self::Inline { len, slots } => {
                let mut iter = slots
                    .into_iter()
                    .take(len)
                    .map(|cell| cell.into_inner().expect("all shards completed"));
                let first = iter.next().expect("shard_count >= 2");
                iter.fold(first, reduce)
            }
            Self::Heap(slots) => {
                let mut iter = Vec::from(slots)
                    .into_iter()
                    .map(|cell| cell.into_inner().expect("all shards completed"));
                let first = iter.next().expect("shard_count >= 2");
                iter.fold(first, reduce)
            }
        }
    }
}

fn flush_marks<Q: QueryData>(
    world: &mut World,
    state: &Q::State,
    mark_slots: Option<ShardSlots<Vec<usize>>>,
) {
    if let Some(slots) = mark_slots {
        slots.for_each_present(|shard_marks| {
            for base_slot in shard_marks {
                Q::mark_changed_block(state, world, base_slot);
            }
        });
    }
}

fn run_read_unit(
    world: &World,
    chunks: &[usize],
    config: ParConfig,
    shard_fn: impl Fn(&[usize], u64, u64, &World) + Sync,
) {
    if chunks.is_empty() {
        return;
    }
    let total_segs = total_active_segments(world, chunks);
    let shard_count = config.effective_shards(chunks.len(), total_segs);
    if shard_count <= 1 {
        shard_fn(chunks, u64::MAX, u64::MAX, world);
        return;
    }
    parallel::run_scoped(shard_count, |idx| {
        let (sub, first_mask, last_mask) = segment_shard(chunks, idx, shard_count, total_segs);
        shard_fn(sub, first_mask, last_mask, world);
    });
}

fn run_read_fold<B: Send>(
    world: &World,
    chunks: &[usize],
    config: ParConfig,
    shard_fn: impl Fn(&[usize], u64, u64, &World) -> B + Sync,
    reduce: impl FnMut(B, B) -> B,
    empty: impl FnOnce() -> B,
) -> B {
    if chunks.is_empty() {
        return empty();
    }
    let total_segs = total_active_segments(world, chunks);
    let shard_count = config.effective_shards(chunks.len(), total_segs);
    if shard_count <= 1 {
        return shard_fn(chunks, u64::MAX, u64::MAX, world);
    }

    let out_slots = ShardSlots::new(shard_count);
    parallel::run_scoped(shard_count, |idx| {
        let (sub, first_mask, last_mask) = segment_shard(chunks, idx, shard_count, total_segs);
        let val = shard_fn(sub, first_mask, last_mask, world);
        // SAFETY: each shard `idx` writes only its own slot.
        unsafe { out_slots.set(idx, val) };
    });

    out_slots.reduce_all(reduce)
}

fn run_mut_unit<Q: QueryData>(
    world: &mut World,
    state: &Q::State,
    chunks: &[usize],
    config: ParConfig,
    shard_fn: impl Fn(&[usize], u64, u64, &World, &mut Vec<usize>) + Sync,
) {
    if chunks.is_empty() {
        return;
    }
    let total_segs = total_active_segments(world, chunks);
    let shard_count = config.effective_shards(chunks.len(), total_segs);
    if shard_count <= 1 {
        let mut marks = Vec::new();
        let res = std::panic::catch_unwind(AssertUnwindSafe(|| {
            shard_fn(chunks, u64::MAX, u64::MAX, world, &mut marks);
        }));
        for base_slot in marks {
            Q::mark_changed_block(state, world, base_slot);
        }
        if let Err(payload) = res {
            std::panic::resume_unwind(payload);
        }
        return;
    }

    let tracking_active = !Q::READ_ONLY && world.tracking.is_active();
    let mark_slots = tracking_active.then(|| ShardSlots::new_with(shard_count, |_| Vec::new()));
    let world_ref: &World = world;

    let run_res = std::panic::catch_unwind(AssertUnwindSafe(|| {
        parallel::run_scoped(shard_count, |idx| {
            let (sub, first_mask, last_mask) = segment_shard(chunks, idx, shard_count, total_segs);
            let mut empty_marks = Vec::new();
            let marks = match &mark_slots {
                // SAFETY: each shard `idx` is executed by at most one thread.
                Some(slots) => unsafe { slots.get_or_init_mut(idx) },
                None => &mut empty_marks,
            };
            shard_fn(sub, first_mask, last_mask, world_ref, marks);
        });
    }));

    flush_marks::<Q>(world, state, mark_slots);

    if let Err(payload) = run_res {
        std::panic::resume_unwind(payload);
    }
}

fn run_mut_fold<Q: QueryData, B: Send>(
    world: &mut World,
    state: &Q::State,
    chunks: &[usize],
    config: ParConfig,
    shard_fn: impl Fn(&[usize], u64, u64, &World, &mut Vec<usize>) -> B + Sync,
    reduce: impl FnMut(B, B) -> B,
    empty: impl FnOnce() -> B,
) -> B {
    if chunks.is_empty() {
        return empty();
    }
    let total_segs = total_active_segments(world, chunks);
    let shard_count = config.effective_shards(chunks.len(), total_segs);
    if shard_count <= 1 {
        let mut marks = Vec::new();
        let res = std::panic::catch_unwind(AssertUnwindSafe(|| {
            shard_fn(chunks, u64::MAX, u64::MAX, world, &mut marks)
        }));
        for base_slot in marks {
            Q::mark_changed_block(state, world, base_slot);
        }
        return match res {
            Ok(val) => val,
            Err(payload) => std::panic::resume_unwind(payload),
        };
    }

    let tracking_active = !Q::READ_ONLY && world.tracking.is_active();
    let mark_slots = tracking_active.then(|| ShardSlots::new_with(shard_count, |_| Vec::new()));
    let out_slots = ShardSlots::new(shard_count);
    let world_ref: &World = world;

    let run_res = std::panic::catch_unwind(AssertUnwindSafe(|| {
        parallel::run_scoped(shard_count, |idx| {
            let (sub, first_mask, last_mask) = segment_shard(chunks, idx, shard_count, total_segs);
            let mut empty_marks = Vec::new();
            let marks = match &mark_slots {
                // SAFETY: each shard `idx` is executed by at most one thread.
                Some(slots) => unsafe { slots.get_or_init_mut(idx) },
                None => &mut empty_marks,
            };
            let val = shard_fn(sub, first_mask, last_mask, world_ref, marks);
            // SAFETY: each shard `idx` writes only its own slot.
            unsafe { out_slots.set(idx, val) };
        });
    }));

    flush_marks::<Q>(world, state, mark_slots);

    if let Err(payload) = run_res {
        std::panic::resume_unwind(payload);
    }

    out_slots.reduce_all(reduce)
}

/// Parallel read-only per-entity handle returned by [`Query::par_iter`](crate::Query::par_iter).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParQueryIter<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> ParQueryIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each matching entity across segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(Q::Item<'item>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            QueryIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
                .for_each(&f);
        });
    }

    /// Executes `f` once per worker shard, passing a sequential [`QueryIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(QueryIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            f(QueryIter::<Q, F>::new_parallel_read(
                world,
                state,
                filter_state,
                sub,
                first,
                last,
            ));
        });
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, Q::Item<'item>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_fold(
            self.world,
            self.chunks,
            self.config,
            |sub, first, last, world| {
                QueryIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
                    .fold(init(), &fold)
            },
            reduce,
            &init,
        )
    }
}

/// Parallel mutable per-entity handle returned by [`Query::par_iter_mut`](crate::Query::par_iter_mut).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParQueryIterMut<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w mut World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> ParQueryIterMut<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each matching entity across disjoint segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(Q::Item<'item>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    QueryIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                iter.for_each(&f);
            },
        );
    }

    /// Executes `f` once per worker shard, passing a sequential [`QueryIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(QueryIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    QueryIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                f(iter);
            },
        );
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, Q::Item<'item>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_fold::<Q, B>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    QueryIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                iter.fold(init(), &fold)
            },
            reduce,
            &init,
        )
    }
}

/// Parallel read-only dense-run handle returned by [`Query::par_dense`](crate::Query::par_dense).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParDenseIter<'a, 'w, Q: RunData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: RunData, F: QueryFilter> ParDenseIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each contiguous run across segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(RunMeta<'item>, Q::Run<'item>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            for (meta, run) in
                DenseIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
            {
                f(meta, run);
            }
        });
    }

    /// Executes `f` once per worker shard, passing a sequential [`DenseIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(DenseIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            f(DenseIter::<Q, F>::new_parallel_read(
                world,
                state,
                filter_state,
                sub,
                first,
                last,
            ));
        });
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, RunMeta<'item>, Q::Run<'item>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_fold(
            self.world,
            self.chunks,
            self.config,
            |sub, first, last, world| {
                DenseIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
                    .fold(init(), |acc, (meta, run)| fold(acc, meta, run))
            },
            reduce,
            &init,
        )
    }
}

/// Parallel mutable dense-run handle returned by [`Query::par_dense_mut`](crate::Query::par_dense_mut).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParDenseIterMut<'a, 'w, Q: RunData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w mut World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: RunData, F: QueryFilter> ParDenseIterMut<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each contiguous run across disjoint segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(RunMeta<'item>, Q::Run<'item>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    DenseIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                for (meta, run) in iter {
                    f(meta, run);
                }
            },
        );
    }

    /// Executes `f` once per worker shard, passing a sequential [`DenseIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(DenseIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    DenseIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                f(iter);
            },
        );
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, RunMeta<'item>, Q::Run<'item>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_fold::<Q, B>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    DenseIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                iter.fold(init(), |acc, (meta, run)| fold(acc, meta, run))
            },
            reduce,
            &init,
        )
    }
}

/// Parallel read-only block handle returned by [`Query::par_blocks`](crate::Query::par_blocks).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParBlockIter<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> ParBlockIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each matching 64-slot block across segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(BlockView<'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            BlockIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
                .for_each(&f);
        });
    }

    /// Executes `f` once per worker shard, passing a sequential [`BlockIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(BlockIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_unit(self.world, self.chunks, self.config, |sub, first, last, world| {
            f(BlockIter::<Q, F>::new_parallel_read(
                world,
                state,
                filter_state,
                sub,
                first,
                last,
            ));
        });
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, BlockView<'item, Q, F>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_read_fold(
            self.world,
            self.chunks,
            self.config,
            |sub, first, last, world| {
                BlockIter::<Q, F>::new_parallel_read(world, state, filter_state, sub, first, last)
                    .fold(init(), &fold)
            },
            reduce,
            &init,
        )
    }
}

/// Parallel mutable block handle returned by [`Query::par_blocks_mut`](crate::Query::par_blocks_mut).
#[must_use = "parallel query handles are lazy until a terminal method is called"]
pub struct ParBlockIterMut<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: &'w mut World,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    config: ParConfig,
    _marker: PhantomData<fn() -> (Q, F)>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> ParBlockIterMut<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self {
            world,
            state,
            filter_state,
            chunks,
            config: ParConfig::new(),
            _marker: PhantomData,
        }
    }

    /// Overrides the maximum number of threads used (`0` or `1` runs sequentially).
    pub fn threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Sets the minimum active chunk count required before spawning parallel work.
    pub fn min_chunks(mut self, min_chunks: usize) -> Self {
        self.config.min_chunks = min_chunks;
        self
    }

    /// Executes `f` for each matching 64-slot block across disjoint segment shards.
    pub fn for_each<Func>(self, f: Func)
    where
        Func: for<'item> Fn(BlockView<'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    BlockIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                iter.for_each(&f);
            },
        );
    }

    /// Executes `f` once per worker shard, passing a sequential [`BlockIter`].
    pub fn for_each_batch<Func>(self, f: Func)
    where
        Func: for<'s, 'item> Fn(BlockIter<'s, 'item, Q, F>) + Sync,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_unit::<Q>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    BlockIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                f(iter);
            },
        );
    }

    /// Folds each shard with `init` + `fold`, then merges shard results in ascending slot order.
    pub fn fold<B, Init, Fold, Reduce>(self, init: Init, fold: Fold, reduce: Reduce) -> B
    where
        B: Send,
        Init: Fn() -> B + Sync,
        Fold: for<'item> Fn(B, BlockView<'item, Q, F>) -> B + Sync,
        Reduce: FnMut(B, B) -> B,
    {
        let state = self.state;
        let filter_state = self.filter_state;
        run_mut_fold::<Q, B>(
            self.world,
            state,
            self.chunks,
            self.config,
            |sub, first, last, world, marks| {
                // SAFETY: `self.world` is exclusively borrowed, `(sub, first, last)` is
                // disjoint across shards, access disjointness was verified, and `marks` is
                // flushed after join.
                let iter = unsafe {
                    BlockIter::<Q, F>::new_parallel_mut(
                        world,
                        state,
                        filter_state,
                        sub,
                        first,
                        last,
                        marks,
                    )
                };
                iter.fold(init(), &fold)
            },
            reduce,
            &init,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::segment_shard;
    use crate::storage::{BLOCKS_PER_SEGMENT, SEGMENTS_PER_CHUNK};

    fn collect_pairs(
        chunks: &[usize],
        shard_count: usize,
        total_segs: usize,
    ) -> Vec<(usize, usize)> {
        let mut pairs = Vec::new();
        for idx in 0..shard_count {
            let (sub, first_mask, last_mask) = segment_shard(chunks, idx, shard_count, total_segs);
            assert!(!sub.is_empty());
            for (pos, &chunk) in sub.iter().enumerate() {
                let mut mask = u64::MAX;
                if pos == 0 {
                    mask &= first_mask;
                }
                if pos + 1 == sub.len() {
                    mask &= last_mask;
                }
                for seg in 0..SEGMENTS_PER_CHUNK {
                    let seg_bits = (mask >> (seg * BLOCKS_PER_SEGMENT)) & 0xF;
                    if seg_bits != 0 {
                        assert_eq!(seg_bits, 0xF, "partial segment mask in chunk {chunk} seg {seg}");
                        pairs.push((chunk, seg));
                    }
                }
            }
        }
        pairs
    }

    #[test]
    fn segment_shard_covers_every_segment_once_with_disjoint_masks() {
        for (chunks, total_segs, shard_count) in [
            (vec![0], 4, 4),
            (vec![0], 16, 8),
            (vec![0, 2, 5], 3 * 16 - 5, 8),
            (vec![1, 3], 20, 3),
        ] {
            let pairs = collect_pairs(&chunks, shard_count, total_segs);
            let mut expected = Vec::new();
            for &chunk in &chunks {
                for seg in 0..SEGMENTS_PER_CHUNK {
                    expected.push((chunk, seg));
                }
            }
            assert_eq!(
                pairs, expected,
                "mismatch for chunks={chunks:?}, total_segs={total_segs}, shards={shard_count}"
            );
        }
    }
}
