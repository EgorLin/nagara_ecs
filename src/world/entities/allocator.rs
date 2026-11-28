#![forbid(unsafe_code)]

use std::sync::atomic::Ordering;

use crate::storage::{
    BLOCK_SHIFT, BLOCKS_PER_CHUNK, BLOCKS_PER_SEGMENT, SEGMENT_SHIFT, SEGMENTS_PER_CHUNK,
    SLOTS_PER_CHUNK, SLOTS_PER_SEGMENT, block_index_in_chunk, chunk_index, segment_index_in_chunk,
};
#[cfg(test)]
use crate::storage::{CHUNK_SHIFT, segment_index, slot_index_in_segment};
use crate::{ClusterId, EntityTypeId};

use super::layout::{
    ClusterStore, EntityChunk, EntityDirectory, PRESENT_MASK_WORD_CAP, Segment, SegmentChoice,
    bit_mask, block_bit_in_chunk, first_free_offset, first_free_offset_deferred,
    first_free_offset_from, local_index, present_mask_words, segment_alive_block_mask, word_index,
};

#[inline]
fn present_mask_start(slot: usize, words: usize) -> usize {
    if words == 1 {
        segment_index_in_chunk(slot)
    } else {
        block_index_in_chunk(slot) * words
    }
}

/// Reuse work held back until the active query session ends.
#[derive(Default)]
struct DeferredReuse {
    blocked_segments: Vec<usize>,
    parked_segments: Vec<usize>,
}

pub(crate) struct EntityAllocator {
    clusters: ClusterStore,
    cached_segment: Option<(ClusterId, EntityTypeId, usize)>,
    cached_word_hint: u8,
    live_entity_count: usize,
    last_birth: u64,
    shape_changed: bool,
    present_mask_words: usize,
    deferred: DeferredReuse,
    deferral_active: bool,
}

/// Lock-free start-membership cursor over `EntityDirectory`.
///
impl EntityAllocator {
    pub(crate) fn new(entity_capacity: usize, base_clusters: usize) -> Self {
        EntityAllocator {
            clusters: ClusterStore::new(entity_capacity, base_clusters),
            cached_segment: None,
            cached_word_hint: 0,
            live_entity_count: 0,
            last_birth: 0,
            shape_changed: false,
            present_mask_words: 0,
            deferred: DeferredReuse::default(),
            deferral_active: false,
        }
    }

    pub(crate) fn deferral_active(&self) -> bool {
        self.deferral_active
    }

    pub(crate) fn blocked_free_slots(&self, dir: &EntityDirectory) -> Vec<u32> {
        let mut slots = Vec::new();
        let chunk_count = self.clusters.present_masks.len();
        for chunk_index in 0..chunk_count {
            let Some(chunk) = dir.chunk(chunk_index) else {
                continue;
            };
            for (segment_in_chunk, cell) in chunk.segments.iter().enumerate() {
                let Some(segment) = cell.get() else {
                    continue;
                };
                let segment_index = chunk_index * SEGMENTS_PER_CHUNK + segment_in_chunk;
                for (word_index, word) in segment.blocked_free.iter().enumerate() {
                    let mut bits = word.load(Ordering::Relaxed);
                    while bits != 0 {
                        let bit_index = bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        slots.push(local_index(segment_index, word_index * 64 + bit_index));
                    }
                }
            }
        }
        slots
    }

    pub(crate) fn flush_deferred_reuse(&mut self, dir: &EntityDirectory) {
        if !self.deferral_active {
            return;
        }

        let mut blocked_segments = std::mem::take(&mut self.deferred.blocked_segments);
        for &segment_index in &blocked_segments {
            if let Some(segment) = dir.segment(segment_index) {
                for w in &segment.blocked_free {
                    w.store(0, Ordering::Relaxed);
                }
            }
        }
        blocked_segments.clear();
        self.deferred.blocked_segments = blocked_segments;

        let mut parked_segments = std::mem::take(&mut self.deferred.parked_segments);
        parked_segments.sort_unstable();
        parked_segments.dedup();
        for &segment_index in &parked_segments {
            let chunk_index = segment_index / SEGMENTS_PER_CHUNK;
            let cluster = ClusterId::from_raw(
                dir.chunk(chunk_index).expect("parked chunk exists").cluster,
            );
            self.clusters
                .cluster_mut(cluster.index())
                .free_segments
                .push(segment_index);
        }
        parked_segments.clear();
        self.deferred.parked_segments = parked_segments;

        self.deferral_active = false;
    }

    #[cfg(test)]
    pub(super) fn free_segments(&self, cluster: ClusterId) -> &[usize] {
        &self.clusters.cluster(cluster.index()).free_segments
    }

    #[cfg(test)]
    pub(super) fn deferred_segment_count(&self) -> usize {
        self.deferred.parked_segments.len()
    }

    pub(in crate::world) fn take_shape_changed(&mut self) -> bool {
        let changed = self.shape_changed;
        self.shape_changed = false;
        changed
    }

    pub(super) fn len(&self) -> usize {
        self.live_entity_count
    }

    pub(super) fn is_empty(&self) -> bool {
        self.live_entity_count == 0
    }

    pub(super) fn capacity(&self) -> usize {
        self.clusters.present_masks.len() * SLOTS_PER_CHUNK
    }

    pub(super) fn assigned_slot_count(&self, dir: &EntityDirectory) -> usize {
        dir.assigned_segment_count() * SLOTS_PER_SEGMENT
    }

    pub(super) fn retired_slot_count(&self, dir: &EntityDirectory) -> usize {
        let count = self.clusters.present_masks.len();
        let mut total = 0;
        for chunk_idx in 0..count {
            if let Some(chunk) = dir.chunk(chunk_idx) {
                for cell in &chunk.segments {
                    if let Some(segment) = cell.get() {
                        total += segment
                            .retired
                            .iter()
                            .map(|w| w.load(Ordering::Relaxed).count_ones() as usize)
                            .sum::<usize>();
                    }
                }
            }
        }
        total
    }

    pub(super) fn free_slot_count(&self, dir: &EntityDirectory) -> usize {
        self.assigned_slot_count(dir) - self.live_entity_count - self.retired_slot_count(dir)
    }

    pub(super) fn unassigned_slot_count(&self, dir: &EntityDirectory) -> usize {
        self.capacity() - self.assigned_slot_count(dir)
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn allocated_chunk_count(&self) -> usize {
        self.clusters.present_masks.len()
    }

    pub(crate) fn ensure_present_mask_capacity(&mut self, registered_type_count: usize) {
        let words = present_mask_words(registered_type_count).unwrap_or(PRESENT_MASK_WORD_CAP);
        if words <= self.present_mask_words {
            return;
        }
        let old_words = self.present_mask_words;
        if words > 1 {
            for masks in &mut self.clusters.present_masks {
                let old = std::mem::replace(masks, vec![0; BLOCKS_PER_CHUNK * words]);
                for (block, dst) in masks.chunks_exact_mut(words).enumerate() {
                    if old_words == 1 {
                        // Old segment-wide bits conservatively cover its four blocks.
                        dst[0] = old[block / BLOCKS_PER_SEGMENT];
                    } else if old_words > 1 {
                        let start = block * old_words;
                        dst[..old_words].copy_from_slice(&old[start..start + old_words]);
                    }
                }
            }
        } else {
            for masks in &mut self.clusters.present_masks {
                masks.resize(SEGMENTS_PER_CHUNK, 0);
            }
        }
        self.present_mask_words = words;
    }

    #[inline]
    pub(crate) fn mask_words(&self) -> usize {
        self.present_mask_words
    }

    #[inline]
    pub(crate) fn set_present_component(&mut self, slot: usize, component_id: usize) {
        let word = component_id / 64;
        if word < self.present_mask_words {
            let start = present_mask_start(slot, self.present_mask_words);
            if let Some(masks) = self.clusters.present_masks.get_mut(chunk_index(slot)) {
                masks[start + word] |= 1u64 << (component_id % 64);
            }
        }
    }

    #[inline]
    pub(crate) fn set_present_components(&mut self, slot: usize, ids: &[crate::ComponentId]) {
        if self.present_mask_words == 0 {
            return;
        }
        let start = present_mask_start(slot, self.present_mask_words);
        let Some(masks) = self.clusters.present_masks.get_mut(chunk_index(slot)) else {
            return;
        };
        let mut word0 = 0u64;
        for &id in ids {
            let idx = id.index();
            if idx < 64 {
                word0 |= 1u64 << idx;
            } else {
                let word = idx / 64;
                if word < self.present_mask_words {
                    masks[start + word] |= 1u64 << (idx % 64);
                }
            }
        }
        if word0 != 0 {
            masks[start] |= word0;
        }
    }

    pub(crate) fn set_present_run<I>(&mut self, component_id: usize, slots: I)
    where
        I: IntoIterator<Item = usize>,
    {
        if component_id / 64 >= self.present_mask_words {
            return;
        }
        let shift = if self.present_mask_words == 1 {
            SEGMENT_SHIFT
        } else {
            BLOCK_SHIFT
        };
        let mut last_group = usize::MAX;
        for slot in slots {
            let group = slot >> shift;
            if group != last_group {
                self.set_present_component(slot, component_id);
                last_group = group;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_present_component(&mut self, slot: usize, component_id: usize) {
        let word = component_id / 64;
        if word >= self.present_mask_words {
            return;
        }
        let start = present_mask_start(slot, self.present_mask_words);
        let Some(masks) = self.clusters.present_masks.get_mut(chunk_index(slot)) else {
            return;
        };
        masks[start + word] &= !(1u64 << (component_id % 64));
    }

    #[inline]
    pub(crate) fn present_mask_word0(&self, slot: usize) -> u64 {
        self.clusters
            .present_masks
            .get(chunk_index(slot))
            .map_or(0, |masks| masks[segment_index_in_chunk(slot)])
    }

    pub(crate) fn present_mask_words_for(
        &self,
        slot: usize,
    ) -> impl Iterator<Item = u64> + '_ {
        let words = self.present_mask_words;
        let start = present_mask_start(slot, words);
        let masks = self.clusters.present_masks.get(chunk_index(slot));
        (0..words).map(move |word| masks.map_or(0, |masks| masks[start + word]))
    }

    pub(crate) fn present_mask_words_mut(&mut self, slot: usize) -> &mut [u64] {
        let words = self.present_mask_words;
        let start = present_mask_start(slot, words);
        self.clusters
            .present_masks
            .get_mut(chunk_index(slot))
            .map_or(&mut [], |masks| &mut masks[start..start + words])
    }

    #[cfg(any(debug_assertions, test))]
    pub(crate) fn present_mask_bit(&self, slot: usize, component_id: usize) -> bool {
        let word = component_id / 64;
        if word >= self.present_mask_words {
            return false;
        }
        let start = present_mask_start(slot, self.present_mask_words);
        self.clusters.present_masks.get(chunk_index(slot)).is_some_and(|masks| {
            masks[start + word] & (1u64 << (component_id % 64)) != 0
        })
    }

    pub(crate) fn register_cluster(&mut self) -> ClusterId {
        self.clusters.register_cluster()
    }

    pub(crate) fn cluster_ids(&self) -> impl Iterator<Item = ClusterId> + '_ {
        (0..self.clusters.clusters.len()).map(|index| ClusterId::from_raw(index as u16))
    }

    pub(in crate::world) fn try_allocate_slot(
        &mut self,
        dir: &EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<(u32, u32)> {
        self.try_allocate_slot_inner(dir, cluster, entity_type)
            .map(|(local, generation, _)| (local, generation))
    }

    #[inline]
    fn try_allocate_slot_inner<'a>(
        &mut self,
        dir: &'a EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<(u32, u32, &'a Segment)> {
        if let Some((cached_cluster, cached_type, segment_index)) = self.cached_segment
            && cached_cluster == cluster
            && cached_type == entity_type
        {
            if let Some(allocated) = self.allocate_in_segment(dir, segment_index) {
                return Some(allocated);
            }
        }
        self.try_allocate_slot_slow(dir, cluster, entity_type)
    }

    #[cold]
    fn try_allocate_slot_slow<'a>(
        &mut self,
        dir: &'a EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<(u32, u32, &'a Segment)> {
        assert!(
            self.clusters.contains(cluster),
            "cluster id {} is not registered",
            cluster.raw()
        );
        let choice = self.find_segment_choice(dir, cluster, entity_type)?;
        let segment_index = self.commit_segment_choice(dir, choice, cluster, entity_type);
        self.cached_word_hint = 0;
        Some(
            self.allocate_in_segment(dir, segment_index)
                .expect("committed segment has a free slot"),
        )
    }

    pub(crate) fn try_allocate_slot_run(
        &mut self,
        dir: &EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
        slots: &mut Vec<(u32, u32)>,
        limit: usize,
    ) -> u64 {
        assert!(
            self.clusters.contains(cluster),
            "cluster id {} is not registered",
            cluster.raw()
        );
        let mut shape_transitions = 0;
        while slots.len() < limit {
            let Some(choice) = self.find_segment_choice(dir, cluster, entity_type) else {
                break;
            };
            let segment_index = self.commit_segment_choice(dir, choice, cluster, entity_type);
            let run_start = slots.len();
            while slots.len() < limit {
                let Some((local, generation, _)) = self.allocate_in_segment(dir, segment_index)
                else {
                    break;
                };
                slots.push((local, generation));
                if self.take_shape_changed() {
                    shape_transitions += 1;
                }
            }
            if slots.len() == run_start {
                break;
            }
        }
        shape_transitions
    }

    #[inline]
    fn allocate_in_segment<'a>(
        &mut self,
        dir: &'a EntityDirectory,
        segment_index: usize,
    ) -> Option<(u32, u32, &'a Segment)> {
        let chunk_index = segment_index / SEGMENTS_PER_CHUNK;
        let segment_in_chunk = segment_index % SEGMENTS_PER_CHUNK;
        let skip_blocked = self.deferral_active;
        let birth = self.last_birth + 1;

        let chunk = dir.chunk(chunk_index).expect("committed chunk exists");
        let segment = chunk.segments[segment_in_chunk]
            .get()
            .expect("committed segment exists")
            .as_ref();

        let hint = if matches!(self.cached_segment, Some((_, _, cached)) if cached == segment_index)
        {
            self.cached_word_hint as usize
        } else {
            0
        };
        let offset = if skip_blocked {
            first_free_offset_deferred(segment)?
        } else {
            first_free_offset_from(segment, hint)?
        };
        let w = word_index(offset);
        if matches!(self.cached_segment, Some((_, _, cached)) if cached == segment_index) {
            self.cached_word_hint = w as u8;
        }
        let bit = bit_mask(offset);
        segment.births[offset].store(birth, Ordering::Relaxed);
        let generation = segment.generations[offset].load(Ordering::Relaxed);
        // Single-writer (`&mut EntityAllocator`): plain load + Release store
        // avoids a locked atomic RMW while publishing `births` & `generations`.
        let prev_alive = segment.alive[w].load(Ordering::Relaxed);
        segment.alive[w].store(prev_alive | bit, Ordering::Release);
        self.last_birth = birth;
        dir.set_last_birth(birth);

        let block_bit = block_bit_in_chunk(segment_in_chunk, w);
        let before = chunk.alive_not_empty.load(Ordering::Relaxed);
        let after = before | block_bit;
        if after != before {
            chunk.alive_not_empty.store(after, Ordering::Release);
            if before == 0 {
                self.shape_changed = true;
            }
        }
        self.live_entity_count += 1;

        Some((local_index(segment_index, offset), generation, segment))
    }

    #[cfg(test)]
    pub(in crate::world) fn release_slot(
        &mut self,
        dir: &EntityDirectory,
        local_index: u32,
        deferred: bool,
    ) {
        self.release_slot_inner(dir, local_index, deferred);
    }

    /// Releases a slot whose `chunk` and `segment` were already resolved by the caller.
    #[inline]
    pub(in crate::world) fn release_slot_in(
        &mut self,
        chunk: &EntityChunk,
        segment: &Segment,
        seg_idx: usize,
        segment_in_chunk: usize,
        offset: usize,
        deferred: bool,
    ) {
        self.release_slot_resolved(chunk, segment, seg_idx, segment_in_chunk, offset, deferred);
    }

    #[cfg(test)]
    fn release_slot_inner(
        &mut self,
        dir: &EntityDirectory,
        local_index: u32,
        deferred: bool,
    ) {
        let seg_idx = segment_index(local_index as usize);
        let offset = slot_index_in_segment(local_index as usize);
        let chunk_index = seg_idx / SEGMENTS_PER_CHUNK;
        let segment_in_chunk = segment_index_in_chunk(local_index as usize);

        let chunk = dir
            .chunk(chunk_index)
            .expect("released slot has no allocated chunk");
        let segment = chunk.segments[segment_in_chunk]
            .get()
            .expect("released slot has no assigned segment");
        self.release_slot_resolved(
            chunk,
            segment,
            seg_idx,
            segment_in_chunk,
            offset,
            deferred,
        );
    }

    #[inline]
    fn release_slot_resolved(
        &mut self,
        chunk: &EntityChunk,
        segment: &Segment,
        seg_idx: usize,
        segment_in_chunk: usize,
        offset: usize,
        deferred: bool,
    ) {
        let block_in_segment = word_index(offset);
        let bit = bit_mask(offset);

        // Single-writer (`&mut EntityAllocator`): load + Release/Relaxed stores
        // avoid locked atomic RMWs on `alive`, `blocked_free`, `retired`, and
        // `alive_not_empty`.
        let prev_alive = segment.alive[block_in_segment].load(Ordering::Relaxed);
        let new_alive = prev_alive & !bit;
        segment.alive[block_in_segment].store(new_alive, Ordering::Release);
        if deferred {
            let prev = segment.blocked_free[block_in_segment].load(Ordering::Relaxed);
            segment.blocked_free[block_in_segment].store(prev | bit, Ordering::Relaxed);
        }
        let block_became_empty = new_alive == 0;
        let cur_gen = segment.generations[offset].load(Ordering::Relaxed);
        if cur_gen == u32::MAX {
            let prev = segment.retired[block_in_segment].load(Ordering::Relaxed);
            segment.retired[block_in_segment].store(prev | bit, Ordering::Relaxed);
        } else {
            segment.generations[offset].store(cur_gen + 1, Ordering::Release);
        }
        let is_empty = block_became_empty && segment.is_empty_alive();

        if block_became_empty {
            let block_bit = block_bit_in_chunk(segment_in_chunk, block_in_segment);
            let prev = chunk.alive_not_empty.load(Ordering::Relaxed);
            chunk
                .alive_not_empty
                .store(prev & !block_bit, Ordering::Release);
        }

        self.live_entity_count -= 1;
        if deferred {
            self.deferral_active = true;
            self.deferred.blocked_segments.push(seg_idx);
        }
        if is_empty {
            if matches!(self.cached_segment, Some((_, _, cached)) if cached == seg_idx) {
                self.cached_segment = None;
                self.cached_word_hint = 0;
            }
            if deferred {
                self.deferred.parked_segments.push(seg_idx);
            } else {
                let cluster = ClusterId::from_raw(chunk.cluster);
                self.clusters
                    .cluster_mut(cluster.index())
                    .free_segments
                    .push(seg_idx);
            }
        } else if matches!(self.cached_segment, Some((_, _, cached)) if cached == seg_idx) {
            if (block_in_segment as u8) < self.cached_word_hint {
                self.cached_word_hint = block_in_segment as u8;
            }
        } else {
            let cluster = ClusterId::from_raw(chunk.cluster);
            let entity_type = EntityTypeId::from_raw(segment.entity_type.load(Ordering::Relaxed));
            self.cached_segment = Some((cluster, entity_type, seg_idx));
            self.cached_word_hint = block_in_segment as u8;
        }
    }

    #[inline(always)]
    fn find_segment_choice(
        &mut self,
        dir: &EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<SegmentChoice> {
        if let Some((cached_cluster, cached_type, segment_index)) = self.cached_segment
            && cached_cluster == cluster
            && cached_type == entity_type
            && self.segment_has_free_slot(dir, segment_index, entity_type)
        {
            return Some(SegmentChoice::Existing(segment_index));
        }

        if let Some(segment_index) =
            self.find_assigned_segment_with_free_slot(dir, cluster, entity_type)
        {
            return Some(SegmentChoice::Existing(segment_index));
        }

        if let Some(segment_index) = self.take_free_segment(dir, cluster) {
            return Some(SegmentChoice::Unassigned(segment_index));
        }

        if let Some(segment_index) = self.find_unassigned_segment(dir, cluster) {
            return Some(SegmentChoice::Unassigned(segment_index));
        }

        (self.clusters.present_masks.len() < self.clusters.max_chunk_count)
            .then_some(SegmentChoice::NewChunk)
    }

    #[inline(always)]
    fn commit_segment_choice(
        &mut self,
        dir: &EntityDirectory,
        choice: SegmentChoice,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> usize {
        match choice {
            SegmentChoice::Existing(segment_index) => {
                if !matches!(self.cached_segment, Some((_, _, cached)) if cached == segment_index) {
                    self.cached_word_hint = 0;
                }
                self.cached_segment = Some((cluster, entity_type, segment_index));
                segment_index
            }
            SegmentChoice::Unassigned(segment_index) => {
                self.cached_word_hint = 0;
                self.assign_segment(dir, segment_index, cluster, entity_type)
            }
            SegmentChoice::NewChunk => {
                self.cached_word_hint = 0;
                self.allocate_chunk(dir, cluster, entity_type)
                    .expect("segment choice checked chunk capacity")
            }
        }
    }

    fn find_assigned_segment_with_free_slot(
        &self,
        dir: &EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<usize> {
        let chunk_indices = &self.clusters.cluster(cluster.index()).chunks;
        for &chunk_index in chunk_indices {
            for segment_in_chunk in 0..SEGMENTS_PER_CHUNK {
                let segment_index = chunk_index * SEGMENTS_PER_CHUNK + segment_in_chunk;
                if self.segment_has_free_slot(dir, segment_index, entity_type) {
                    return Some(segment_index);
                }
            }
        }
        None
    }

    fn take_free_segment(&mut self, dir: &EntityDirectory, cluster: ClusterId) -> Option<usize> {
        let skip_blocked = self.deferral_active;
        loop {
            let segment_index = self
                .clusters
                .cluster_mut(cluster.index())
                .free_segments
                .pop()?;
            if dir.segment(segment_index).is_some_and(|segment| {
                segment.is_empty_alive() && first_free_offset_for(segment, skip_blocked).is_some()
            }) {
                return Some(segment_index);
            }
        }
    }

    fn find_unassigned_segment(
        &self,
        dir: &EntityDirectory,
        cluster: ClusterId,
    ) -> Option<usize> {
        let chunk_indices = &self.clusters.cluster(cluster.index()).chunks;
        for &chunk_index in chunk_indices {
            let chunk = dir.chunk(chunk_index).expect("cluster chunk exists");
            for segment_in_chunk in 0..SEGMENTS_PER_CHUNK {
                if chunk.segments[segment_in_chunk].get().is_none() {
                    return Some(chunk_index * SEGMENTS_PER_CHUNK + segment_in_chunk);
                }
            }
        }
        None
    }

    fn allocate_chunk(
        &mut self,
        dir: &EntityDirectory,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> Option<usize> {
        let chunk_index = self.clusters.present_masks.len();
        if chunk_index >= self.clusters.max_chunk_count {
            return None;
        }

        dir.push_chunk(chunk_index, cluster.raw());
        let mask_len = match self.present_mask_words {
            0 => 0,
            1 => SEGMENTS_PER_CHUNK,
            words => words * BLOCKS_PER_CHUNK,
        };
        self.clusters.present_masks.push(vec![0; mask_len]);
        self.clusters
            .cluster_mut(cluster.index())
            .chunks
            .push(chunk_index);
        self.shape_changed = true;

        Some(self.assign_segment(dir, chunk_index * SEGMENTS_PER_CHUNK, cluster, entity_type))
    }

    fn assign_segment(
        &mut self,
        dir: &EntityDirectory,
        segment_index: usize,
        cluster: ClusterId,
        entity_type: EntityTypeId,
    ) -> usize {
        let chunk_index = segment_index / SEGMENTS_PER_CHUNK;
        let segment_in_chunk = segment_index % SEGMENTS_PER_CHUNK;
        let mask_words = self.present_mask_words;
        let chunk = dir.chunk(chunk_index).expect("chunk exists");
        debug_assert_eq!(chunk.cluster, cluster.raw());
        chunk
            .alive_not_empty
            .fetch_and(!segment_alive_block_mask(segment_in_chunk), Ordering::Release);
        self.clusters
            .clear_present_mask(chunk_index, segment_in_chunk, mask_words);

        match chunk.segments[segment_in_chunk].get() {
            Some(segment) => {
                debug_assert!(
                    segment.is_empty_alive(),
                    "reassigned segment still has live entities"
                );
                segment.entity_type.store(entity_type.raw(), Ordering::Relaxed);
                for w in &segment.blocked_free {
                    w.store(0, Ordering::Relaxed);
                }
            }
            None => {
                let _ = chunk.segments[segment_in_chunk]
                    .set(Box::new(Segment::new(entity_type.raw())));
            }
        }

        self.cached_segment = Some((cluster, entity_type, segment_index));
        self.shape_changed = true;
        segment_index
    }

    fn segment_has_free_slot(
        &self,
        dir: &EntityDirectory,
        segment_index: usize,
        entity_type: EntityTypeId,
    ) -> bool {
        let skip_blocked = self.deferral_active;
        dir.segment(segment_index).is_some_and(|segment| {
            segment.entity_type.load(Ordering::Relaxed) == entity_type.raw()
                && !segment.is_empty_alive()
                && first_free_offset_for(segment, skip_blocked).is_some()
        })
    }

    #[cfg(test)]
    pub(super) fn set_generation(
        &mut self,
        dir: &EntityDirectory,
        local_index: u32,
        generation: u32,
    ) {
        let offset = slot_index_in_segment(local_index as usize);
        let segment = dir
            .segment_for_local(local_index)
            .expect("generation set on an unassigned slot");
        segment.generations[offset].store(generation, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn is_free_slot(&self, dir: &EntityDirectory, local_index: u32) -> bool {
        let Some(segment) = dir.segment_for_local(local_index) else {
            return false;
        };
        let offset = slot_index_in_segment(local_index as usize);
        let word = word_index(offset);
        (segment.alive[word].load(Ordering::Relaxed) & bit_mask(offset)) == 0
            && (segment.retired[word].load(Ordering::Relaxed) & bit_mask(offset)) == 0
    }

    #[cfg(test)]
    pub(super) fn free_slot_indices(&self, dir: &EntityDirectory) -> Vec<u32> {
        let mut slots = Vec::new();
        for chunk_index in 0..self.clusters.present_masks.len() {
            let Some(chunk) = dir.chunk(chunk_index) else {
                continue;
            };
            for (segment_in_chunk, cell) in chunk.segments.iter().enumerate() {
                let Some(segment) = cell.get() else {
                    continue;
                };
                for offset in 0..SLOTS_PER_SEGMENT {
                    let word = word_index(offset);
                    if (segment.alive[word].load(Ordering::Relaxed) & bit_mask(offset)) == 0
                        && (segment.retired[word].load(Ordering::Relaxed) & bit_mask(offset)) == 0
                    {
                        let local = (chunk_index << CHUNK_SHIFT)
                            | (segment_in_chunk << SEGMENT_SHIFT)
                            | offset;
                        slots.push(local as u32);
                    }
                }
            }
        }
        slots
    }
}

#[inline]
fn first_free_offset_for(segment: &Segment, skip_blocked: bool) -> Option<usize> {
    if skip_blocked {
        first_free_offset_deferred(segment)
    } else {
        first_free_offset(segment)
    }
}
