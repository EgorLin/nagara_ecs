use std::any::TypeId;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::storage::{
    BLOCKS_PER_SEGMENT, CHUNK_SHIFT, SEGMENT_SHIFT, SLOTS_PER_SEGMENT,
};
use crate::world::entities::Segment;
use crate::{Entity, World, WorldId};

use super::data::{QueryData, RunData, RunMeta};
use super::filter::QueryFilter;

enum WorldAccess<'a, 'w> {
    Read(&'w World),
    Write {
        ptr: *mut World,
        _marker: PhantomData<&'w mut World>,
    },
    ParallelWrite {
        world: &'w World,
        marks: &'a mut Vec<usize>,
    },
}

impl<'a, 'w> WorldAccess<'a, 'w> {
    #[inline(always)]
    fn read(&self) -> &'w World {
        match self {
            WorldAccess::Read(world) | WorldAccess::ParallelWrite { world, .. } => world,
            // SAFETY: the query iterator holds exclusive access for `'w`; this
            // shared view is only used while no mutable fetch is alive.
            WorldAccess::Write { ptr, .. } => unsafe { &**ptr },
        }
    }

    #[inline(always)]
    fn is_read(&self) -> bool {
        matches!(self, WorldAccess::Read(_))
    }

    #[inline(always)]
    fn record_changed_block<Q: QueryData>(&mut self, state: &Q::State, base_slot: usize) {
        match self {
            WorldAccess::Write { ptr, .. } => {
                // SAFETY: the iterator holds exclusive world access for `'w`.
                // The mark touches only the tracking ring, which is disjoint
                // from the component pages held by the live fetch.
                let world = unsafe { &mut **ptr };
                Q::mark_changed_block(state, world, base_slot);
            }
            WorldAccess::ParallelWrite { marks, .. } => marks.push(base_slot),
            WorldAccess::Read(_) => {}
        }
    }
}

#[cfg(test)]
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct QueryStats {
    pub(crate) chunks_visited: usize,
    pub(crate) blocks_visited: usize,
    pub(crate) blocks_skipped: usize,
    pub(crate) runs_visited: usize,
    pub(crate) entities_yielded: usize,
}

struct LoadedSegment {
    segment_raw: *const Segment,
}

impl LoadedSegment {
    fn empty() -> Self {
        Self {
            segment_raw: std::ptr::null(),
        }
    }

    fn load(&mut self, segment: &Segment) {
        self.segment_raw = segment as *const Segment;
    }

    #[inline]
    fn generations(&self) -> &[AtomicU32; SLOTS_PER_SEGMENT] {
        debug_assert!(!self.segment_raw.is_null(), "segment is not loaded");
        // SAFETY: `Segment` lives at a stable heap address in `World::entity_dir`
        // for the iterator lifetime `'w`.
        unsafe { (*self.segment_raw).generations() }
    }
}

struct QueryInner<'a, 'w, Q: QueryData, F: QueryFilter>
where
    Q: 'w,
    F: 'w,
{
    world_id: WorldId,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    chunk_cursor: usize,
    first_chunk_mask: u64,
    last_chunk_mask: u64,
    columns: Option<Q::Columns<'w>>,
    exhausted: bool,
    tracking_active: bool,
    chunk_index: usize,
    chunk_mask: u64,
    seg_bits: u64,
    segment_index: usize,
    seg_candidate_blocks: u64,
    seg_masks: [u64; BLOCKS_PER_SEGMENT],
    block_index: usize,
    loaded_segment: LoadedSegment,
    #[cfg(test)]
    stats: QueryStats,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> QueryInner<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    fn new(
        world_scope: &WorldAccess<'a, 'w>,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
    ) -> Self {
        let world = world_scope.read();
        let columns = Q::prepare_columns(state, world);
        let exhausted = columns.is_none() || chunks.is_empty();
        let tracking_active = !Q::READ_ONLY && !world_scope.is_read() && world.tracking.is_active();
        QueryInner {
            world_id: world.id(),
            state,
            filter_state,
            chunks,
            chunk_cursor: 0,
            first_chunk_mask,
            last_chunk_mask,
            columns,
            exhausted,
            tracking_active,
            chunk_index: 0,
            chunk_mask: 0,
            seg_bits: 0,
            segment_index: 0,
            seg_candidate_blocks: 0,
            seg_masks: [0; BLOCKS_PER_SEGMENT],
            block_index: BLOCKS_PER_SEGMENT,
            loaded_segment: LoadedSegment::empty(),
            #[cfg(test)]
            stats: QueryStats::default(),
        }
    }

    #[inline]
    fn generation_at(&self, offset: usize) -> u32 {
        #[cfg(test)]
        GENERATION_READS.with(|c| c.set(c.get() + 1));
        self.loaded_segment.generations()[offset].load(Ordering::Acquire)
    }

    #[inline]
    fn entity_at(&self, offset: usize) -> Entity {
        let local_index = ((self.chunk_index << CHUNK_SHIFT)
            | (self.segment_index << SEGMENT_SHIFT)
            | offset) as u32;
        Entity::new_unchecked(self.world_id, local_index, self.generation_at(offset))
    }

    fn block_generations(&self, offset_base: usize) -> &'w [AtomicU32] {
        // SAFETY: `LoadedSegment` points to a `Segment` in `World::entity_dir`
        // that remains allocated and unmoved for `'w`.
        let gens = unsafe { (*self.loaded_segment.segment_raw).generations() };
        &gens[offset_base..offset_base + 64]
    }

    #[inline(never)]
    fn load_next_segment(
        &mut self,
        world_scope: &WorldAccess<'a, 'w>,
        fetch_out: &mut Option<Q::Fetch<'w>>,
    ) -> bool {
        let Some(cols) = self.columns.as_ref() else {
            self.exhausted = true;
            return false;
        };
        let world = world_scope.read();
        loop {
            while self.seg_bits == 0 {
                if self.chunk_cursor >= self.chunks.len() {
                    self.exhausted = true;
                    *fetch_out = None;
                    return false;
                }
                let pos = self.chunk_cursor;
                let chunk = self.chunks[pos];
                self.chunk_cursor = pos + 1;
                #[cfg(test)]
                {
                    self.stats.chunks_visited += 1;
                }
                let mut chunk_mask = world.entity_dir.chunk_alive_not_empty(chunk)
                    & Q::chunk_not_empty_from_columns(cols, chunk)
                    & F::chunk_mask(self.filter_state, world, chunk);
                if pos == 0 {
                    chunk_mask &= self.first_chunk_mask;
                }
                if pos + 1 == self.chunks.len() {
                    chunk_mask &= self.last_chunk_mask;
                }
                if chunk_mask != 0 {
                    self.chunk_index = chunk;
                    self.chunk_mask = chunk_mask;
                    self.seg_bits = chunk_mask;
                }
            }

            let first_block = self.seg_bits.trailing_zeros() as usize;
            let seg_idx = first_block / BLOCKS_PER_SEGMENT;
            let seg_shift = seg_idx * BLOCKS_PER_SEGMENT;
            let seg_candidate_blocks = (self.chunk_mask >> seg_shift) & 0xF;
            self.seg_bits &= !(0xFu64 << seg_shift);

            let Some(segment) = world.entity_dir.segment_ref(self.chunk_index, seg_idx) else {
                continue;
            };
            let filter_fetch = F::fetch(self.filter_state, world, self.chunk_index, seg_idx);
            let mut req_masks = [u64::MAX; BLOCKS_PER_SEGMENT];
            // SAFETY: for mutable queries, `Query::prepare_data` verified component access
            // disjointness and `WorldAccess::Write` holds `&mut World` for `'w`; at most
            // one segment fetch is alive at a time.
            let Some(fetch) = (unsafe {
                Q::fetch_from_columns(cols, self.chunk_index, seg_idx, &mut req_masks)
            }) else {
                continue;
            };
            let alive_words = segment.alive_words_snapshot();
            let mut any_block = false;
            for b in 0..BLOCKS_PER_SEGMENT {
                if (seg_candidate_blocks & (1 << b)) == 0 {
                    self.seg_masks[b] = 0;
                    continue;
                }
                let m = alive_words[b] & req_masks[b] & F::block_mask(&filter_fetch, b);
                self.seg_masks[b] = m;
                any_block |= m != 0;
            }
            if !any_block {
                #[cfg(test)]
                for b in 0..BLOCKS_PER_SEGMENT {
                    if (seg_candidate_blocks & (1 << b)) != 0 {
                        self.stats.blocks_visited += 1;
                        self.stats.blocks_skipped += 1;
                    }
                }
                continue;
            }
            self.segment_index = seg_idx;
            self.seg_candidate_blocks = seg_candidate_blocks;
            self.loaded_segment.load(segment);
            *fetch_out = Some(fetch);
            self.block_index = 0;
            return true;
        }
    }

    #[inline(never)]
    fn load_next_block(
        &mut self,
        world_scope: &mut WorldAccess<'a, 'w>,
        coalesce: bool,
        fetch_out: &mut Option<Q::Fetch<'w>>,
    ) -> Option<(usize, usize, u64, usize)> {
        if self.exhausted {
            return None;
        }
        loop {
            while self.block_index < BLOCKS_PER_SEGMENT {
                let block = self.block_index;
                self.block_index += 1;
                if (self.seg_candidate_blocks & (1 << block)) == 0 {
                    continue;
                }
                #[cfg(test)]
                {
                    self.stats.blocks_visited += 1;
                }
                let mask = self.seg_masks[block];
                if mask == 0 {
                    #[cfg(test)]
                    {
                        self.stats.blocks_skipped += 1;
                    }
                    continue;
                }
                #[cfg(test)]
                {
                    self.stats.runs_visited += run_count(mask);
                }

                if self.tracking_active {
                    let base_slot = (self.chunk_index << CHUNK_SHIFT)
                        | (self.segment_index << SEGMENT_SHIFT)
                        | (block * 64);
                    world_scope.record_changed_block::<Q>(self.state, base_slot);
                }

                let offset_base = block * 64;
                if mask == u64::MAX {
                    let mut end = offset_base + 64;
                    if coalesce {
                        while self.block_index < BLOCKS_PER_SEGMENT {
                            let nb = self.block_index;
                            if (self.seg_candidate_blocks & (1 << nb)) != 0
                                && self.seg_masks[nb] == u64::MAX
                            {
                                self.block_index += 1;
                                #[cfg(test)]
                                {
                                    self.stats.blocks_visited += 1;
                                    self.stats.runs_visited += 1;
                                }
                                if self.tracking_active {
                                    let base_slot = (self.chunk_index << CHUNK_SHIFT)
                                        | (self.segment_index << SEGMENT_SHIFT)
                                        | (nb * 64);
                                    world_scope.record_changed_block::<Q>(self.state, base_slot);
                                }
                                end += 64;
                            } else {
                                break;
                            }
                        }
                    }
                    return Some((offset_base, end, 0, offset_base));
                }
                return Some((0, 0, mask, offset_base));
            }

            if !self.load_next_segment(world_scope, fetch_out) {
                return None;
            }
        }
    }
}

/// Per-entity query iterator returned by [`Query::iter`](crate::Query::iter) and [`Query::iter_mut`](crate::Query::iter_mut).
pub struct QueryIter<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    run_cursor: usize,
    run_end: usize,
    fetch: Option<Q::Fetch<'w>>,
    mask: u64,
    offset_base: usize,
    inner: QueryInner<'a, 'w, Q, F>,
    world: WorldAccess<'a, 'w>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> QueryIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self::new_parallel_read(world, state, filter_state, chunks, u64::MAX, u64::MAX)
    }

    pub(super) fn new_parallel_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
    ) -> Self {
        let world_access = WorldAccess::Read(world);
        let inner = QueryInner::new(
            &world_access,
            state,
            filter_state,
            chunks,
            first_chunk_mask,
            last_chunk_mask,
        );
        QueryIter {
            run_cursor: 0,
            run_end: 0,
            fetch: None,
            mask: 0,
            offset_base: 0,
            inner,
            world: world_access,
        }
    }

    pub(super) fn new_mut(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        let ptr = world as *mut World;
        let world_access = WorldAccess::Write {
            ptr,
            _marker: PhantomData,
        };
        let inner = QueryInner::new(&world_access, state, filter_state, chunks, u64::MAX, u64::MAX);
        QueryIter {
            run_cursor: 0,
            run_end: 0,
            fetch: None,
            mask: 0,
            offset_base: 0,
            inner,
            world: world_access,
        }
    }

    /// # Safety
    ///
    /// Caller must hold exclusive `&mut World` access across all parallel shards,
    /// `(chunk, segment)` pairs covered by `(chunks, first_chunk_mask, last_chunk_mask)`
    /// must be disjoint from every other concurrent shard, component access
    /// disjointness must already be verified, yielded items must not escape the
    /// parallel scope, and `marks` must be flushed to `World` after all shards join.
    pub(super) unsafe fn new_parallel_mut(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
        marks: &'a mut Vec<usize>,
    ) -> Self {
        let world_access = WorldAccess::ParallelWrite { world, marks };
        let inner = QueryInner::new(
            &world_access,
            state,
            filter_state,
            chunks,
            first_chunk_mask,
            last_chunk_mask,
        );
        QueryIter {
            run_cursor: 0,
            run_end: 0,
            fetch: None,
            mask: 0,
            offset_base: 0,
            inner,
            world: world_access,
        }
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> QueryStats {
        self.inner.stats
    }

    #[inline(always)]
    fn item_at(&self, offset: usize) -> Q::Item<'w> {
        debug_assert!(
            offset < SLOTS_PER_SEGMENT,
            "query offset {offset} exceeds SLOTS_PER_SEGMENT"
        );
        let entity = if Q::NEEDS_ENTITY {
            self.inner.entity_at(offset)
        } else {
            Entity::new_unchecked(self.inner.world_id, 0, 0)
        };
        debug_assert!(self.fetch.is_some(), "item_at requires a loaded segment fetch");
        // SAFETY: callers invoke `item_at` only after loading `self.fetch`.
        let fetch = unsafe { self.fetch.as_ref().unwrap_unchecked() };
        Q::item(fetch, entity, offset)
    }

    #[cold]
    #[inline(never)]
    fn next_offset_slow(&mut self) -> usize {
        loop {
            if self.mask != 0 {
                let bit = self.mask.trailing_zeros() as usize;
                self.mask &= self.mask - 1;
                return self.offset_base + bit;
            }
            let Some((run_cursor, run_end, mask, offset_base)) =
                self.inner
                    .load_next_block(&mut self.world, true, &mut self.fetch)
            else {
                return usize::MAX;
            };
            if run_cursor < run_end {
                self.run_cursor = run_cursor + 1;
                self.run_end = run_end;
                self.mask = 0;
                self.offset_base = offset_base;
                return run_cursor;
            }
            self.run_cursor = 0;
            self.run_end = 0;
            self.mask = mask;
            self.offset_base = offset_base;
        }
    }
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> Iterator for QueryIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    type Item = Q::Item<'w>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        let rc = self.run_cursor;
        let offset = if rc < self.run_end {
            self.run_cursor = rc + 1;
            rc
        } else {
            let slow = self.next_offset_slow();
            if slow == usize::MAX {
                return None;
            }
            slow
        };
        #[cfg(test)]
        {
            self.inner.stats.entities_yielded += 1;
        }
        Some(self.item_at(offset))
    }

    #[inline]
    fn fold<B, Func>(mut self, mut accum: B, mut f: Func) -> B
    where
        Self: Sized,
        Func: FnMut(B, Self::Item) -> B,
    {
        loop {
            if self.run_cursor < self.run_end {
                let start = self.run_cursor;
                let end = self.run_end;
                self.run_cursor = end;
                #[cfg(test)]
                {
                    self.inner.stats.entities_yielded += end - start;
                }
                // SAFETY: `self.run_cursor < self.run_end` only holds after
                // `load_next_block` loaded `self.fetch` for this segment.
                let fetch = unsafe { self.fetch.as_ref().unwrap_unchecked() };
                if Q::NEEDS_ENTITY {
                    for offset in start..end {
                        let entity = self.inner.entity_at(offset);
                        let item = Q::item(fetch, entity, offset);
                        accum = f(accum, item);
                    }
                } else {
                    let dummy = Entity::new_unchecked(self.inner.world_id, 0, 0);
                    for offset in start..end {
                        let item = Q::item(fetch, dummy, offset);
                        accum = f(accum, item);
                    }
                }
            } else if self.mask != 0 {
                let mut mask = self.mask;
                let offset_base = self.offset_base;
                self.mask = 0;
                #[cfg(test)]
                {
                    self.inner.stats.entities_yielded += mask.count_ones() as usize;
                }
                // SAFETY: `self.mask != 0` only holds after
                // `load_next_block` loaded `self.fetch` for this segment.
                let fetch = unsafe { self.fetch.as_ref().unwrap_unchecked() };
                if Q::NEEDS_ENTITY {
                    while mask != 0 {
                        let bit = mask.trailing_zeros() as usize;
                        mask &= mask - 1;
                        let offset = offset_base + bit;
                        let entity = self.inner.entity_at(offset);
                        let item = Q::item(fetch, entity, offset);
                        accum = f(accum, item);
                    }
                } else {
                    let dummy = Entity::new_unchecked(self.inner.world_id, 0, 0);
                    while mask != 0 {
                        let bit = mask.trailing_zeros() as usize;
                        mask &= mask - 1;
                        let item = Q::item(fetch, dummy, offset_base + bit);
                        accum = f(accum, item);
                    }
                }
            } else if let Some((run_cursor, run_end, mask, offset_base)) =
                self.inner
                    .load_next_block(&mut self.world, true, &mut self.fetch)
            {
                self.run_cursor = run_cursor;
                self.run_end = run_end;
                self.mask = mask;
                self.offset_base = offset_base;
            } else {
                return accum;
            }
        }
    }
}

/// Contiguous-run iterator returned by [`Query::dense`](crate::Query::dense) and [`Query::dense_mut`](crate::Query::dense_mut).
pub struct DenseIter<'a, 'w, Q: RunData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    world: WorldAccess<'a, 'w>,
    world_id: WorldId,
    state: &'a Q::State,
    filter_state: &'a F::State,
    chunks: &'a [usize],
    chunk_cursor: usize,
    first_chunk_mask: u64,
    last_chunk_mask: u64,
    columns: Option<Q::DenseColumn<'w>>,
    exhausted: bool,
    tracking_active: bool,
    chunk_index: usize,
    chunk_mask: u64,
    seg_bits: u64,
    seg_index: usize,
    seg_fetch: Option<Q::DenseFetch<'w>>,
    seg_gens: Option<&'w [AtomicU32]>,
    seg_masks: [u64; BLOCKS_PER_SEGMENT],
    block_idx: usize,
    cur_mask: u64,
    cur_block: usize,
}

impl<'a, 'w, Q: RunData, F: QueryFilter> DenseIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self::new_parallel_read(world, state, filter_state, chunks, u64::MAX, u64::MAX)
    }

    pub(super) fn new_parallel_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
    ) -> Self {
        let columns = Q::prepare_dense(state, world);
        let exhausted = columns.is_none() || chunks.is_empty();
        DenseIter {
            world: WorldAccess::Read(world),
            world_id: world.id(),
            state,
            filter_state,
            chunks,
            chunk_cursor: 0,
            first_chunk_mask,
            last_chunk_mask,
            columns,
            exhausted,
            tracking_active: false,
            chunk_index: 0,
            chunk_mask: 0,
            seg_bits: 0,
            seg_index: 0,
            seg_fetch: None,
            seg_gens: None,
            seg_masks: [0; BLOCKS_PER_SEGMENT],
            block_idx: BLOCKS_PER_SEGMENT,
            cur_mask: 0,
            cur_block: 0,
        }
    }

    pub(super) fn new_mut(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        let world_id = world.id();
        let tracking_active = !Q::READ_ONLY && world.tracking.is_active();
        let ptr = world as *mut World;
        let world_access = WorldAccess::Write {
            ptr,
            _marker: PhantomData,
        };
        let columns = Q::prepare_dense(state, world_access.read());
        let exhausted = columns.is_none() || chunks.is_empty();
        DenseIter {
            world: world_access,
            world_id,
            state,
            filter_state,
            chunks,
            chunk_cursor: 0,
            first_chunk_mask: u64::MAX,
            last_chunk_mask: u64::MAX,
            columns,
            exhausted,
            tracking_active,
            chunk_index: 0,
            chunk_mask: 0,
            seg_bits: 0,
            seg_index: 0,
            seg_fetch: None,
            seg_gens: None,
            seg_masks: [0; BLOCKS_PER_SEGMENT],
            block_idx: BLOCKS_PER_SEGMENT,
            cur_mask: 0,
            cur_block: 0,
        }
    }

    /// # Safety
    ///
    /// Caller must hold exclusive `&mut World` access across all parallel shards,
    /// `(chunk, segment)` pairs covered by `(chunks, first_chunk_mask, last_chunk_mask)`
    /// must be disjoint from every other concurrent shard, component access
    /// disjointness must already be verified, yielded runs must not escape the
    /// parallel scope, and `marks` must be flushed to `World` after all shards join.
    pub(super) unsafe fn new_parallel_mut(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
        marks: &'a mut Vec<usize>,
    ) -> Self {
        let world_id = world.id();
        let tracking_active = !Q::READ_ONLY && world.tracking.is_active();
        let world_access = WorldAccess::ParallelWrite { world, marks };
        let columns = Q::prepare_dense(state, world_access.read());
        let exhausted = columns.is_none() || chunks.is_empty();
        DenseIter {
            world: world_access,
            world_id,
            state,
            filter_state,
            chunks,
            chunk_cursor: 0,
            first_chunk_mask,
            last_chunk_mask,
            columns,
            exhausted,
            tracking_active,
            chunk_index: 0,
            chunk_mask: 0,
            seg_bits: 0,
            seg_index: 0,
            seg_fetch: None,
            seg_gens: None,
            seg_masks: [0; BLOCKS_PER_SEGMENT],
            block_idx: BLOCKS_PER_SEGMENT,
            cur_mask: 0,
            cur_block: 0,
        }
    }

    #[inline(never)]
    fn load_next_segment(&mut self) -> bool {
        let Some(cols) = self.columns.as_ref() else {
            self.exhausted = true;
            return false;
        };
        let world = self.world.read();
        loop {
            while self.seg_bits == 0 {
                if self.chunk_cursor >= self.chunks.len() {
                    self.exhausted = true;
                    return false;
                }
                let pos = self.chunk_cursor;
                let chunk = self.chunks[pos];
                self.chunk_cursor = pos + 1;
                let mut chunk_mask = world.entity_dir.chunk_alive_not_empty(chunk)
                    & Q::dense_chunk_not_empty(cols, chunk)
                    & F::chunk_mask(self.filter_state, world, chunk);
                if pos == 0 {
                    chunk_mask &= self.first_chunk_mask;
                }
                if pos + 1 == self.chunks.len() {
                    chunk_mask &= self.last_chunk_mask;
                }
                if chunk_mask != 0 {
                    self.chunk_index = chunk;
                    self.chunk_mask = chunk_mask;
                    self.seg_bits = chunk_mask;
                }
            }

            let first_block = self.seg_bits.trailing_zeros() as usize;
            let seg_idx = first_block / BLOCKS_PER_SEGMENT;
            let seg_shift = seg_idx * BLOCKS_PER_SEGMENT;
            let seg_candidate_blocks = (self.chunk_mask >> seg_shift) & 0xF;
            self.seg_bits &= !(0xFu64 << seg_shift);

            let Some(segment) = world.entity_dir.segment_ref(self.chunk_index, seg_idx) else {
                continue;
            };
            let filter_fetch = F::fetch(self.filter_state, world, self.chunk_index, seg_idx);
            let alive_words = segment.alive_words_snapshot();
            // SAFETY: for mutable queries, `Query::prepare_data` verified component access
            // disjointness and `WorldAccess::Write` holds `&mut World` for `'w`; at most
            // one segment fetch is alive at a time.
            let Some(fetch) = (unsafe { Q::fetch_dense_from(cols, self.chunk_index, seg_idx) })
            else {
                continue;
            };
            let gens = &segment.generations()[..];

            let mut any_block = false;
            for (b, &alive) in alive_words.iter().enumerate() {
                if (seg_candidate_blocks & (1 << b)) == 0 {
                    self.seg_masks[b] = 0;
                    continue;
                }
                let m = alive
                    & Q::dense_required_word(&fetch, b)
                    & F::block_mask(&filter_fetch, b);
                self.seg_masks[b] = m;
                any_block |= m != 0;
            }
            if !any_block {
                continue;
            }
            self.seg_index = seg_idx;
            self.seg_fetch = Some(fetch);
            self.seg_gens = Some(gens);
            self.block_idx = 0;
            return true;
        }
    }

    #[inline(never)]
    fn load_next_block(&mut self) -> bool {
        if self.exhausted {
            return false;
        }
        loop {
            while self.block_idx < BLOCKS_PER_SEGMENT {
                let b = self.block_idx;
                self.block_idx += 1;
                let mask = self.seg_masks[b];
                if mask != 0 {
                    if self.tracking_active {
                        let base_slot = (self.chunk_index << CHUNK_SHIFT)
                            | (self.seg_index << SEGMENT_SHIFT)
                            | (b * 64);
                        self.world.record_changed_block::<Q>(self.state, base_slot);
                    }
                    self.cur_block = b;
                    self.cur_mask = mask;
                    return true;
                }
            }
            if !self.load_next_segment() {
                return false;
            }
        }
    }
}

impl<'a, 'w, Q: RunData, F: QueryFilter> Iterator for DenseIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    type Item = (RunMeta<'w>, Q::Run<'w>);

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if self.cur_mask == 0 && !self.load_next_block() {
            return None;
        }
        // SAFETY: `self.cur_mask != 0` only holds after `load_next_block` loaded `seg_fetch` and `seg_gens`.
        let fetch = unsafe { self.seg_fetch.as_ref().unwrap_unchecked() };
        let gens = unsafe { self.seg_gens.unwrap_unchecked() };
        let seg_base = (self.chunk_index << CHUNK_SHIFT) | (self.seg_index << SEGMENT_SHIFT);

        if self.cur_mask == u64::MAX {
            self.cur_mask = 0;
            let start_block = self.cur_block;
            let start = start_block * 64;
            let mut len = 64usize;
            while self.block_idx < BLOCKS_PER_SEGMENT && self.seg_masks[self.block_idx] == u64::MAX
            {
                let nb = self.block_idx;
                self.block_idx += 1;
                if self.tracking_active {
                    self.world
                        .record_changed_block::<Q>(self.state, seg_base | (nb * 64));
                }
                len += 64;
            }
            let base_slot = (seg_base | start) as u32;
            // SAFETY: `start..start + len` is a contiguous initialized range in `fetch`,
            // and runs are strictly disjoint.
            let run = unsafe { Q::dense_run(fetch, start, len) };
            return Some((RunMeta::new(self.world_id, base_slot, start, len, gens), run));
        }

        let bit = self.cur_mask.trailing_zeros() as usize;
        let len = (self.cur_mask >> bit).trailing_ones() as usize;
        if bit + len >= 64 {
            self.cur_mask = 0;
        } else {
            self.cur_mask &= !(((1u64 << len) - 1) << bit);
        }
        let start = self.cur_block * 64 + bit;
        let base_slot = (seg_base | start) as u32;
        // SAFETY: `start..start + len` is a contiguous initialized range in `fetch`,
        // and runs are strictly disjoint.
        let run = unsafe { Q::dense_run(fetch, start, len) };
        Some((RunMeta::new(self.world_id, base_slot, start, len, gens), run))
    }
}

/// Block-by-block iterator returned by [`Query::blocks`](crate::Query::blocks) and [`Query::blocks_mut`](crate::Query::blocks_mut).
pub struct BlockIter<'a, 'w, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'w,
    F: 'w,
{
    fetch: Option<Q::Fetch<'w>>,
    inner: QueryInner<'a, 'w, Q, F>,
    world: WorldAccess<'a, 'w>,
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> BlockIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    pub(super) fn new_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        Self::new_parallel_read(world, state, filter_state, chunks, u64::MAX, u64::MAX)
    }

    pub(super) fn new_parallel_read(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
    ) -> Self {
        let world_access = WorldAccess::Read(world);
        let inner = QueryInner::new(
            &world_access,
            state,
            filter_state,
            chunks,
            first_chunk_mask,
            last_chunk_mask,
        );
        BlockIter {
            fetch: None,
            inner,
            world: world_access,
        }
    }

    pub(super) fn new_mut(
        world: &'w mut World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
    ) -> Self {
        let ptr = world as *mut World;
        let world_access = WorldAccess::Write {
            ptr,
            _marker: PhantomData,
        };
        let inner = QueryInner::new(&world_access, state, filter_state, chunks, u64::MAX, u64::MAX);
        BlockIter {
            fetch: None,
            inner,
            world: world_access,
        }
    }

    /// # Safety
    ///
    /// Caller must hold exclusive `&mut World` access across all parallel shards,
    /// `(chunk, segment)` pairs covered by `(chunks, first_chunk_mask, last_chunk_mask)`
    /// must be disjoint from every other concurrent shard, component access
    /// disjointness must already be verified, yielded views must not escape the
    /// parallel scope, and `marks` must be flushed to `World` after all shards join.
    pub(super) unsafe fn new_parallel_mut(
        world: &'w World,
        state: &'a Q::State,
        filter_state: &'a F::State,
        chunks: &'a [usize],
        first_chunk_mask: u64,
        last_chunk_mask: u64,
        marks: &'a mut Vec<usize>,
    ) -> Self {
        let world_access = WorldAccess::ParallelWrite { world, marks };
        let inner = QueryInner::new(
            &world_access,
            state,
            filter_state,
            chunks,
            first_chunk_mask,
            last_chunk_mask,
        );
        BlockIter {
            fetch: None,
            inner,
            world: world_access,
        }
    }
}

impl<'a, 'w, Q: QueryData, F: QueryFilter> Iterator for BlockIter<'a, 'w, Q, F>
where
    Q: 'w,
    F: 'w,
{
    type Item = BlockView<'w, Q, F>;

    fn next(&mut self) -> Option<Self::Item> {
        let (run_cursor, run_end, mask, offset_base) =
            self.inner
                .load_next_block(&mut self.world, false, &mut self.fetch)?;
        let mask = if run_cursor < run_end { u64::MAX } else { mask };
        let block_in_segment = offset_base / 64;
        let block_in_chunk = self.inner.segment_index * BLOCKS_PER_SEGMENT + block_in_segment;
        let base_slot = ((self.inner.chunk_index << CHUNK_SHIFT)
            | (self.inner.segment_index << SEGMENT_SHIFT)
            | offset_base) as u32;
        #[cfg(test)]
        {
            self.inner.stats.entities_yielded += mask.count_ones() as usize;
        }
        let generations = self.inner.block_generations(offset_base);
        let fetch = self.fetch.as_ref().expect("segment fetch loaded").clone();
        Some(BlockView {
            fetch,
            world_id: self.inner.world_id,
            chunk: self.inner.chunk_index as u32,
            block: block_in_chunk as u32,
            base_slot,
            segment: self.inner.segment_index as u32,
            block_in_segment: block_in_segment as u32,
            mask,
            generations,
            _filter: PhantomData,
        })
    }
}

/// A view of one matching 64-slot block.
///
/// It exposes only the block identity, mask, runs, and matching items; raw
/// pages and presence pointers stay internal.
pub struct BlockView<'a, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'a,
{
    fetch: Q::Fetch<'a>,
    world_id: WorldId,
    chunk: u32,
    block: u32,
    base_slot: u32,
    segment: u32,
    block_in_segment: u32,
    mask: u64,
    generations: &'a [AtomicU32],
    _filter: PhantomData<F>,
}

impl<'a, Q: QueryData, F: QueryFilter> BlockView<'a, Q, F>
where
    Q: 'a,
{
    /// Chunk index containing this block.
    pub fn chunk(&self) -> u32 {
        self.chunk
    }

    /// Block index within the chunk, `0..64`.
    pub fn block(&self) -> u32 {
        self.block
    }

    /// Global local-index base slot of this block.
    pub fn base_slot(&self) -> u32 {
        self.base_slot
    }

    /// Matching slots in this block.
    pub fn mask(&self) -> u64 {
        self.mask
    }

    /// Number of matching slots in this block.
    pub fn len(&self) -> u32 {
        self.mask.count_ones()
    }

    /// Returns `true` if this block has no matching slots.
    pub fn is_empty(&self) -> bool {
        self.mask == 0
    }

    /// Whether every slot in the block matches.
    pub fn is_full(&self) -> bool {
        self.mask == u64::MAX
    }

    /// Inclusive runs of matching slot offsets within this block.
    pub fn runs(&self) -> impl Iterator<Item = (u32, u32)> {
        BlockRuns { mask: self.mask }
    }

    /// Visits items in ascending slot order; query data selects mutability.
    pub fn for_each(&mut self, mut f: impl FnMut(Q::Item<'a>)) {
        let mut mask = self.mask;
        while mask != 0 {
            let bit = mask.trailing_zeros();
            mask &= mask - 1;
            f(self.item_at_bit(bit));
        }
    }

    /// Iterates matching items in this block in ascending slot order.
    pub fn iter(&mut self) -> BlockItems<'_, 'a, Q, F> {
        BlockItems {
            view: self,
            mask: self.mask,
        }
    }

    #[inline(always)]
    fn item_at_bit(&self, bit: u32) -> Q::Item<'a> {
        let offset = self.block_in_segment * 64 + bit;
        let local_index = (self.chunk << CHUNK_SHIFT)
            | (self.segment << SEGMENT_SHIFT)
            | offset;
        debug_assert!(bit < 64, "block bit {bit} exceeds a 64-bit block mask");
        // SAFETY: `bit` is a set bit of this block's 64-bit mask and the view's
        // generations slice covers this block's 64 slots.
        let generation = unsafe { self.generations.get_unchecked(bit as usize) }
            .load(Ordering::Acquire);
        let entity = Entity::new_unchecked(self.world_id, local_index, generation);
        Q::item(&self.fetch, entity, offset as usize)
    }
}

/// Item iterator over one [`BlockView`].
pub struct BlockItems<'b, 'a, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'a,
{
    view: &'b BlockView<'a, Q, F>,
    mask: u64,
}

impl<'b, 'a, Q: QueryData, F: QueryFilter> Iterator for BlockItems<'b, 'a, Q, F>
where
    Q: 'a,
{
    type Item = Q::Item<'a>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if self.mask == 0 {
            return None;
        }
        let bit = self.mask.trailing_zeros();
        self.mask &= self.mask - 1;
        Some(self.view.item_at_bit(bit))
    }
}

/// Owning item iterator over one [`BlockView`].
pub struct BlockIntoIter<'a, Q: QueryData, F: QueryFilter = ()>
where
    Q: 'a,
{
    view: BlockView<'a, Q, F>,
    mask: u64,
}

impl<'a, Q: QueryData, F: QueryFilter> Iterator for BlockIntoIter<'a, Q, F>
where
    Q: 'a,
{
    type Item = Q::Item<'a>;

    #[inline(always)]
    fn next(&mut self) -> Option<Self::Item> {
        if self.mask == 0 {
            return None;
        }
        let bit = self.mask.trailing_zeros();
        self.mask &= self.mask - 1;
        Some(self.view.item_at_bit(bit))
    }
}

impl<'a, Q: QueryData, F: QueryFilter> IntoIterator for BlockView<'a, Q, F>
where
    Q: 'a,
{
    type Item = Q::Item<'a>;
    type IntoIter = BlockIntoIter<'a, Q, F>;

    fn into_iter(self) -> Self::IntoIter {
        let mask = self.mask;
        BlockIntoIter { view: self, mask }
    }
}

struct BlockRuns {
    mask: u64,
}

impl Iterator for BlockRuns {
    type Item = (u32, u32);

    fn next(&mut self) -> Option<Self::Item> {
        if self.mask == 0 {
            return None;
        }
        let start = self.mask.trailing_zeros();
        let run_len = (self.mask >> start).trailing_ones();
        let end = start + run_len - 1;
        if run_len == 64 {
            self.mask = 0;
        } else {
            self.mask &= !(((1u64 << run_len) - 1) << start);
        }
        Some((start, end))
    }
}

#[cfg(test)]
thread_local! {
    static GENERATION_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn run_count(mask: u64) -> usize {
    BlockRuns { mask }.count()
}

pub(super) fn check_access(reads: &[TypeId], writes: &[TypeId]) {
    for (index, write) in writes.iter().enumerate() {
        assert!(
            !reads.contains(write),
            "query access conflict: component is both read and written"
        );
        assert!(
            !writes[..index].contains(write),
            "query access conflict: component is written twice"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Component, World, WorldConfig, query};

    #[derive(Debug, Clone, Copy)]
    #[allow(dead_code)]
    struct A(i32);

    impl Component for A {}

    struct Missing;

    impl Component for Missing {}

    fn world_with(capacity: usize) -> World {
        World::builder()
            .config(WorldConfig {
                entity_capacity: capacity,
                base_clusters: 1,
            })
            .types::<(A, Missing)>()
            .build()
    }

    #[test]
    fn page_fetch_options_use_the_pointer_niche() {
        use super::super::data::{MutPageFetch, PageFetch};

        assert_eq!(
            std::mem::size_of::<Option<PageFetch<'static, A>>>(),
            std::mem::size_of::<PageFetch<'static, A>>()
        );
        assert_eq!(
            std::mem::size_of::<Option<MutPageFetch<'static, A>>>(),
            std::mem::size_of::<MutPageFetch<'static, A>>()
        );
    }

    #[test]
    fn absent_component_skips_chunks_without_touching_blocks() {
        let mut world = world_with(8192);
        for _ in 0..512 {
            world.spawn_id(());
        }

        let mut q = query::<()>();
        let mut iter = q.iter::<&Missing>(&world);
        while iter.next().is_some() {}
        let stats = iter.stats();
        assert_eq!(stats.entities_yielded, 0);
        assert_eq!(stats.blocks_visited, 0);
        assert_eq!(stats.chunks_visited, 0);

        let mut full = world_with(8192);
        for _ in 0..8192 {
            full.spawn_id(());
        }
        let mut q = query::<()>();
        let mut iter = q.iter::<&Missing>(&full);
        while iter.next().is_some() {}
        assert_eq!(iter.stats().blocks_visited, 0);
    }

    #[test]
    fn clustered_one_percent_skips_most_blocks() {
        let mut world = world_with(65_536);
        let mut inserted = 0;
        for index in 0..65_536 {
            let entity = world.spawn_id(());
            if index >= 61_440 && index % 100 == 0 {
                world.set(entity, A(index as i32));
                inserted += 1;
            }
        }
        assert!(inserted > 0);

        let mut q = query::<()>();
        let mut iter = q.iter::<&A>(&world);
        while iter.next().is_some() {}
        let stats = iter.stats();
        assert!(stats.entities_yielded > 0);
        assert_eq!(stats.chunks_visited, 1);
        assert!(stats.blocks_visited < 64);
    }

    #[test]
    fn identity_free_reads_skip_the_generation_snapshot() {
        let mut world = world_with(4096);
        let tracked: Vec<_> = (0..128).map(|_| world.spawn_id(())).collect();
        for (slot, &entity) in tracked.iter().enumerate() {
            world.set(entity, A(slot as i32));
        }

        let mut q = query::<()>();
        GENERATION_READS.with(|c| c.set(0));
        let values: Vec<i32> = q.iter::<&A>(&world).map(|a| a.0).collect();
        assert_eq!(values, (0..128).collect::<Vec<_>>());
        assert_eq!(GENERATION_READS.with(|c| c.get()), 0);

        GENERATION_READS.with(|c| c.set(0));
        let ids: Vec<Entity> = q
            .iter::<(Entity, &A)>(&world)
            .map(|(entity, _)| entity)
            .collect();
        assert_eq!(ids, tracked);
        assert_eq!(GENERATION_READS.with(|c| c.get()), tracked.len());
    }

    #[test]
    fn sparse_segment_presence_skips_empty_blocks() {
        let mut world = world_with(4096);
        let tracked: Vec<_> = (0..256).map(|_| world.spawn_id(())).collect();
        world.set(tracked[10], A(10));
        world.set(tracked[200], A(200));

        let mut q = query::<()>();
        let mut iter = q.iter::<&A>(&world);
        let seen: Vec<i32> = iter.by_ref().map(|a| a.0).collect();
        let stats = iter.stats();

        assert_eq!(seen, vec![10, 200]);
        assert_eq!(stats.entities_yielded, 2);
        assert_eq!(stats.blocks_visited, 2);
    }

    #[test]
    fn blocks_and_dense_iterate_in_ascending_slot_order() {
        let mut world = world_with(4096);
        let entities: Vec<_> = (0..130).map(|_| world.spawn_id(())).collect();
        for (idx, &e) in entities.iter().enumerate() {
            world.set(e, A(idx as i32));
        }

        let mut q = query::<()>();
        let mut from_blocks = Vec::new();
        for mut block in q.blocks_mut::<(Entity, &mut A)>(&mut world) {
            block.for_each(|(e, a): (Entity, &mut A)| {
                from_blocks.push((e, a.0));
            });
        }
        assert_eq!(from_blocks.len(), 130);

        let mut from_dense = Vec::new();
        for (meta, run) in q.dense::<&A>(&world) {
            for i in 0..meta.len() {
                from_dense.push((meta.entity(i), run[i].0));
            }
        }
        assert_eq!(from_blocks, from_dense);
    }

    #[test]
    fn filter_with_same_component_as_mut_query_works() {
        let mut world = world_with(8192);
        for idx in 0..4200 {
            let e = world.spawn_id(());
            if idx % 3 == 0 {
                world.set(e, A(idx as i32));
            }
        }

        let mut q = query::<crate::With<A>>();
        for a in q.iter_mut::<&mut A>(&mut world) {
            a.0 += 1;
        }
        for (_, run) in q.dense_mut::<&mut A>(&mut world) {
            for a in run {
                a.0 += 10;
            }
        }

        let sum: i64 = q.iter::<&A>(&world).map(|a| i64::from(a.0)).sum();
        let expected: i64 = (0..4200).filter(|i| i % 3 == 0).map(|i| i + 11).sum();
        assert_eq!(sum, expected);
    }

    #[test]
    fn iter_next_and_fold_match_across_dense_and_sparse_segments() {
        let mut world = world_with(8192);
        // Segment 0: dense (256 slots), Segment 1: sparse (even slots), Segment 16: chunk 1.
        for idx in 0..256 {
            world.spawn_id((A(idx),));
        }
        for idx in 256..512 {
            let e = world.spawn_id(());
            if idx % 2 == 0 {
                world.set(e, A(idx));
            }
        }
        for _ in 512..4096 {
            world.spawn_id(());
        }
        for idx in 4096..4200 {
            world.spawn_id((A(idx as i32),));
        }

        let mut q = query::<()>();
        let next_vals: Vec<i32> = q.iter::<&A>(&world).map(|a| a.0).collect();
        let mut fold_vals = Vec::new();
        q.iter::<&A>(&world).fold((), |_, a| fold_vals.push(a.0));
        assert_eq!(next_vals, fold_vals);

        for a in q.iter_mut::<&mut A>(&mut world) {
            a.0 += 1;
        }
        let after_mut_next: Vec<i32> = q.iter::<&A>(&world).map(|a| a.0).collect();
        let expected: Vec<i32> = next_vals.iter().map(|v| v + 1).collect();
        assert_eq!(after_mut_next, expected);

        for (_, run) in q.dense_mut::<&mut A>(&mut world) {
            for a in run {
                a.0 += 2;
            }
        }
        let after_dense: Vec<i32> = q.iter::<&A>(&world).map(|a| a.0).collect();
        let expected_dense: Vec<i32> = expected.iter().map(|v| v + 2).collect();
        assert_eq!(after_dense, expected_dense);
    }
}
