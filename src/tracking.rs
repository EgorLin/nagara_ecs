//! Change-tracking masks, ticks, and the per-type bitmap ring.
//!
//! A tracked type keeps one bitmap word per 64-slot block per band per retained
//! change tick. Words are allocated per segment on first use, so an untracked
//! type allocates nothing and a sparse world allocates only the segments it
//! touches.

#![forbid(unsafe_code)]

use std::ops::BitOr;

use crate::ComponentId;
use crate::storage::{
    BLOCKS_PER_SEGMENT, SEGMENTS_PER_CHUNK, block_bit_mask, block_index_in_segment,
    segment_index,
};

/// One or more change bands selected for a component type.
///
/// Bands are independent bits, not a net state: a type can report more than one
/// band in the same window. Combine bands with [`TrackMask::union`] or `|`.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Hash)]
pub struct TrackMask(u8);

impl TrackMask {
    /// No bands selected: the type is not tracked.
    pub const EMPTY: Self = TrackMask(0);
    /// The component or tag became present.
    pub const ADDED: Self = TrackMask(1 << 0);
    /// The component value changed.
    pub const CHANGED: Self = TrackMask(1 << 1);
    /// The component or tag became absent while the entity stayed alive.
    pub const DELETED: Self = TrackMask(1 << 2);

    /// No bands selected: the type is not tracked.
    pub const fn empty() -> Self {
        Self::EMPTY
    }

    /// Returns `true` when no band is selected.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` when every bit in `other` is selected in `self`.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns `true` when `self` and `other` share at least one band.
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Returns the union of both masks.
    pub const fn union(self, other: Self) -> Self {
        TrackMask(self.0 | other.0)
    }
}

impl BitOr for TrackMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

/// Change write counter owned by a [`crate::World`].
///
/// This is a distinct counter from [`crate::Tick`]: there is no conversion
/// between them. The write counter advances once at [`crate::World::begin_step`];
/// writes made during a step stamp the new value. [`crate::World::end_step`]
/// commits that value as visible, and [`crate::World::begin_step`] also commits
/// it idempotently before advancing. A write therefore becomes visible only
/// after `end_step` (or the next `begin_step`), never inside the step that made
/// it.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ChangeTick(u64);

impl ChangeTick {
    /// The authored state before the first step.
    pub const ZERO: ChangeTick = ChangeTick(0);

    /// Raw change tick.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Saturating subtraction, used to derive the inclusive window start.
    #[inline]
    pub const fn saturating_sub(self, ticks: u64) -> ChangeTick {
        ChangeTick(self.0.saturating_sub(ticks))
    }

    pub(crate) fn next(self) -> ChangeTick {
        ChangeTick(
            self.0
                .checked_add(1)
                .expect("change tick overflowed u64"),
        )
    }
}

/// The half-open change interval `(from, to]` a query observes.
///
/// `from` is exclusive and `to` is inclusive. When the requested interval is
/// longer than the 64-tick retention ring, it is clamped to the oldest retained
/// tick and `missed` reports exactly how many older ticks were dropped. A
/// window is never longer than the retained ring, so scanning it is bounded.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub struct ChangeWindow {
    from: ChangeTick,
    to: ChangeTick,
    missed: u64,
}

impl ChangeWindow {
    /// Builds a window over `(from, to]`, clamping it to the retained ticks.
    ///
    /// When `from >= to` the window is empty. The clamp counts ticks, so a
    /// window covering exactly `CHANGE_RETENTION` (64) ticks has `missed == 0`.
    pub const fn new(from: ChangeTick, to: ChangeTick) -> Self {
        if from.0 >= to.0 {
            return ChangeWindow {
                from: to,
                to,
                missed: 0,
            };
        }
        let span = to.0 - from.0;
        if span > CHANGE_RETENTION as u64 {
            let clamped = ChangeTick(to.0 - CHANGE_RETENTION as u64);
            return ChangeWindow {
                from: clamped,
                to,
                missed: clamped.0 - from.0,
            };
        }
        ChangeWindow {
            from,
            to,
            missed: 0,
        }
    }

    /// The exclusive start of the window.
    #[inline]
    pub const fn from(self) -> ChangeTick {
        self.from
    }

    /// The inclusive end of the window.
    #[inline]
    pub const fn to(self) -> ChangeTick {
        self.to
    }

    /// The number of older ticks dropped by the retention clamp.
    #[inline]
    pub const fn missed(self) -> u64 {
        self.missed
    }

    /// Returns `true` when the window covers no change tick.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.from.0 >= self.to.0
    }

}

impl Default for ChangeWindow {
    fn default() -> Self {
        ChangeWindow {
            from: ChangeTick::ZERO,
            to: ChangeTick::ZERO,
            missed: 0,
        }
    }
}

/// The ticks retained by a window, bounded by the ring size.
#[inline]
fn window_ticks(from: ChangeTick, to: ChangeTick) -> std::ops::RangeInclusive<u64> {
    debug_assert!(
        to.get().saturating_sub(from.get()) <= CHANGE_RETENTION as u64,
        "change window exceeds the retained ring"
    );
    if from.get() >= to.get() {
        #[allow(clippy::reversed_empty_ranges)]
        return 1..=0;
    }
    (from.get() + 1)..=to.get()
}

/// A single change band used by the storage ring.
#[allow(dead_code)]
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(crate) enum ChangeBand {
    Added,
    Changed,
    Deleted,
}

impl ChangeBand {
    pub(crate) const COUNT: usize = 3;

    #[inline]
    pub(crate) const fn index(self) -> usize {
        match self {
            ChangeBand::Added => 0,
            ChangeBand::Changed => 1,
            ChangeBand::Deleted => 2,
        }
    }

    #[inline]
    pub(crate) const fn mask(self) -> TrackMask {
        match self {
            ChangeBand::Added => TrackMask::ADDED,
            ChangeBand::Changed => TrackMask::CHANGED,
            ChangeBand::Deleted => TrackMask::DELETED,
        }
    }
}

pub(crate) const CHANGE_RETENTION: usize = 8;

/// A segment whose tick slot was never written.
const UNSTAMPED: u64 = u64::MAX;

#[inline]
fn tick_index(tick: u64) -> usize {
    (tick % CHANGE_RETENTION as u64) as usize
}

/// Retained marks for one 256-slot segment and one tracked type.
struct SegmentChanges {
    /// The tick actually stored in each ring slot, or [`UNSTAMPED`].
    ///
    /// A wrapped ring slot is masked by this stamp, so old marks cannot surface
    /// under a newer tick even before the slot is rewritten.
    stamps: [u64; CHANGE_RETENTION],
    /// `words[tick slot][band][block in segment]`.
    words: [[[u64; BLOCKS_PER_SEGMENT]; ChangeBand::COUNT]; CHANGE_RETENTION],
}

#[allow(dead_code)]
impl SegmentChanges {
    fn new() -> Self {
        SegmentChanges {
            stamps: [UNSTAMPED; CHANGE_RETENTION],
            words: [[[0; BLOCKS_PER_SEGMENT]; ChangeBand::COUNT]; CHANGE_RETENTION],
        }
    }

    fn ensure_tick(&mut self, tick: u64) {
        let tick_index = tick_index(tick);
        if self.stamps[tick_index] != tick {
            self.words[tick_index] = [[0; BLOCKS_PER_SEGMENT]; ChangeBand::COUNT];
            self.stamps[tick_index] = tick;
        }
    }

    fn mark(&mut self, tick: u64, slot: usize, band: ChangeBand) {
        self.ensure_tick(tick);
        let tick_index = tick_index(tick);
        self.words[tick_index][band.index()][block_index_in_segment(slot)] |=
            block_bit_mask(slot);
    }

    fn mark_block(&mut self, tick: u64, slot: usize, band: ChangeBand) {
        self.ensure_tick(tick);
        let tick_index = tick_index(tick);
        self.words[tick_index][band.index()][block_index_in_segment(slot)] |= u64::MAX;
    }

    fn word(&self, tick: u64, slot: usize, band: ChangeBand) -> u64 {
        let tick_index = tick_index(tick);
        if self.stamps[tick_index] != tick {
            return 0;
        }
        self.words[tick_index][band.index()][block_index_in_segment(slot)]
    }

    fn has(&self, tick: u64, slot: usize, band: ChangeBand) -> bool {
        self.word(tick, slot, band) & block_bit_mask(slot) != 0
    }

    fn clear_slot(&mut self, slot: usize) {
        let block_index = block_index_in_segment(slot);
        let bit = block_bit_mask(slot);
        for tick_index in 0..CHANGE_RETENTION {
            for band in 0..ChangeBand::COUNT {
                self.words[tick_index][band][block_index] &= !bit;
            }
        }
    }
}

/// One type's ring of per-segment bitmap blocks.
pub(crate) struct TrackRing {
    segments: Vec<Option<Box<SegmentChanges>>>,
}

#[allow(dead_code)]
impl TrackRing {
    fn new() -> Self {
        TrackRing {
            segments: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.segments.clear();
    }

    fn mark(&mut self, tick: u64, slot: usize, band: ChangeBand) {
        self.segment_mut(slot).mark(tick, slot, band);
    }

    fn mark_block(&mut self, tick: u64, slot: usize, band: ChangeBand) {
        self.segment_mut(slot).mark_block(tick, slot, band);
    }

    fn has(&self, tick: u64, slot: usize, band: ChangeBand) -> bool {
        self.segments
            .get(segment_index(slot))
            .and_then(Option::as_deref)
            .is_some_and(|changes| changes.has(tick, slot, band))
    }

    fn word(&self, tick: u64, slot: usize, band: ChangeBand) -> u64 {
        self.segments
            .get(segment_index(slot))
            .and_then(Option::as_deref)
            .map_or(0, |changes| changes.word(tick, slot, band))
    }

    fn clear_slot(&mut self, slot: usize) {
        if let Some(Some(changes)) = self.segments.get_mut(segment_index(slot)) {
            changes.clear_slot(slot);
        }
    }

    fn window_word(
        &self,
        slot: usize,
        from: ChangeTick,
        to: ChangeTick,
        band: ChangeBand,
    ) -> u64 {
        let mut word = 0;
        for tick in window_ticks(from, to) {
            word |= self.word(tick, slot, band);
        }
        word
    }

    fn window_segment_words(
        &self,
        segment: usize,
        from: ChangeTick,
        to: ChangeTick,
        band: ChangeBand,
    ) -> [u64; BLOCKS_PER_SEGMENT] {
        let mut out = [0; BLOCKS_PER_SEGMENT];
        let Some(changes) = self.segments.get(segment).and_then(Option::as_deref) else {
            return out;
        };
        for tick in window_ticks(from, to) {
            let tick_index = tick_index(tick);
            if changes.stamps[tick_index] != tick {
                continue;
            }
            for (word, stored) in out
                .iter_mut()
                .zip(changes.words[tick_index][band.index()].iter())
            {
                *word |= *stored;
            }
        }
        out
    }

    fn window_chunk_mask(
        &self,
        chunk: usize,
        from: ChangeTick,
        to: ChangeTick,
        band: ChangeBand,
    ) -> u64 {
        let mut mask = 0;
        let first_segment = chunk * SEGMENTS_PER_CHUNK;
        for segment_in_chunk in 0..SEGMENTS_PER_CHUNK {
            let words = self.window_segment_words(
                first_segment + segment_in_chunk,
                from,
                to,
                band,
            );
            for (block, word) in words.iter().enumerate() {
                if *word != 0 {
                    mask |= 1u64 << (segment_in_chunk * BLOCKS_PER_SEGMENT + block);
                }
            }
        }
        mask
    }

    fn segment_mut(&mut self, slot: usize) -> &mut SegmentChanges {
        let segment_index = segment_index(slot);
        if self.segments.len() <= segment_index {
            self.segments.resize_with(segment_index + 1, || None);
        }
        self.segments[segment_index].get_or_insert_with(|| Box::new(SegmentChanges::new()))
    }

    #[cfg(test)]
    fn allocated_segment_count(&self) -> usize {
        self.segments.iter().filter(|segment| segment.is_some()).count()
    }

    #[cfg(test)]
    fn segment_vec_len(&self) -> usize {
        self.segments.len()
    }
}

/// Per-world change counters and tracked-type rings.
#[derive(Default)]
pub(crate) struct TrackingState {
    write: ChangeTick,
    visible: ChangeTick,
    rings: Vec<Option<Box<TrackRing>>>,
}

impl TrackingState {
    pub(crate) fn write_tick(&self) -> ChangeTick {
        self.write
    }

    pub(crate) fn visible_tick(&self) -> ChangeTick {
        self.visible
    }

    pub(crate) fn begin_step(&mut self) {
        self.visible = self.write;
        self.write = self.write.next();
    }

    pub(crate) fn end_step(&mut self) {
        self.visible = self.write;
    }

    /// Replaces a type's ring when its mask changes; an empty mask drops it.
    pub(crate) fn set_mask(&mut self, id: ComponentId, mask: TrackMask) {
        let index = id.index();
        if self.rings.len() <= index {
            self.rings.resize_with(index + 1, || None);
        }
        if mask.is_empty() {
            self.rings[index] = None;
            return;
        }
        match &mut self.rings[index] {
            Some(ring) => ring.clear(),
            None => self.rings[index] = Some(Box::new(TrackRing::new())),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn mark(&mut self, id: ComponentId, slot: usize, band: ChangeBand) {
        if let Some(ring) = self.rings.get_mut(id.index()).and_then(Option::as_mut) {
            ring.mark(self.write.get(), slot, band);
        }
    }

    #[allow(dead_code)]
    pub(crate) fn mark_block(&mut self, id: ComponentId, slot: usize, band: ChangeBand) {
        if let Some(ring) = self.rings.get_mut(id.index()).and_then(Option::as_mut) {
            ring.mark_block(self.write.get(), slot, band);
        }
    }

    pub(crate) fn clear_slot(&mut self, slot: usize) {
        for ring in self.rings.iter_mut().flatten() {
            ring.clear_slot(slot);
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn is_marked(
        &self,
        id: ComponentId,
        slot: usize,
        tick: ChangeTick,
        band: ChangeBand,
    ) -> bool {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .is_some_and(|ring| ring.has(tick.get(), slot, band))
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn block_word(
        &self,
        id: ComponentId,
        slot: usize,
        tick: ChangeTick,
        band: ChangeBand,
    ) -> u64 {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or(0, |ring| ring.word(tick.get(), slot, band))
    }

    #[inline]
    pub(crate) fn window_word(
        &self,
        id: ComponentId,
        slot: usize,
        window: ChangeWindow,
        band: ChangeBand,
    ) -> u64 {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or(0, |ring| {
                ring.window_word(slot, window.from(), window.to(), band)
            })
    }

    #[inline]
    pub(crate) fn window_has(
        &self,
        id: ComponentId,
        slot: usize,
        window: ChangeWindow,
        band: ChangeBand,
    ) -> bool {
        self.window_word(id, slot, window, band) & block_bit_mask(slot) != 0
    }

    #[inline]
    pub(crate) fn window_segment_words(
        &self,
        id: ComponentId,
        segment: usize,
        window: ChangeWindow,
        band: ChangeBand,
    ) -> [u64; BLOCKS_PER_SEGMENT] {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or([0; BLOCKS_PER_SEGMENT], |ring| {
                ring.window_segment_words(segment, window.from(), window.to(), band)
            })
    }

    #[inline]
    pub(crate) fn window_chunk_mask(
        &self,
        id: ComponentId,
        chunk: usize,
        window: ChangeWindow,
        band: ChangeBand,
    ) -> u64 {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or(0, |ring| {
                ring.window_chunk_mask(chunk, window.from(), window.to(), band)
            })
    }

    #[cfg(test)]
    pub(crate) fn allocated_segment_count(&self, id: ComponentId) -> usize {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or(0, TrackRing::allocated_segment_count)
    }

    #[cfg(test)]
    pub(crate) fn segment_vec_len(&self, id: ComponentId) -> usize {
        self.rings
            .get(id.index())
            .and_then(Option::as_deref)
            .map_or(0, TrackRing::segment_vec_len)
    }
}

#[derive(Default)]
pub(crate) struct WorldTracking {
    state: std::sync::Mutex<TrackingState>,
    has_rings: std::sync::atomic::AtomicBool,
}

macro_rules! tracking_methods {
    ($(fn $name:ident($($arg:ident: $kind:ty),*) $(-> $ret:ty)?;)*) => {
        $(
            #[allow(dead_code)]
            pub(crate) fn $name(&self, $($arg: $kind),*) $(-> $ret)? {
                self.state.lock().unwrap_or_else(|error| error.into_inner()).$name($($arg),*)
            }
        )*
    };
}

impl WorldTracking {
    pub(crate) fn exclusive(&mut self) -> &mut TrackingState {
        self.state.get_mut().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn set_mask(&self, id: ComponentId, mask: TrackMask) {
        if !mask.is_empty() {
            self.has_rings.store(true, std::sync::atomic::Ordering::Release);
        }
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .set_mask(id, mask);
    }

    pub(crate) fn mark(&self, id: ComponentId, slot: usize, band: ChangeBand) {
        self.has_rings.store(true, std::sync::atomic::Ordering::Release);
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .mark(id, slot, band);
    }

    pub(crate) fn mark_block(&self, id: ComponentId, slot: usize, band: ChangeBand) {
        self.has_rings.store(true, std::sync::atomic::Ordering::Release);
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .mark_block(id, slot, band);
    }

    #[inline]
    pub(crate) fn is_active(&self) -> bool {
        self.has_rings.load(std::sync::atomic::Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn is_active_mut(&mut self) -> bool {
        *self.has_rings.get_mut()
    }

    tracking_methods! {
        fn begin_step();
        fn end_step();
        fn write_tick() -> ChangeTick;
        fn visible_tick() -> ChangeTick;
        fn is_marked(id: ComponentId, slot: usize, tick: ChangeTick, band: ChangeBand) -> bool;
        fn block_word(id: ComponentId, slot: usize, tick: ChangeTick, band: ChangeBand) -> u64;
        fn window_has(id: ComponentId, slot: usize, window: ChangeWindow, band: ChangeBand) -> bool;
        fn window_chunk_mask(id: ComponentId, chunk: usize, window: ChangeWindow, band: ChangeBand) -> u64;
        fn window_segment_words(id: ComponentId, segment: usize, window: ChangeWindow, band: ChangeBand) -> [u64; BLOCKS_PER_SEGMENT];
    }

    #[cfg(test)]
    tracking_methods! {
        fn allocated_segment_count(id: ComponentId) -> usize;
        fn segment_vec_len(id: ComponentId) -> usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_mask_helpers_compose_bands() {
        let added_and_changed = TrackMask::ADDED.union(TrackMask::CHANGED);

        assert!(TrackMask::default().is_empty());
        assert!(TrackMask::empty().is_empty());
        assert_eq!(TrackMask::empty(), TrackMask::EMPTY);
        assert!(!added_and_changed.is_empty());
        assert!(added_and_changed.contains(TrackMask::ADDED));
        assert!(added_and_changed.contains(TrackMask::CHANGED));
        assert!(!added_and_changed.contains(TrackMask::DELETED));
        assert!(added_and_changed.intersects(TrackMask::ADDED));
        assert!(!added_and_changed.intersects(TrackMask::DELETED));
        assert_eq!(
            TrackMask::ADDED | TrackMask::DELETED,
            TrackMask::ADDED.union(TrackMask::DELETED)
        );
        assert!(added_and_changed.contains(TrackMask::empty()));
    }

    #[test]
    fn change_tick_is_copy_ord_hash_and_eight_bytes() {
        fn assert_traits<T: Copy + Eq + Ord + std::hash::Hash + Default>() {}

        assert_traits::<ChangeTick>();
        assert_eq!(std::mem::size_of::<ChangeTick>(), 8);
        assert_eq!(ChangeTick::default(), ChangeTick::ZERO);
        assert_eq!(ChangeTick(4).next(), ChangeTick(5));
    }

    #[test]
    fn ring_marks_are_visible_only_for_the_stamped_tick() {
        let mut ring = TrackRing::new();

        ring.mark(1, 5, ChangeBand::Changed);
        assert!(ring.has(1, 5, ChangeBand::Changed));
        assert!(!ring.has(2, 5, ChangeBand::Changed));
        assert!(!ring.has(1, 6, ChangeBand::Changed));
        assert!(!ring.has(1, 5, ChangeBand::Added));
    }

    #[test]
    fn ring_wraps_at_retention_and_masks_the_wrapped_tick() {
        let mut ring = TrackRing::new();

        for tick in 1..=CHANGE_RETENTION as u64 {
            ring.mark(tick, 5, ChangeBand::Added);
        }
        assert!(ring.has(1, 5, ChangeBand::Added));

        let wrapped = CHANGE_RETENTION as u64 + 1;
        assert_eq!(tick_index(wrapped), tick_index(1));
        ring.mark(wrapped, 5, ChangeBand::Added);

        assert!(
            !ring.has(1, 5, ChangeBand::Added),
            "the wrapped ring slot must not expose the older tick"
        );
        assert!(ring.has(wrapped, 5, ChangeBand::Added));
        for tick in 2..=CHANGE_RETENTION as u64 {
            assert!(ring.has(tick, 5, ChangeBand::Added));
        }
    }

    #[test]
    fn stale_slot_bits_are_masked_when_the_tick_wraps() {
        let mut ring = TrackRing::new();
        let wrapped = CHANGE_RETENTION as u64 + 3;

        ring.mark(3, 7, ChangeBand::Deleted);
        ring.mark(wrapped, 7, ChangeBand::Deleted);

        assert!(!ring.has(3, 7, ChangeBand::Deleted));
        assert_eq!(ring.word(3, 7, ChangeBand::Deleted), 0);
        assert!(ring.has(wrapped, 7, ChangeBand::Deleted));
    }

    #[test]
    fn block_mark_sets_all_sixty_four_bits() {
        let mut ring = TrackRing::new();

        ring.mark_block(1, 0, ChangeBand::Changed);

        assert_eq!(ring.word(1, 0, ChangeBand::Changed), u64::MAX);
        for slot in 0..64 {
            assert!(ring.has(1, slot, ChangeBand::Changed), "slot {slot}");
        }
        assert!(!ring.has(1, 64, ChangeBand::Changed));
        assert!(!ring.has(1, 0, ChangeBand::Added));
    }

    #[test]
    fn clear_slot_removes_every_retained_band_for_that_slot() {
        let mut ring = TrackRing::new();
        for tick in 1..=CHANGE_RETENTION as u64 {
            ring.mark(tick, 5, ChangeBand::Added);
            ring.mark(tick, 5, ChangeBand::Changed);
            ring.mark(tick, 5, ChangeBand::Deleted);
            ring.mark(tick, 6, ChangeBand::Added);
        }

        ring.clear_slot(5);

        for tick in 1..=CHANGE_RETENTION as u64 {
            assert!(!ring.has(tick, 5, ChangeBand::Added));
            assert!(!ring.has(tick, 5, ChangeBand::Changed));
            assert!(!ring.has(tick, 5, ChangeBand::Deleted));
            assert!(ring.has(tick, 6, ChangeBand::Added));
        }
    }

    #[test]
    fn ring_allocates_segments_lazily() {
        let mut ring = TrackRing::new();
        assert_eq!(ring.allocated_segment_count(), 0);
        assert_eq!(ring.segment_vec_len(), 0);

        ring.mark(1, 0, ChangeBand::Added);
        assert_eq!(ring.allocated_segment_count(), 1);
        assert_eq!(ring.segment_vec_len(), 1);

        ring.mark(1, 4096, ChangeBand::Added);
        assert_eq!(ring.segment_vec_len(), 17);
        assert_eq!(
            ring.allocated_segment_count(),
            2,
            "only touched segments hold a boxed ring"
        );

        ring.clear_slot(0);
        assert_eq!(ring.allocated_segment_count(), 2);
    }

    #[test]
    fn state_commits_at_step_boundaries_and_advances_the_write_tick() {
        let mut state = TrackingState::default();
        assert_eq!(state.write_tick(), ChangeTick::ZERO);
        assert_eq!(state.visible_tick(), ChangeTick::ZERO);

        state.end_step();
        assert_eq!(state.write_tick(), ChangeTick::ZERO);
        assert_eq!(state.visible_tick(), ChangeTick::ZERO);

        state.begin_step();
        assert_eq!(state.write_tick(), ChangeTick(1));
        assert_eq!(state.visible_tick(), ChangeTick::ZERO);

        state.end_step();
        assert_eq!(state.visible_tick(), ChangeTick(1));

        state.end_step();
        assert_eq!(state.visible_tick(), ChangeTick(1), "commit is idempotent");

        state.begin_step();
        assert_eq!(state.write_tick(), ChangeTick(2));
        assert_eq!(
            state.visible_tick(),
            ChangeTick(1),
            "begin_step commits the previous write tick before advancing"
        );
    }

    #[test]
    fn state_commits_an_unended_step_on_the_next_begin_step() {
        let mut state = TrackingState::default();

        state.begin_step();
        let unended = state.write_tick();
        state.begin_step();

        assert_eq!(
            state.visible_tick(),
            unended,
            "the next begin_step makes the unended step visible"
        );
        assert_eq!(state.write_tick(), ChangeTick(2));
    }

    #[test]
    fn state_keeps_marks_per_type_and_clears_a_released_slot() {
        let mut state = TrackingState::default();
        let first = ComponentId::from_index(0);
        let second = ComponentId::from_index(1);
        state.set_mask(first, TrackMask::ADDED.union(TrackMask::DELETED));
        state.set_mask(second, TrackMask::CHANGED);

        state.begin_step();
        let tick = state.write_tick();
        state.mark(first, 9, ChangeBand::Added);
        state.mark(first, 9, ChangeBand::Deleted);
        state.mark(second, 9, ChangeBand::Changed);

        assert!(state.is_marked(first, 9, tick, ChangeBand::Added));
        assert!(state.is_marked(first, 9, tick, ChangeBand::Deleted));
        assert!(state.is_marked(second, 9, tick, ChangeBand::Changed));
        assert!(!state.is_marked(first, 9, tick, ChangeBand::Changed));

        state.clear_slot(9);

        assert!(!state.is_marked(first, 9, tick, ChangeBand::Added));
        assert!(!state.is_marked(first, 9, tick, ChangeBand::Deleted));
        assert!(!state.is_marked(second, 9, tick, ChangeBand::Changed));
    }

    #[test]
    fn changing_a_mask_discards_retained_marks() {
        let mut state = TrackingState::default();
        let id = ComponentId::from_index(0);
        state.set_mask(id, TrackMask::CHANGED);

        state.begin_step();
        let tick = state.write_tick();
        state.mark(id, 3, ChangeBand::Changed);
        assert!(state.is_marked(id, 3, tick, ChangeBand::Changed));

        state.set_mask(id, TrackMask::ADDED);
        assert!(
            !state.is_marked(id, 3, tick, ChangeBand::Changed),
            "a mask change discards retained marks"
        );
        assert_eq!(state.allocated_segment_count(id), 0);

        state.set_mask(id, TrackMask::empty());
        assert_eq!(state.allocated_segment_count(id), 0);
        assert_eq!(state.segment_vec_len(id), 0);
    }
}
