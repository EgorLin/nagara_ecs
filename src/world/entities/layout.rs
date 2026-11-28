#![forbid(unsafe_code)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::ClusterId;
use crate::storage::{
    BLOCKS_PER_CHUNK, BLOCKS_PER_SEGMENT, CHUNK_SHIFT, SEGMENTS_PER_CHUNK, SEGMENT_SHIFT, SLOTS_PER_CHUNK,
    SLOTS_PER_SEGMENT, StableChunks, chunk_index, segment_index_in_chunk, slot_index_in_segment,
};

pub(super) const WORDS_PER_SEGMENT: usize = SLOTS_PER_SEGMENT / 64;
const MAX_CHUNK_COUNT: usize = 1 << (crate::entity::LOCAL_BITS - CHUNK_SHIFT);

/// Registered component types above this cap make `despawn` scan every column.
pub(super) const PRESENT_MASK_TYPE_CAP: usize = 4096;
/// Mask words per segment at [`PRESENT_MASK_TYPE_CAP`].
pub(super) const PRESENT_MASK_WORD_CAP: usize = PRESENT_MASK_TYPE_CAP / 64;

/// Mask words per segment for `registered_type_count`, or `None` above the cap.
#[inline]
pub(super) fn present_mask_words(registered_type_count: usize) -> Option<usize> {
    if registered_type_count > PRESENT_MASK_TYPE_CAP {
        None
    } else {
        Some(registered_type_count.div_ceil(64))
    }
}

pub(super) enum SegmentChoice {
    Existing(usize),
    Unassigned(usize),
    NewChunk,
}

/// Lock-free readable entity segment directory owned directly by `World`.
///
/// Chunks and segments are append-only and never move once allocated, allowing
/// `World::entities()`, `World::is_alive()`, and `World::query()` to read
/// liveness, generations, births, and inline borrow bits without locking
/// `Mutex<EntityAllocator>`.
pub(crate) struct EntityDirectory {
    chunks: StableChunks<EntityChunk>,
    allocated_chunks: AtomicUsize,
    last_birth: AtomicU64,
}

impl EntityDirectory {
    pub(crate) fn new() -> Self {
        Self {
            chunks: StableChunks::new(),
            allocated_chunks: AtomicUsize::new(0),
            last_birth: AtomicU64::new(0),
        }
    }

    #[inline]
    pub(crate) fn allocated_chunk_count(&self) -> usize {
        self.allocated_chunks.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn last_birth(&self) -> u64 {
        self.last_birth.load(Ordering::Acquire)
    }

    #[inline]
    pub(super) fn set_last_birth(&self, birth: u64) {
        self.last_birth.store(birth, Ordering::Release);
    }

    #[inline]
    pub(super) fn push_chunk(&self, chunk_index: usize, cluster: u16) -> &EntityChunk {
        let chunk = self
            .chunks
            .get_or_init(chunk_index, || Box::new(EntityChunk::new(cluster)));
        self.allocated_chunks
            .store(chunk_index + 1, Ordering::Release);
        chunk
    }

    #[inline]
    pub(super) fn chunk(&self, chunk_index: usize) -> Option<&EntityChunk> {
        self.chunks.get(chunk_index)
    }

    #[inline]
    pub(crate) fn chunk_alive_not_empty(&self, chunk_index: usize) -> u64 {
        self.chunks
            .get(chunk_index)
            .map_or(0, |chunk| chunk.alive_not_empty.load(Ordering::Acquire))
    }

    #[inline]
    pub(crate) fn segment_ref(&self, chunk: usize, segment: usize) -> Option<&Segment> {
        self.chunks.get(chunk)?.segments.get(segment)?.get().map(Box::as_ref)
    }

    #[inline]
    pub(crate) fn segment(&self, seg_idx: usize) -> Option<&Segment> {
        self.segment_ref(seg_idx / SEGMENTS_PER_CHUNK, seg_idx % SEGMENTS_PER_CHUNK)
    }

    #[inline]
    pub(crate) fn segment_for_local(&self, local_index: u32) -> Option<&Segment> {
        let local = local_index as usize;
        self.segment_ref(chunk_index(local), segment_index_in_chunk(local))
    }

    #[inline]
    pub(crate) fn segment_for_local_relaxed(&self, local_index: u32) -> Option<&Segment> {
        let local = local_index as usize;
        self.chunks
            .get_relaxed(chunk_index(local))?
            .segments
            .get(segment_index_in_chunk(local))?
            .get()
            .map(Box::as_ref)
    }

    #[inline]
    pub(crate) fn is_alive(&self, local_index: u32, generation: u32) -> bool {
        let Some(segment) = self.segment_for_local(local_index) else {
            return false;
        };
        let offset = slot_index_in_segment(local_index as usize);
        let alive = segment.alive[word_index(offset)].load(Ordering::Acquire);
        (alive & bit_mask(offset)) != 0
            && segment.generations[offset].load(Ordering::Acquire) == generation
    }

    #[inline]
    pub(crate) fn is_alive_relaxed(&self, local_index: u32, generation: u32) -> bool {
        let Some(segment) = self.segment_for_local_relaxed(local_index) else {
            return false;
        };
        let offset = slot_index_in_segment(local_index as usize);
        let alive = segment.alive[word_index(offset)].load(Ordering::Relaxed);
        (alive & bit_mask(offset)) != 0
            && segment.generations[offset].load(Ordering::Relaxed) == generation
    }

    pub(super) fn assigned_segment_count(&self) -> usize {
        let count = self.allocated_chunk_count();
        let mut total = 0;
        for chunk_idx in 0..count {
            if let Some(chunk) = self.chunks.get(chunk_idx) {
                total += chunk.segments.iter().filter(|s| s.get().is_some()).count();
            }
        }
        total
    }
}

pub(crate) struct EntityChunk {
    pub(super) cluster: u16,
    pub(super) segments: [OnceLock<Box<Segment>>; SEGMENTS_PER_CHUNK],
    pub(super) alive_not_empty: AtomicU64,
}

impl EntityChunk {
    pub(super) fn new(cluster: u16) -> Self {
        EntityChunk {
            cluster,
            segments: std::array::from_fn(|_| OnceLock::new()),
            alive_not_empty: AtomicU64::new(0),
        }
    }
}

pub(crate) struct Segment {
    pub(super) entity_type: AtomicU8,
    pub(super) alive: [AtomicU64; WORDS_PER_SEGMENT],
    pub(super) retired: [AtomicU64; WORDS_PER_SEGMENT],
    pub(super) blocked_free: [AtomicU64; WORDS_PER_SEGMENT],
    pub(super) generations: [AtomicU32; SLOTS_PER_SEGMENT],
    pub(super) births: [AtomicU64; SLOTS_PER_SEGMENT],
}

impl Segment {
    pub(super) fn new(entity_type: u8) -> Self {
        Segment {
            entity_type: AtomicU8::new(entity_type),
            alive: std::array::from_fn(|_| AtomicU64::new(0)),
            retired: std::array::from_fn(|_| AtomicU64::new(0)),
            blocked_free: std::array::from_fn(|_| AtomicU64::new(0)),
            generations: std::array::from_fn(|_| AtomicU32::new(0)),
            births: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    #[inline]
    pub(crate) fn alive_word(&self, block: usize) -> u64 {
        self.alive[block].load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn alive_words_snapshot(&self) -> [u64; WORDS_PER_SEGMENT] {
        std::array::from_fn(|b| self.alive[b].load(Ordering::Acquire))
    }

    #[inline]
    pub(crate) fn generations(&self) -> &[AtomicU32; SLOTS_PER_SEGMENT] {
        &self.generations
    }

    #[inline]
    pub(crate) fn generation_at(&self, offset: usize) -> u32 {
        self.generations[offset].load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn birth_at(&self, offset: usize) -> u64 {
        self.births[offset].load(Ordering::Acquire)
    }

    #[inline]
    pub(super) fn is_empty_alive(&self) -> bool {
        self.alive.iter().all(|w| w.load(Ordering::Relaxed) == 0)
    }
}

pub(super) struct ClusterStore {
    pub(super) clusters: Vec<Cluster>,
    /// Per-chunk masks: one word per segment for narrow registries, contiguous
    /// words per block for wide registries.
    pub(super) present_masks: Vec<Vec<u64>>,
    pub(super) max_chunk_count: usize,
}

pub(super) struct Cluster {
    pub(super) chunks: Vec<usize>,
    pub(super) free_segments: Vec<usize>,
}

impl ClusterStore {
    pub(super) fn new(entity_capacity: usize, base_clusters: usize) -> Self {
        let clusters = (0..base_clusters)
            .map(|_| Cluster {
                chunks: Vec::new(),
                free_segments: Vec::new(),
            })
            .collect();
        ClusterStore {
            clusters,
            present_masks: Vec::new(),
            max_chunk_count: (entity_capacity / SLOTS_PER_CHUNK).min(MAX_CHUNK_COUNT),
        }
    }

    pub(super) fn register_cluster(&mut self) -> ClusterId {
        assert!(
            self.clusters.len() <= u16::MAX as usize,
            "cluster id space exhausted"
        );
        let cluster = ClusterId::from_raw(self.clusters.len() as u16);
        self.clusters.push(Cluster {
            chunks: Vec::new(),
            free_segments: Vec::new(),
        });
        cluster
    }

    pub(super) fn contains(&self, cluster: ClusterId) -> bool {
        cluster.index() < self.clusters.len()
    }

    pub(super) fn cluster(&self, cluster_index: usize) -> &Cluster {
        &self.clusters[cluster_index]
    }

    pub(super) fn cluster_mut(&mut self, cluster_index: usize) -> &mut Cluster {
        &mut self.clusters[cluster_index]
    }

    pub(super) fn clear_present_mask(
        &mut self,
        chunk_index: usize,
        segment_in_chunk: usize,
        words: usize,
    ) {
        let masks = &mut self.present_masks[chunk_index];
        match words {
            0 => {}
            1 => masks[segment_in_chunk] = 0,
            _ => {
                let span = BLOCKS_PER_SEGMENT * words;
                let start = segment_in_chunk * span;
                debug_assert_eq!(masks.len(), BLOCKS_PER_CHUNK * words);
                masks[start..start + span].fill(0);
            }
        }
    }
}

#[inline]
pub(super) fn word_index(offset: usize) -> usize {
    offset / 64
}

#[inline]
pub(super) fn block_bit_in_chunk(segment_in_chunk: usize, block_in_segment: usize) -> u64 {
    debug_assert!(segment_in_chunk < SEGMENTS_PER_CHUNK);
    debug_assert!(block_in_segment < BLOCKS_PER_SEGMENT);
    1u64 << (segment_in_chunk * BLOCKS_PER_SEGMENT + block_in_segment)
}

#[inline]
pub(super) fn segment_alive_block_mask(segment_in_chunk: usize) -> u64 {
    debug_assert!(segment_in_chunk < SEGMENTS_PER_CHUNK);
    ((1u64 << BLOCKS_PER_SEGMENT) - 1) << (segment_in_chunk * BLOCKS_PER_SEGMENT)
}

#[inline]
pub(super) fn bit_mask(offset: usize) -> u64 {
    1u64 << (offset % 64)
}

#[inline]
pub(super) fn first_free_offset(segment: &Segment) -> Option<usize> {
    first_free_offset_from(segment, 0)
}

#[inline]
pub(super) fn first_free_offset_from(segment: &Segment, start_word: usize) -> Option<usize> {
    let start = start_word.min(WORDS_PER_SEGMENT - 1);
    for word_index in start..WORDS_PER_SEGMENT {
        let alive = segment.alive[word_index].load(Ordering::Relaxed);
        let retired = segment.retired[word_index].load(Ordering::Relaxed);
        let free = !(alive | retired);
        if free != 0 {
            return Some(word_index * 64 + free.trailing_zeros() as usize);
        }
    }
    for word_index in 0..start {
        let alive = segment.alive[word_index].load(Ordering::Relaxed);
        let retired = segment.retired[word_index].load(Ordering::Relaxed);
        let free = !(alive | retired);
        if free != 0 {
            return Some(word_index * 64 + free.trailing_zeros() as usize);
        }
    }
    None
}

#[inline]
pub(super) fn first_free_offset_deferred(segment: &Segment) -> Option<usize> {
    for word_index in 0..WORDS_PER_SEGMENT {
        let alive = segment.alive[word_index].load(Ordering::Relaxed);
        let retired = segment.retired[word_index].load(Ordering::Relaxed);
        let blocked = segment.blocked_free[word_index].load(Ordering::Relaxed);
        let free = !(alive | retired | blocked);
        if free != 0 {
            return Some(word_index * 64 + free.trailing_zeros() as usize);
        }
    }
    None
}

#[inline]
pub(super) fn local_index(segment_index: usize, offset: usize) -> u32 {
    ((segment_index << SEGMENT_SHIFT) | offset) as u32
}

#[cfg(test)]
mod tests {
    use super::{
        PRESENT_MASK_TYPE_CAP, PRESENT_MASK_WORD_CAP, present_mask_words,
    };

    #[test]
    fn present_mask_word_count_tracks_registered_types_and_caps() {
        assert_eq!(present_mask_words(0), Some(0));
        assert_eq!(present_mask_words(1), Some(1));
        assert_eq!(present_mask_words(64), Some(1));
        assert_eq!(present_mask_words(65), Some(2));
        assert_eq!(
            present_mask_words(PRESENT_MASK_TYPE_CAP),
            Some(PRESENT_MASK_WORD_CAP)
        );
        assert_eq!(present_mask_words(PRESENT_MASK_TYPE_CAP + 1), None);
        assert_eq!(PRESENT_MASK_WORD_CAP, 64);
    }
}
