use super::block::{MAX_SLOT_INDEX, SLOTS_PER_BLOCK, block_bit_mask};
use super::presence::BlockPresence;
use super::{Column, ShortlistedClear};

/// Presence-only storage for a tag: one bit per entity and no data page.
pub(crate) struct TagColumn {
    presence: BlockPresence,
}

impl TagColumn {
    pub(crate) fn new() -> Self {
        TagColumn {
            presence: BlockPresence::new(),
        }
    }

    pub(crate) fn set(&mut self, slot: usize) -> bool {
        assert!(
            slot <= MAX_SLOT_INDEX,
            "slot {slot} exceeds the 24-bit local index"
        );
        self.presence.add(slot)
    }

    pub(crate) fn remove(&mut self, slot: usize) -> bool {
        if slot > MAX_SLOT_INDEX {
            return false;
        }
        self.presence.remove(slot)
    }

    #[allow(dead_code)]
    pub(crate) fn contains(&self, slot: usize) -> bool {
        slot <= MAX_SLOT_INDEX && self.presence.has(slot)
    }

    pub(crate) fn set_run<S>(&mut self, slots: S) -> u64
    where
        S: Iterator<Item = usize>,
    {
        let mut shape_changes = 0u64;
        for slot in slots {
            assert!(
                slot <= MAX_SLOT_INDEX,
                "slot {slot} exceeds the 24-bit local index"
            );
            let base_slot_index = slot & !(SLOTS_PER_BLOCK - 1);
            if self
                .presence
                .add_mask_shape(base_slot_index, block_bit_mask(slot))
            {
                shape_changes += 1;
            }
        }
        let _ = self.presence.take_shape_changed();
        shape_changes
    }

    #[inline]
    pub(crate) fn clear_slot(&mut self, slot: usize) -> bool {
        if slot > MAX_SLOT_INDEX {
            return false;
        }
        self.presence.remove_slot_shape_direct(slot)
    }

    pub(crate) fn take_shape_changed(&mut self) -> bool {
        self.presence.take_shape_changed()
    }

    pub(crate) fn allocated_page_count(&self) -> usize {
        0
    }
}

impl Column for TagColumn {
    fn clear_slot(&mut self, slot: usize) -> bool {
        TagColumn::clear_slot(self, slot)
    }

    fn clear_block_no_drop(&mut self, base_slot: usize, mask: u64) -> ShortlistedClear {
        let (removed, shape_changed) = self.presence.remove_mask_direct(base_slot, mask);
        ShortlistedClear {
            shape_changed,
            block_emptied: removed && self.presence.word(base_slot / SLOTS_PER_BLOCK) == 0,
        }
    }

    fn presence(&self) -> &BlockPresence {
        &self.presence
    }

    fn allocated_page_count(&self) -> usize {
        TagColumn::allocated_page_count(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SLOTS_PER_SEGMENT;

    #[test]
    fn tag_preserves_presence_without_payload_pages() {
        let mut tags = TagColumn::new();
        tags.set(63);
        assert!(tags.contains(63));
        assert!(tags.remove(63));
        assert!(tags.set(64));
        assert!(!tags.contains(63));
        assert!(tags.presence().has(64));
        assert_eq!(tags.allocated_page_count(), 0);
    }

    #[test]
    fn column_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TagColumn>();
    }

    #[test]
    fn sparse_high_slots_and_chunk_boundaries_are_addressable() {
        let mut column = TagColumn::new();
        for slot in [0, 255, 256, 4095, 4096, MAX_SLOT_INDEX] {
            assert!(column.set(slot));
            assert!(column.contains(slot));
        }
        assert_eq!(column.allocated_page_count(), 0);
        assert_eq!(SLOTS_PER_SEGMENT, 256);
    }
}
