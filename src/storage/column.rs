#![deny(unsafe_op_in_unsafe_fn)]

use std::any::TypeId;

use crate::Component;

use super::block::{
    BLOCKS_PER_SEGMENT, MAX_SLOT_INDEX, SEGMENTS_PER_CHUNK, SLOTS_PER_BLOCK, block_bit_mask,
    block_index_in_segment, segment_index, slot_index_in_segment,
};
use super::directory::StableSegments;
use super::page::Page;
use super::presence::BlockPresence;

/// One registered column entry storing its concrete `TypeId` inline so
/// downcasts avoid an `Any::type_id` vtable call.
pub(crate) struct ColumnEntry {
    type_id: TypeId,
    column: Box<dyn Column>,
}

#[derive(Default)]
pub(crate) struct ShortlistedClear {
    pub(crate) shape_changed: bool,
    pub(crate) block_emptied: bool,
}

impl ColumnEntry {
    #[inline]
    pub(crate) fn new<C: Column + 'static>(column: C) -> Self {
        Self {
            type_id: TypeId::of::<C>(),
            column: Box::new(column),
        }
    }

    #[inline(always)]
    pub(crate) fn downcast_ref<C: Column + 'static>(&self) -> Option<&C> {
        if self.type_id == TypeId::of::<C>() {
            // SAFETY: `self.type_id` matches `C`, and `&*self.column` provides
            // shared provenance for the concrete `C` allocation.
            Some(unsafe { &*(&*self.column as *const dyn Column as *const C) })
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn downcast_mut<C: Column + 'static>(&mut self) -> Option<&mut C> {
        if self.type_id == TypeId::of::<C>() {
            // SAFETY: `self.type_id` matches `C`, and `&mut *self.column` provides
            // exclusive `&mut` provenance for the concrete `C` allocation.
            Some(unsafe { &mut *(&mut *self.column as *mut dyn Column as *mut C) })
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn as_column_mut(&mut self) -> &mut dyn Column {
        &mut *self.column
    }

    #[inline(always)]
    pub(crate) fn presence(&self) -> &BlockPresence {
        self.column.presence()
    }

    #[inline(always)]
    pub(crate) fn clear_slot(&mut self, slot: usize) -> bool {
        self.column.clear_slot(slot)
    }

    #[inline(always)]
    pub(crate) fn clear_shortlisted_slot(&mut self, slot: usize) -> ShortlistedClear {
        self.column.clear_shortlisted_slot(slot)
    }

    #[inline(always)]
    pub(crate) fn allocated_page_count(&self) -> usize {
        self.column.allocated_page_count()
    }
}

pub(crate) trait Column: Send + Sync + 'static {
    fn clear_slot(&mut self, slot: usize) -> bool;
    fn clear_block_no_drop(&mut self, base_slot: usize, mut mask: u64) -> ShortlistedClear {
        let mut shape_changed = false;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            shape_changed |= self.clear_slot(base_slot + bit);
        }
        ShortlistedClear {
            shape_changed,
            block_emptied: false,
        }
    }
    fn clear_shortlisted_slot(&mut self, slot: usize) -> ShortlistedClear {
        ShortlistedClear {
            shape_changed: self.clear_slot(slot),
            block_emptied: false,
        }
    }
    fn presence(&self) -> &BlockPresence;
    fn allocated_page_count(&self) -> usize;
}

pub(crate) struct ColumnData<T: Component> {
    pages: StableSegments<Page<T>>,
    presence: BlockPresence,
}

impl<T: Component> ColumnData<T> {
    pub(crate) fn new() -> Self {
        ColumnData {
            pages: StableSegments::new(),
            presence: BlockPresence::new(),
        }
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn set(&mut self, slot: usize, value: T) -> Option<T> {
        assert!(slot <= MAX_SLOT_INDEX, "slot {slot} exceeds the 24-bit local index");

        let page = self.ensure_page(slot);
        let replaced = page.set(slot_index_in_segment(slot), value);
        if replaced.is_none() {
            let base_slot_index = slot & !(SLOTS_PER_BLOCK - 1);
            self.presence.add_mask_shape(base_slot_index, block_bit_mask(slot));
        }
        replaced
    }

    #[inline]
    pub(crate) fn set_returning_shape(&mut self, slot: usize, value: T) -> (Option<T>, bool) {
        assert!(slot <= MAX_SLOT_INDEX, "slot {slot} exceeds the 24-bit local index");

        let page = self.ensure_page(slot);
        let replaced = page.set(slot_index_in_segment(slot), value);
        let shape = if replaced.is_none() {
            self.presence.add_slot_shape_direct(slot)
        } else {
            false
        };
        (replaced, shape)
    }

    /// Reads an initialized slot when the caller guarantees no concurrent writer
    /// (e.g., exclusive `&mut World` access or unit tests).
    ///
    /// Presence is checked in the compact `BlockPresence` bitmap (L1-resident)
    /// rather than `Page::present` so random lookups touch only the value's own
    /// page cache line.
    #[inline]
    pub(crate) fn get(&self, slot: usize) -> Option<&T> {
        if slot > MAX_SLOT_INDEX || !self.presence.has_relaxed(slot) {
            return None;
        }
        let page = self.pages.get_relaxed(segment_index(slot))?;
        let offset = slot_index_in_segment(slot);
        // SAFETY: caller holds exclusive world access (no concurrent writers),
        // and `self.presence.has_relaxed(slot)` proves the slot is initialized.
        Some(unsafe { page.slot_ref_unchecked(offset) })
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, slot: usize) -> Option<&mut T> {
        if slot > MAX_SLOT_INDEX || !self.presence.has_relaxed(slot) {
            return None;
        }
        let page = self.page_mut(slot)?;
        let offset = slot_index_in_segment(slot);
        // SAFETY: `&mut self` prevents aliasing, and `self.presence.has_relaxed(slot)`
        // proves the slot is initialized.
        Some(unsafe { page.slot_mut_unchecked(offset) })
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn take(&mut self, slot: usize) -> Option<T> {
        if slot > MAX_SLOT_INDEX {
            return None;
        }
        let page = self.page_mut(slot)?;
        let value = page.take(slot_index_in_segment(slot))?;
        self.presence.remove(slot);
        Some(value)
    }

    #[inline]
    pub(crate) fn take_returning_shape(&mut self, slot: usize) -> (Option<T>, bool) {
        if slot > MAX_SLOT_INDEX {
            return (None, false);
        }
        let Some(page) = self.page_mut(slot) else {
            return (None, false);
        };
        let Some(value) = page.take(slot_index_in_segment(slot)) else {
            return (None, false);
        };
        let shape = self.presence.remove_slot_shape_direct(slot);
        (Some(value), shape)
    }

    #[cfg(test)]
    #[inline]
    pub(crate) fn contains(&self, slot: usize) -> bool {
        slot <= MAX_SLOT_INDEX && self.presence.has(slot)
    }

    #[inline]
    pub(crate) fn clear_slot(&mut self, slot: usize) -> bool {
        self.clear_slot_inner::<false>(slot).shape_changed
    }

    #[inline]
    fn clear_slot_inner<const REPORT_EMPTY: bool>(&mut self, slot: usize) -> ShortlistedClear {
        if slot > MAX_SLOT_INDEX {
            return ShortlistedClear::default();
        }
        let Some(page) = page_mut_in(&mut self.pages, slot) else {
            return ShortlistedClear::default();
        };
        let offset = slot_index_in_segment(slot);
        if !page.is_present(offset) {
            return ShortlistedClear::default();
        }
        // Clear BlockPresence before dropping so an unwinding `Drop` panic
        // leaves both presence bitmaps synchronized.
        let shape = self.presence.remove_slot_shape_direct(slot);
        page.clear_present_slot(offset);
        ShortlistedClear {
            shape_changed: shape,
            block_emptied: REPORT_EMPTY && page.present_word(block_index_in_segment(slot)) == 0,
        }
    }

    pub(crate) fn allocated_page_count(&self) -> usize {
        self.pages.iter().count()
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_chunk_count(&self) -> usize {
        self.pages.chunk_count()
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_group_count(&self) -> usize {
        self.pages.group_count()
    }

    #[allow(dead_code)]
    pub(crate) fn directory_bytes(&self) -> usize {
        self.pages.allocated_bytes()
    }

    #[allow(dead_code)]
    pub(crate) fn page_bytes(&self) -> usize {
        self.pages
            .iter()
            .map(|(_, page)| page.allocated_bytes())
            .sum()
    }

    #[allow(dead_code)]
    pub(crate) fn allocated_bytes(&self) -> usize {
        self.directory_bytes() + self.page_bytes() + self.presence.allocated_bytes()
    }

    #[inline]
    pub(crate) fn insert_absent(&mut self, slot: usize, value: T) -> bool {
        debug_assert!(slot <= MAX_SLOT_INDEX);
        let offset = slot_index_in_segment(slot);

        let page = self.ensure_page(slot);
        page.write_absent(offset, value);
        self.presence.add_slot_shape_direct(slot)
    }

    pub(crate) fn insert_absent_run<S, I>(&mut self, slots: S, values: I) -> u64
    where
        S: Iterator<Item = usize>,
        I: IntoIterator<Item = T>,
    {
        let mut shape_changes = 0u64;
        let mut cached_segment = usize::MAX;
        let mut page: Option<&mut Page<T>> = None;
        let pages = &mut self.pages;
        let presence = &mut self.presence;

        for (slot, value) in slots.zip(values) {
            let segment = segment_index(slot);
            if cached_segment != segment {
                page = None;
                cached_segment = segment;
            }

            let page_ref = match page.take() {
                Some(page) => page,
                None => ensure_page_in(pages, slot),
            };
            page_ref.write_absent(slot_index_in_segment(slot), value);
            let base_slot_index = slot & !(SLOTS_PER_BLOCK - 1);
            if presence.add_mask_shape(base_slot_index, block_bit_mask(slot)) {
                shape_changes += 1;
            }
            page = Some(page_ref);
        }

        let _ = presence.take_shape_changed();
        shape_changes
    }

    pub(crate) fn set_run<I>(&mut self, items: I, previous: &mut Vec<Option<T>>) -> u64
    where
        I: IntoIterator<Item = (usize, T)>,
    {
        let mut shape_changes = 0u64;
        let mut cached_segment = usize::MAX;
        let mut page: Option<&mut Page<T>> = None;
        let pages = &mut self.pages;
        let presence = &mut self.presence;

        for (slot, value) in items {
            let segment = segment_index(slot);
            if cached_segment != segment {
                page = None;
                cached_segment = segment;
            }

            let present = presence.has(slot);
            let page_ref = match page.take() {
                Some(page) => page,
                None if present => page_mut_in(pages, slot)
                    .expect("presence bit without an allocated page"),
                None => ensure_page_in(pages, slot),
            };
            if present {
                let old = page_ref
                    .set(slot_index_in_segment(slot), value)
                    .expect("present slot has no initialized value");
                previous.push(Some(old));
            } else {
                let replaced = page_ref.set(slot_index_in_segment(slot), value);
                debug_assert!(replaced.is_none(), "set_run inserted over an initialized value");
                let base_slot_index = slot & !(SLOTS_PER_BLOCK - 1);
                if presence.add_mask_shape(base_slot_index, block_bit_mask(slot)) {
                    shape_changes += 1;
                }
                previous.push(None);
            }
            page = Some(page_ref);
        }

        let _ = presence.take_shape_changed();
        shape_changes
    }

    #[inline]
    fn ensure_page(&mut self, slot: usize) -> &mut Page<T> {
        ensure_page_in(&mut self.pages, slot)
    }

    #[inline]
    fn page_mut(&mut self, slot: usize) -> Option<&mut Page<T>> {
        page_mut_in(&mut self.pages, slot)
    }

    #[inline]
    pub(crate) fn page(&self, segment: usize) -> Option<&Page<T>> {
        self.pages.get(segment)
    }

    #[inline]
    pub(crate) fn page_for_segment(&self, chunk: usize, segment: usize) -> Option<&Page<T>> {
        self.page(chunk * SEGMENTS_PER_CHUNK + segment)
    }

    #[inline]
    pub(crate) fn page_and_presence_mut(
        &mut self,
        chunk: usize,
        segment: usize,
    ) -> Option<([u64; BLOCKS_PER_SEGMENT], &mut Page<T>)> {
        let page = self.pages.get_mut(chunk * SEGMENTS_PER_CHUNK + segment)?;
        let block_words = std::array::from_fn(|b| page.present_word(b));
        Some((block_words, page))
    }

    /// Returns segment presence words and a mutable page reference from `&self`.
    ///
    /// # Safety
    ///
    /// Caller must hold exclusive access to this column's pages (e.g. `&mut World`
    /// with disjoint component accesses verified by `check_access`) and must not
    /// alias the returned `&mut Page<T>` with any other borrow of this segment's page.
    #[allow(clippy::mut_from_ref)]
    #[inline]
    pub(crate) unsafe fn page_and_presence_mut_unchecked(
        &self,
        chunk: usize,
        segment: usize,
    ) -> Option<([u64; BLOCKS_PER_SEGMENT], &mut Page<T>)> {
        let ptr = self.pages.get_ptr_relaxed(chunk * SEGMENTS_PER_CHUNK + segment)?;
        // SAFETY: caller guarantees exclusive access to this page; `ptr` came from
        // `Box::into_raw` inside an `AtomicPtr` (`UnsafeCell`) and stays live until `Drop`.
        let page = unsafe { &mut *ptr };
        let block_words = std::array::from_fn(|b| page.present_word(b));
        Some((block_words, page))
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn presence(&self) -> &BlockPresence {
        &self.presence
    }
}

#[inline]
fn page_mut_in<T: Component>(
    pages: &mut StableSegments<Page<T>>,
    slot: usize,
) -> Option<&mut Page<T>> {
    pages.get_mut(segment_index(slot))
}

#[inline]
fn ensure_page_in<T: Component>(
    pages: &mut StableSegments<Page<T>>,
    slot: usize,
) -> &mut Page<T> {
    pages.get_or_init_mut(segment_index(slot), Page::new_boxed)
}

impl<T: Component> Column for ColumnData<T> {
    fn clear_slot(&mut self, slot: usize) -> bool {
        ColumnData::clear_slot(self, slot)
    }

    fn clear_block_no_drop(&mut self, base_slot: usize, mask: u64) -> ShortlistedClear {
        let Some(page) = page_mut_in(&mut self.pages, base_slot) else {
            return ShortlistedClear::default();
        };
        let block = block_index_in_segment(base_slot);
        let before = page.present_word(block);
        let removed = before & mask;
        if removed == 0 {
            return ShortlistedClear::default();
        }
        page.clear_block_no_drop(block, removed);
        let (_, shape_changed) = self.presence.remove_mask_direct(base_slot, removed);
        ShortlistedClear {
            shape_changed,
            block_emptied: before == removed,
        }
    }

    fn clear_shortlisted_slot(&mut self, slot: usize) -> ShortlistedClear {
        // A block shortlist can nominate this page for slots it never held.
        if slot <= MAX_SLOT_INDEX && self.presence.has_relaxed(slot) {
            self.clear_slot_inner::<true>(slot)
        } else {
            ShortlistedClear::default()
        }
    }

    fn presence(&self) -> &BlockPresence {
        &self.presence
    }

    fn allocated_page_count(&self) -> usize {
        ColumnData::allocated_page_count(self)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::storage::block::{MAX_SLOT_INDEX, SLOTS_PER_SEGMENT};

    impl Component for u64 {}

    #[derive(Debug)]
    struct Tracked {
        #[allow(dead_code)]
        value: u32,
        drops: Arc<AtomicUsize>,
    }

    impl Component for Tracked {}

    impl Drop for Tracked {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Tag;
    impl Component for Tag {}

    #[test]
    fn shortlist_clear_skips_absent_slots_and_preserves_shape_changes() {
        let mut column = ColumnData::new();
        let drops = Arc::new(AtomicUsize::new(0));
        for slot in 0..64 {
            column.insert_absent(slot, Tracked { value: slot as u32, drops: drops.clone() });
        }
        let mut entry = ColumnEntry::new(column);

        // This slot is in the same allocated page as all the live payloads.
        let absent = entry.clear_shortlisted_slot(64);
        assert!(!absent.shape_changed && !absent.block_emptied);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        let first = entry.clear_shortlisted_slot(7);
        assert!(first.shape_changed && !first.block_emptied);
        assert!(!entry.presence().has(7));
        assert!(!entry.clear_shortlisted_slot(7).block_emptied);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert!(entry.presence().has(8));
        for slot in (0..63).filter(|&slot| slot != 7) {
            assert!(!entry.clear_shortlisted_slot(slot).block_emptied);
        }
        assert!(entry.clear_shortlisted_slot(63).block_emptied);
        assert_eq!(drops.load(Ordering::SeqCst), 64);
        assert_eq!(entry.allocated_page_count(), 1);
    }

    #[test]
    fn set_get_remove_round_trips_across_pages() {
        let slots = [
            0,
            63,
            64,
            255,
            256,
            4095,
            4096,
            4096 * 2 + SLOTS_PER_SEGMENT + 64 + 1,
            MAX_SLOT_INDEX,
        ];
        let mut column = ColumnData::<u64>::new();

        for (n, &slot) in slots.iter().enumerate() {
            assert_eq!(column.set(slot, n as u64 + 1), None);
            assert_eq!(column.get(slot), Some(&(n as u64 + 1)));
            assert!(column.contains(slot));
        }

        assert_eq!(column.allocated_page_count(), 6);

        for (n, &slot) in slots.iter().enumerate() {
            assert_eq!(column.take(slot), Some(n as u64 + 1));
            assert_eq!(column.get(slot), None);
            assert!(!column.contains(slot));
        }

        assert_eq!(column.allocated_page_count(), 6, "pages stay allocated for reuse");
    }

    #[test]
    fn page_data_does_not_move_when_the_directory_grows() {
        let mut column = ColumnData::<u64>::new();
        column.set(0, 42);

        let before = std::ptr::from_ref(column.get(0).expect("slot 0 is present"));
        for slot in [SLOTS_PER_SEGMENT, 4096, 65_536, MAX_SLOT_INDEX] {
            column.set(slot, slot as u64);
        }
        let after = std::ptr::from_ref(column.get(0).expect("slot 0 is present"));
        assert_eq!(before, after, "page data moved while the directory grew");

        *column.get_mut(0).expect("slot 0 is present") = 99;
        assert_eq!(column.get(0), Some(&99));
    }

    #[test]
    fn dropping_the_column_drops_only_initialized_values_once() {
        let drops = Arc::new(AtomicUsize::new(0));
        {
            let mut column = ColumnData::<Tracked>::new();
            column.set(0, Tracked { value: 1, drops: drops.clone() });
            column.set(64, Tracked { value: 2, drops: drops.clone() });
            column.set(64, Tracked { value: 3, drops: drops.clone() });
            assert_eq!(drops.load(Ordering::SeqCst), 1);

            let taken = column.take(0).expect("slot 0 is present");
            assert_eq!(drops.load(Ordering::SeqCst), 1);
            drop(taken);
            assert_eq!(drops.load(Ordering::SeqCst), 2);

            column.set(4096, Tracked { value: 4, drops: drops.clone() });
            assert_eq!(drops.load(Ordering::SeqCst), 2);
        }
        assert_eq!(drops.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn zst_components_round_trip() {
        let mut column = ColumnData::<Tag>::new();
        assert!(column.set(0, Tag).is_none());
        assert!(column.set(0, Tag).is_some(), "ZST overwrite");
        assert!(column.contains(0));
    }
}
