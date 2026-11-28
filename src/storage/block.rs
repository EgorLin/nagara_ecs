pub(crate) const BLOCK_SHIFT: u32 = 6;
pub(crate) const SEGMENT_SHIFT: u32 = 8;
pub(crate) const CHUNK_SHIFT: u32 = 12;

pub(crate) const SLOTS_PER_BLOCK: usize = 1 << BLOCK_SHIFT;
pub(crate) const BLOCKS_PER_SEGMENT: usize = 1 << (SEGMENT_SHIFT - BLOCK_SHIFT);
pub(crate) const SEGMENTS_PER_CHUNK: usize = 1 << (CHUNK_SHIFT - SEGMENT_SHIFT);
pub(crate) const SLOTS_PER_SEGMENT: usize = 1 << SEGMENT_SHIFT;
pub(crate) const SLOTS_PER_CHUNK: usize = 1 << CHUNK_SHIFT;
pub(crate) const BLOCKS_PER_CHUNK: usize = 1 << (CHUNK_SHIFT - BLOCK_SHIFT);

pub(crate) const CHUNKS_PER_GROUP: usize = 64;
pub(crate) const CHUNK_GROUP_SHIFT: u32 = 6;

pub(crate) const MAX_SLOT_INDEX: usize = crate::entity::LOCAL_MASK as usize;

#[inline]
pub(crate) fn segment_index(slot: usize) -> usize {
    slot >> SEGMENT_SHIFT
}

#[inline]
pub(crate) fn segment_index_in_chunk(slot: usize) -> usize {
    (slot >> SEGMENT_SHIFT) & (SEGMENTS_PER_CHUNK - 1)
}

#[inline]
pub(crate) fn chunk_index(slot: usize) -> usize {
    slot >> CHUNK_SHIFT
}

#[inline]
pub(crate) fn chunk_group_index(chunk_index: usize) -> usize {
    chunk_index >> CHUNK_GROUP_SHIFT
}

#[inline]
pub(crate) fn chunk_index_in_group(chunk_index: usize) -> usize {
    chunk_index & (CHUNKS_PER_GROUP - 1)
}

#[inline]
pub(crate) fn block_index_in_segment(slot: usize) -> usize {
    (slot >> BLOCK_SHIFT) & (BLOCKS_PER_SEGMENT - 1)
}

#[inline]
pub(crate) fn block_index_in_chunk(slot: usize) -> usize {
    (slot >> BLOCK_SHIFT) & (BLOCKS_PER_CHUNK - 1)
}

#[inline]
pub(crate) fn slot_index_in_segment(slot: usize) -> usize {
    slot & (SLOTS_PER_SEGMENT - 1)
}

#[inline]
pub(crate) fn block_bit_mask(slot: usize) -> u64 {
    1u64 << (slot & (SLOTS_PER_BLOCK - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_decomposition_matches_ecs_017() {
        let boundaries = [0, 1, 63, 64, 255, 256, 4095, 4096, 4097, 65536, MAX_SLOT_INDEX];

        for slot in boundaries {
            let chunk_index = chunk_index(slot);
            let segment_in_chunk = segment_index_in_chunk(slot);
            let slot_index_in_segment = slot_index_in_segment(slot);
            let rebuilt = (chunk_index << CHUNK_SHIFT)
                | (segment_in_chunk << SEGMENT_SHIFT)
                | slot_index_in_segment;

            assert_eq!(rebuilt, slot, "slot {slot} did not round trip");
            assert_eq!(segment_index(slot), slot >> SEGMENT_SHIFT);
            assert_eq!(segment_in_chunk, (slot >> SEGMENT_SHIFT) & 15);
            assert_eq!(chunk_index, slot >> CHUNK_SHIFT);
            assert_eq!(block_index_in_segment(slot), (slot >> BLOCK_SHIFT) & 3);
            assert_eq!(block_index_in_chunk(slot), (slot >> BLOCK_SHIFT) & 63);
            assert_eq!(slot_index_in_segment, slot & 255);
        }
    }

    #[test]
    fn segment_block_and_offset_compose_to_the_segment_offset() {
        for slot in [0usize, 63, 64, 127, 128, 255, 256, 4096, MAX_SLOT_INDEX] {
            let composed = block_index_in_segment(slot) * SLOTS_PER_BLOCK + (slot & (SLOTS_PER_BLOCK - 1));
            assert_eq!(composed, slot_index_in_segment(slot));
        }
    }

    #[test]
    fn block_bit_mask_is_the_low_six_bits() {
        for slot in [0usize, 1, 63, 64, 65, 255, 256, MAX_SLOT_INDEX] {
            assert_eq!(block_bit_mask(slot), 1u64 << (slot & 63));
        }
    }

    #[test]
    fn layout_constants_match_ecs_017() {
        assert_eq!(SLOTS_PER_BLOCK, 64);
        assert_eq!(BLOCKS_PER_SEGMENT, 4);
        assert_eq!(SEGMENTS_PER_CHUNK, 16);
        assert_eq!(SLOTS_PER_SEGMENT, 256);
        assert_eq!(SLOTS_PER_CHUNK, 4096);
        assert_eq!(BLOCKS_PER_CHUNK, 64);
        assert_eq!(MAX_SLOT_INDEX, (1usize << 24) - 1);
        assert_eq!(CHUNKS_PER_GROUP, 64);
        assert_eq!(CHUNK_GROUP_SHIFT, 6);
    }

    #[test]
    fn chunk_groups_cover_the_chunk_space() {
        for chunk_index in [0usize, 1, 63, 64, 4095] {
            assert_eq!(
                chunk_group_index(chunk_index) * CHUNKS_PER_GROUP
                    + chunk_index_in_group(chunk_index),
                chunk_index
            );
            assert!(chunk_index_in_group(chunk_index) < CHUNKS_PER_GROUP);
        }
        assert_eq!(chunk_group_index(4095), 63);
    }
}
