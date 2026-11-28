//! Fixed-slot 256-entry IBH component page.
//!
//! Values live at their fixed logical offset `0..256` inside `[MaybeUninit<T>; 256]`.
//! A 4x64-bit presence mask tracks initialization; all mutations require `&mut Page<T>`.

#![deny(unsafe_op_in_unsafe_fn)]

use std::alloc::{Layout, alloc, handle_alloc_error};
use std::mem::{MaybeUninit, needs_drop, size_of};
use std::ptr::addr_of_mut;

use super::block::{BLOCKS_PER_SEGMENT, SLOTS_PER_BLOCK, SLOTS_PER_SEGMENT};

/// One immovable 256-slot IBH component page.
pub(crate) struct Page<T> {
    slots: [MaybeUninit<T>; SLOTS_PER_SEGMENT],
    present: [u64; BLOCKS_PER_SEGMENT],
}

// SAFETY: Every slot indicated by `present` holds an initialized `T`, so shared
// access across threads is sound when `T: Sync`.
unsafe impl<T: Send + Sync> Sync for Page<T> {}
// SAFETY: Owning `Page<T>` exclusively allows moving it across threads when `T: Send`.
unsafe impl<T: Send> Send for Page<T> {}

impl<T> Page<T> {
    /// Allocates an empty page directly on the heap without placing
    /// `[MaybeUninit<T>; 256]` on the stack or zeroing uninitialized slots.
    pub(crate) fn new_boxed() -> Box<Self> {
        let layout = Layout::new::<Self>();
        debug_assert!(layout.size() > 0);
        // SAFETY: `layout` has non-zero size and proper alignment for `Page<T>`.
        let raw = unsafe { alloc(layout) }.cast::<Self>();
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        // SAFETY: `raw` is valid for writes of `Page<T>`; `slots` needs no init
        // and `present` is initialized via `ptr::write`.
        unsafe {
            addr_of_mut!((*raw).present).write([0; BLOCKS_PER_SEGMENT]);
            Box::from_raw(raw)
        }
    }

    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self {
            slots: [const { MaybeUninit::uninit() }; SLOTS_PER_SEGMENT],
            present: [0; BLOCKS_PER_SEGMENT],
        }
    }

    #[inline]
    pub(crate) fn present_word(&self, block: usize) -> u64 {
        self.present[block]
    }

    pub(crate) fn clear_block_no_drop(&mut self, block: usize, mask: u64) {
        assert!(!needs_drop::<T>());
        self.present[block] &= !mask;
    }

    #[inline]
    pub(crate) fn is_present(&self, offset: usize) -> bool {
        if offset >= SLOTS_PER_SEGMENT {
            return false;
        }
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        (self.present[offset / SLOTS_PER_BLOCK] & bit) != 0
    }

    #[inline]
    pub(crate) fn base_ptr(&self) -> *const T {
        self.slots.as_ptr().cast::<T>()
    }

    #[inline]
    fn slot_ptr(&self, offset: usize) -> *const MaybeUninit<T> {
        debug_assert!(offset < SLOTS_PER_SEGMENT);
        // SAFETY: `offset < SLOTS_PER_SEGMENT`, and `self.slots.as_ptr()` retains
        // provenance over the full 256-slot array.
        unsafe { self.slots.as_ptr().add(offset) }
    }

    /// Borrows an initialized slot immutably.
    #[cfg(test)]
    #[inline]
    pub(crate) fn slot_ref(&self, offset: usize) -> Option<&T> {
        if !self.is_present(offset) {
            return None;
        }
        // SAFETY: `is_present` proved initialization.
        Some(unsafe { (*self.slot_ptr(offset)).assume_init_ref() })
    }

    /// Borrows an initialized slot immutably without re-reading `self.present`.
    ///
    /// # Safety
    ///
    /// Caller must guarantee `offset < SLOTS_PER_SEGMENT` and that the slot is initialized.
    #[inline]
    pub(crate) unsafe fn slot_ref_unchecked(&self, offset: usize) -> &T {
        debug_assert!(offset < SLOTS_PER_SEGMENT);
        debug_assert!(self.is_present(offset));
        // SAFETY: caller guarantees `offset` is in bounds and initialized.
        unsafe { (*self.slot_ptr(offset)).assume_init_ref() }
    }

    /// Borrows an initialized slot mutably with exclusive `&mut self` access,
    /// without re-reading `self.present`.
    ///
    /// # Safety
    ///
    /// Caller must guarantee `offset < SLOTS_PER_SEGMENT` and that the slot is
    /// initialized.
    #[inline]
    pub(crate) unsafe fn slot_mut_unchecked(&mut self, offset: usize) -> &mut T {
        debug_assert!(offset < SLOTS_PER_SEGMENT);
        debug_assert!(self.is_present(offset));
        // SAFETY: caller guarantees `offset` is in bounds and initialized, and
        // `&mut self` prevents aliasing.
        unsafe { self.slots[offset].assume_init_mut() }
    }

    /// Returns a contiguous immutable slice over `start..start + len`.
    #[cfg(test)]
    #[inline]
    pub(crate) unsafe fn slice_unchecked(&self, start: usize, len: usize) -> &[T] {
        debug_assert!(start <= SLOTS_PER_SEGMENT && len <= SLOTS_PER_SEGMENT - start);
        if len == 0 {
            return &[];
        }
        // SAFETY: `self.base_ptr()` retains full-array provenance; caller guarantees
        // every slot in `start..start + len` is initialized.
        let base = unsafe { self.base_ptr().add(start) };
        unsafe { std::slice::from_raw_parts(base, len) }
    }

    /// Writes `value` into a slot known to be absent with exclusive access.
    #[inline]
    pub(crate) fn write_absent(&mut self, offset: usize, value: T) {
        assert!(
            offset < SLOTS_PER_SEGMENT,
            "page offset {offset} exceeds {SLOTS_PER_SEGMENT}"
        );
        let word = &mut self.present[offset / SLOTS_PER_BLOCK];
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        debug_assert!((*word & bit) == 0, "write_absent overwrote an initialized value");
        self.slots[offset].write(value);
        *word |= bit;
    }

    /// Removes and drops the value at `offset` in place with exclusive access,
    /// avoiding reading payload memory when `!needs_drop::<T>()`.
    #[cfg(test)]
    #[inline]
    pub(crate) fn clear_slot(&mut self, offset: usize) -> bool {
        if offset >= SLOTS_PER_SEGMENT {
            return false;
        }
        let word = &mut self.present[offset / SLOTS_PER_BLOCK];
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        if (*word & bit) == 0 {
            return false;
        }
        *word &= !bit;
        if needs_drop::<T>() {
            // SAFETY: bit was set so `slot` was initialized; bit is now cleared
            // and `&mut self` prevents aliasing.
            unsafe { self.slots[offset].assume_init_drop() };
        }
        true
    }

    /// Removes and drops a slot that the caller already verified is present.
    #[inline]
    pub(crate) fn clear_present_slot(&mut self, offset: usize) {
        debug_assert!(offset < SLOTS_PER_SEGMENT);
        let word = &mut self.present[offset / SLOTS_PER_BLOCK];
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        debug_assert!((*word & bit) != 0, "clear_present_slot called on absent slot");
        *word &= !bit;
        if needs_drop::<T>() {
            // SAFETY: caller verified presence; bit is now cleared and `&mut self` prevents aliasing.
            unsafe { self.slots[offset].assume_init_drop() };
        }
    }

    /// Stores `value` at `offset` with exclusive access, returning any replaced value.
    #[inline]
    pub(crate) fn set(&mut self, offset: usize, value: T) -> Option<T> {
        assert!(
            offset < SLOTS_PER_SEGMENT,
            "page offset {offset} exceeds {SLOTS_PER_SEGMENT}"
        );
        let word = &mut self.present[offset / SLOTS_PER_BLOCK];
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        let slot = &mut self.slots[offset];
        if (*word & bit) != 0 {
            // SAFETY: bit is set so `slot` is initialized.
            Some(std::mem::replace(unsafe { slot.assume_init_mut() }, value))
        } else {
            slot.write(value);
            *word |= bit;
            None
        }
    }

    /// Removes and returns the value at `offset` with exclusive access.
    #[inline]
    pub(crate) fn take(&mut self, offset: usize) -> Option<T> {
        if offset >= SLOTS_PER_SEGMENT {
            return None;
        }
        let word = &mut self.present[offset / SLOTS_PER_BLOCK];
        let bit = 1u64 << (offset % SLOTS_PER_BLOCK);
        if (*word & bit) == 0 {
            return None;
        }
        *word &= !bit;
        // SAFETY: bit was set so `slot` was initialized; bit is now cleared.
        Some(unsafe { self.slots[offset].assume_init_read() })
    }

    /// Exclusive base pointer for `MutPageFetch`.
    #[inline]
    pub(crate) fn slots_mut_ptr(&mut self) -> *mut MaybeUninit<T> {
        self.slots.as_mut_ptr()
    }

    pub(crate) fn allocated_bytes(&self) -> usize {
        size_of::<Self>()
    }

    #[cfg(test)]
    pub(crate) fn get(&self, offset: usize) -> Option<&T> {
        self.slot_ref(offset)
    }

    #[cfg(test)]
    pub(crate) fn slice(&self, start: usize, len: usize) -> Option<&[T]> {
        if start > SLOTS_PER_SEGMENT || len > SLOTS_PER_SEGMENT - start {
            return None;
        }
        for offset in start..start + len {
            if !self.is_present(offset) {
                return None;
            }
        }
        // SAFETY: every slot in `start..start + len` was verified present.
        Some(unsafe { self.slice_unchecked(start, len) })
    }
}

impl<T> Drop for Page<T> {
    fn drop(&mut self) {
        if !needs_drop::<T>() {
            return;
        }
        struct DropRemaining<'a, T> {
            slots: &'a mut [MaybeUninit<T>; SLOTS_PER_SEGMENT],
            words: [u64; BLOCKS_PER_SEGMENT],
            block: usize,
        }
        impl<T> DropRemaining<'_, T> {
            fn drain(&mut self) {
                while self.block < BLOCKS_PER_SEGMENT {
                    let word = &mut self.words[self.block];
                    while *word != 0 {
                        let bit = word.trailing_zeros() as usize;
                        *word &= *word - 1;
                        let offset = self.block * SLOTS_PER_BLOCK + bit;
                        // SAFETY: every set bit in `words` is an initialized slot
                        // that has not yet been dropped; clearing the bit before
                        // `assume_init_drop` ensures unwind never double-drops it.
                        unsafe { self.slots[offset].assume_init_drop() };
                    }
                    self.block += 1;
                }
            }
        }
        impl<T> Drop for DropRemaining<'_, T> {
            fn drop(&mut self) {
                // If an earlier slot's `Drop` panicked, keep draining the rest.
                self.drain();
            }
        }

        let words = std::mem::replace(&mut self.present, [0; BLOCKS_PER_SEGMENT]);
        let mut guard = DropRemaining {
            slots: &mut self.slots,
            words,
            block: 0,
        };
        guard.drain();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_page_reads_return_each_slot_payload_and_reject_offset_256() {
        let mut page = Page::new();
        for offset in 0..SLOTS_PER_SEGMENT {
            page.set(offset, offset as u32 * 3 + 1);
        }
        for offset in 0..SLOTS_PER_SEGMENT {
            assert_eq!(page.get(offset), Some(&(offset as u32 * 3 + 1)));
        }
        assert_eq!(page.get(SLOTS_PER_SEGMENT), None);
        assert_eq!(page.get(usize::MAX), None);
    }

    #[test]
    fn partial_page_and_contiguous_slices_never_cross_holes() {
        let mut page = Page::new();
        page.set(1, 10);
        page.set(2, 11);
        page.set(4, 13);

        assert_eq!(page.slice(1, 3), None);
        assert_eq!(page.slice(1, 2), Some(&[10, 11][..]));
        assert_eq!(page.slice(2, 1), Some(&[11][..]));
        assert_eq!(page.slice(4, 1), Some(&[13][..]));
        assert_eq!(page.slice(0, 0), Some(&[][..]));
        assert_eq!(page.slice(SLOTS_PER_SEGMENT, 0), Some(&[][..]));
    }

    #[test]
    fn cross_block_slice_is_contiguous_in_place() {
        let mut page = Page::new();
        for offset in 60..70 {
            page.set(offset, offset as u64);
        }
        let run = page.slice(60, 10).unwrap();
        assert_eq!(run.len(), 10);
        assert_eq!((run[0], run[9]), (60, 69));
    }

    #[test]
    fn drop_drops_only_initialized_slots_once() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Payload(Arc<AtomicUsize>);
        impl Drop for Payload {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let mut page = Page::new_boxed();
        page.set(0, Payload(drops.clone()));
        page.set(255, Payload(drops.clone()));
        let removed = page.take(0);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        drop(removed);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        page.set(127, Payload(drops.clone()));
        drop(page);
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn clear_slot_handles_pod_and_drop_payloads_and_double_clear() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut pod = Page::new_boxed();
        pod.write_absent(5, 42u32);
        assert!(pod.is_present(5));
        assert!(pod.clear_slot(5));
        assert!(!pod.is_present(5));
        assert!(!pod.clear_slot(5));
        assert!(!pod.clear_slot(SLOTS_PER_SEGMENT));

        struct Payload(Arc<AtomicUsize>);
        impl Drop for Payload {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let mut tracked = Page::new_boxed();
        tracked.write_absent(10, Payload(drops.clone()));
        assert!(tracked.clear_slot(10));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        assert!(!tracked.clear_slot(10));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }
}
