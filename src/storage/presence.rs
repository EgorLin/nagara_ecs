#![forbid(unsafe_code)]

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::block::{
    BLOCKS_PER_CHUNK, BLOCKS_PER_SEGMENT, MAX_SLOT_INDEX, SEGMENTS_PER_CHUNK, SLOTS_PER_BLOCK,
    block_bit_mask, block_index_in_chunk, block_index_in_segment, chunk_index, segment_index,
};
use super::directory::StableChunks;

/// Lock-free readable block presence bitmap with exclusive `&mut self` writes.
pub(crate) struct BlockPresence {
    chunks: StableChunks<ChunkPresence>,
    shape_changed: AtomicBool,
}

impl BlockPresence {
    pub(crate) fn new() -> Self {
        BlockPresence {
            chunks: StableChunks::new(),
            shape_changed: AtomicBool::new(false),
        }
    }

    pub(crate) fn take_shape_changed(&mut self) -> bool {
        let changed = *self.shape_changed.get_mut();
        *self.shape_changed.get_mut() = false;
        changed
    }

    #[inline]
    pub(crate) fn has(&self, slot: usize) -> bool {
        let Some(chunk) = self.chunks.get(chunk_index(slot)) else {
            return false;
        };
        chunk.words[word_index(slot)].load(Ordering::Acquire) & block_bit_mask(slot) != 0
    }

    /// Reads presence with `Ordering::Relaxed` for exclusive `&mut World`
    /// paths so LLVM can eliminate redundant checks across consecutive calls.
    #[inline]
    pub(crate) fn has_relaxed(&self, slot: usize) -> bool {
        let Some(chunk) = self.chunks.get_relaxed(chunk_index(slot)) else {
            return false;
        };
        chunk.words[word_index(slot)].load(Ordering::Relaxed) & block_bit_mask(slot) != 0
    }

    #[allow(dead_code)]
    pub(crate) fn add(&mut self, slot: usize) -> bool {
        self.add_mask(slot & !(SLOTS_PER_BLOCK - 1), block_bit_mask(slot))
    }

    pub(crate) fn remove(&mut self, slot: usize) -> bool {
        self.remove_mask(slot & !(SLOTS_PER_BLOCK - 1), block_bit_mask(slot))
    }

    pub(crate) fn add_mask(&mut self, base_slot_index: usize, mask: u64) -> bool {
        self.apply_add_mask(base_slot_index, mask).0
    }

    #[inline]
    pub(crate) fn add_mask_shape(&mut self, base_slot_index: usize, mask: u64) -> bool {
        self.apply_add_mask(base_slot_index, mask).1
    }

    /// Sets one presence bit under `&mut self` and returns whether block shape
    /// changed (`0 -> non-zero`), without touching `self.shape_changed`.
    #[inline]
    pub(crate) fn add_slot_shape_direct(&mut self, slot: usize) -> bool {
        debug_assert!(slot <= MAX_SLOT_INDEX);
        let chunk = self
            .chunks
            .get_or_init_mut(chunk_index(slot), || Box::new(ChunkPresence::new()));
        let word_idx = word_index(slot);
        let word = chunk.words[word_idx].get_mut();
        let before = *word;
        let bit = block_bit_mask(slot);
        let after = before | bit;
        if after == before {
            return false;
        }
        *word = after;
        if before == 0 {
            let block_bit = 1u64 << block_index_in_chunk(slot);
            *chunk.not_empty.get_mut() |= block_bit;
            return true;
        }
        if after == u64::MAX {
            let block_bit = 1u64 << block_index_in_chunk(slot);
            *chunk.full.get_mut() |= block_bit;
        }
        false
    }

    /// Clears one presence bit under `&mut self` and returns whether block shape
    /// changed (`u64::MAX -> non-full`), without touching `self.shape_changed`.
    #[inline]
    pub(crate) fn remove_slot_shape_direct(&mut self, slot: usize) -> bool {
        debug_assert!(slot <= MAX_SLOT_INDEX);
        let Some(chunk) = self.chunks.get_mut(chunk_index(slot)) else {
            return false;
        };
        let word_idx = word_index(slot);
        let word = chunk.words[word_idx].get_mut();
        let before = *word;
        let after = before & !block_bit_mask(slot);
        if after == before {
            return false;
        }
        *word = after;
        if after == 0 {
            let block_bit = 1u64 << block_index_in_chunk(slot);
            *chunk.not_empty.get_mut() &= !block_bit;
        }
        if before == u64::MAX {
            let block_bit = 1u64 << block_index_in_chunk(slot);
            *chunk.full.get_mut() &= !block_bit;
            return true;
        }
        false
    }

    #[inline(always)]
    fn apply_add_mask(&mut self, base_slot_index: usize, mask: u64) -> (bool, bool) {
        assert_eq!(
            base_slot_index & (SLOTS_PER_BLOCK - 1),
            0,
            "mask base must be block aligned"
        );
        assert!(
            base_slot_index <= MAX_SLOT_INDEX,
            "slot {base_slot_index} exceeds the 24-bit local index"
        );
        if mask == 0 {
            return (false, false);
        }

        let block_index_in_chunk = block_index_in_chunk(base_slot_index);
        let chunk = self
            .chunks
            .get_or_init_mut(chunk_index(base_slot_index), || {
                Box::new(ChunkPresence::new())
            });
        let word_index_in_chunk = word_index(base_slot_index);
        let word = chunk.words[word_index_in_chunk].get_mut();
        let before = *word;
        let after = before | mask;
        if after == before {
            return (false, false);
        }
        *word = after;
        let shape_changed = Self::note_transition_mut(chunk, block_index_in_chunk, before, after);
        *self.shape_changed.get_mut() |= shape_changed;
        (true, shape_changed)
    }

    pub(crate) fn remove_mask(&mut self, base_slot_index: usize, mask: u64) -> bool {
        let (removed, shape_changed) = self.remove_mask_direct(base_slot_index, mask);
        *self.shape_changed.get_mut() |= shape_changed;
        removed
    }

    pub(crate) fn remove_mask_direct(&mut self, base_slot_index: usize, mask: u64) -> (bool, bool) {
        assert_eq!(
            base_slot_index & (SLOTS_PER_BLOCK - 1),
            0,
            "mask base must be block aligned"
        );
        assert!(
            base_slot_index <= MAX_SLOT_INDEX,
            "slot {base_slot_index} exceeds the 24-bit local index"
        );
        if mask == 0 {
            return (false, false);
        }

        let Some(chunk) = self.chunks.get_mut(chunk_index(base_slot_index)) else {
            return (false, false);
        };
        let word_index_in_chunk = word_index(base_slot_index);
        let word = chunk.words[word_index_in_chunk].get_mut();
        let before = *word;
        let after = before & !mask;
        if after == before {
            return (false, false);
        }
        *word = after;
        let shape_changed = Self::note_transition_mut(
            chunk,
            block_index_in_chunk(base_slot_index),
            before,
            after,
        );
        (true, shape_changed)
    }

    #[inline]
    pub(crate) fn segment_words(
        &self,
        chunk: usize,
        segment: usize,
    ) -> Option<[u64; BLOCKS_PER_SEGMENT]> {
        let chunk = self.chunks.get(chunk)?;
        let start = segment * BLOCKS_PER_SEGMENT;
        Some(std::array::from_fn(|b| {
            chunk.words[start + b].load(Ordering::Acquire)
        }))
    }

    pub(crate) fn word(&self, block_index: usize) -> u64 {
        let segment_index = block_index / BLOCKS_PER_SEGMENT;
        let Some(chunk) = self.chunks.get(segment_index / SEGMENTS_PER_CHUNK) else {
            return 0;
        };
        let word_index_in_chunk = (segment_index % SEGMENTS_PER_CHUNK) * BLOCKS_PER_SEGMENT
            + block_index % BLOCKS_PER_SEGMENT;
        chunk.words[word_index_in_chunk].load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn not_empty_word(&self, chunk_index: usize) -> u64 {
        self.chunks
            .get(chunk_index)
            .map_or(0, |chunk| chunk.not_empty.load(Ordering::Acquire))
    }

    #[inline]
    pub(crate) fn full_word(&self, chunk_index: usize) -> u64 {
        self.chunks
            .get(chunk_index)
            .map_or(0, |chunk| chunk.full.load(Ordering::Acquire))
    }

    #[allow(dead_code)]
    pub(crate) fn count_ones(&self) -> u32 {
        self.chunks
            .iter()
            .map(|(_, chunk)| {
                chunk
                    .words
                    .iter()
                    .map(|word| word.load(Ordering::Acquire).count_ones())
                    .sum::<u32>()
            })
            .sum()
    }

    #[allow(dead_code)]
    pub(crate) fn rank(&self, slot: usize) -> u32 {
        let block_index = slot >> super::block::BLOCK_SHIFT;
        let mut count = 0;

        for earlier_block_index in 0..block_index {
            count += self.word(earlier_block_index).count_ones();
        }

        let bit_index = slot & (SLOTS_PER_BLOCK - 1);
        if bit_index != 0 {
            count += (self.word(block_index) & ((1u64 << bit_index) - 1)).count_ones();
        }
        count
    }

    #[allow(dead_code)]
    pub(crate) fn is_clear(&self) -> bool {
        self.chunks
            .iter()
            .all(|(_, chunk)| chunk.words.iter().all(|word| word.load(Ordering::Acquire) == 0))
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_chunk_count(&self) -> usize {
        self.chunks.allocated_entry_count()
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_group_count(&self) -> usize {
        self.chunks.allocated_group_count()
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_bytes(&self) -> usize {
        self.chunks.directory_bytes()
            + self.allocated_chunk_count() * size_of::<ChunkPresence>()
    }

    #[inline(always)]
    fn note_transition_mut(
        chunk: &mut ChunkPresence,
        block_index_in_chunk: usize,
        before: u64,
        after: u64,
    ) -> bool {
        let block_bit = 1u64 << block_index_in_chunk;
        let mut shape_changed = false;

        if before == 0 && after != 0 {
            *chunk.not_empty.get_mut() |= block_bit;
            shape_changed = true;
        } else if before != 0 && after == 0 {
            *chunk.not_empty.get_mut() &= !block_bit;
        }

        if before != u64::MAX && after == u64::MAX {
            *chunk.full.get_mut() |= block_bit;
        } else if before == u64::MAX && after != u64::MAX {
            *chunk.full.get_mut() &= !block_bit;
            shape_changed = true;
        }
        shape_changed
    }
}

struct ChunkPresence {
    words: [AtomicU64; BLOCKS_PER_CHUNK],
    not_empty: AtomicU64,
    full: AtomicU64,
}

impl ChunkPresence {
    fn new() -> Self {
        ChunkPresence {
            words: std::array::from_fn(|_| AtomicU64::new(0)),
            not_empty: AtomicU64::new(0),
            full: AtomicU64::new(0),
        }
    }
}

#[inline(always)]
fn word_index(slot: usize) -> usize {
    (segment_index(slot) % SEGMENTS_PER_CHUNK) * BLOCKS_PER_SEGMENT + block_index_in_segment(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::block::{
        BLOCKS_PER_SEGMENT, MAX_SLOT_INDEX, SLOTS_PER_BLOCK, SLOTS_PER_CHUNK,
    };

    #[test]
    fn adding_and_removing_single_bits_updates_presence_and_summaries() {
        let mut p = BlockPresence::new();
        assert!(!p.has(0));
        assert!(p.is_clear());
        assert!(!p.take_shape_changed());

        assert!(p.add(0));
        assert!(p.has(0));
        assert!(!p.is_clear());
        assert_eq!(p.word(0), 1);
        assert_eq!(p.not_empty_word(0), 1);
        assert_eq!(p.full_word(0), 0);
        assert!(p.take_shape_changed());
        assert!(!p.take_shape_changed());

        assert!(!p.add(0));
        assert!(!p.take_shape_changed());

        assert!(p.remove(0));
        assert!(!p.has(0));
        assert!(p.is_clear());
        assert_eq!(p.not_empty_word(0), 0);
        assert!(!p.take_shape_changed());
        assert!(!p.remove(0));
    }

    #[test]
    fn filling_and_emptying_block_updates_full_summary() {
        let mut p = BlockPresence::new();
        for slot in 0..SLOTS_PER_BLOCK {
            assert!(p.add(slot));
        }
        assert_eq!(p.word(0), u64::MAX);
        assert_eq!(p.not_empty_word(0), 1);
        assert_eq!(p.full_word(0), 1);
        assert!(p.take_shape_changed());

        assert!(p.remove(3));
        assert_eq!(p.full_word(0), 0);
        assert_eq!(p.not_empty_word(0), 1);
        assert!(p.take_shape_changed());

        assert!(p.add(3));
        assert_eq!(p.full_word(0), 1);
        assert!(!p.take_shape_changed());
    }

    #[test]
    fn sparse_high_slot_allocates_one_chunk_and_group() {
        let mut p = BlockPresence::new();
        let high = MAX_SLOT_INDEX;
        assert!(p.add(high));
        assert!(p.has(high));
        assert_eq!(p.allocated_chunk_count(), 1);
        assert_eq!(p.allocated_group_count(), 1);
        assert_eq!(p.count_ones(), 1);
        assert_eq!(p.rank(high), 0);
        assert!(p.allocated_bytes() < 4096);
    }

    #[test]
    fn add_and_remove_mask_and_rank_across_chunks() {
        let mut p = BlockPresence::new();
        assert!(p.add_mask(0, 0b1011));
        assert!(p.add_mask(SLOTS_PER_CHUNK, 0b110));
        assert_eq!(p.count_ones(), 5);
        assert_eq!(p.rank(0), 0);
        assert_eq!(p.rank(1), 1);
        assert_eq!(p.rank(3), 2);
        assert_eq!(p.rank(SLOTS_PER_CHUNK + 2), 4);
        assert_eq!(p.segment_words(0, 0), Some([0b1011, 0, 0, 0]));
        assert!(p.remove_mask(0, 0b0010));
        assert_eq!(p.word(0), 0b1001);
        assert_eq!(BLOCKS_PER_SEGMENT, 4);
    }
}
