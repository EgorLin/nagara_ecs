#![deny(unsafe_op_in_unsafe_fn)]

use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

use super::block::{
    CHUNKS_PER_GROUP, MAX_SLOT_INDEX, SEGMENTS_PER_CHUNK, SLOTS_PER_CHUNK, SLOTS_PER_SEGMENT,
    chunk_group_index, chunk_index_in_group,
};

#[allow(dead_code)]
pub(crate) struct SparseDirectory<V> {
    groups: Vec<Option<Box<[Option<V>; CHUNKS_PER_GROUP]>>>,
}

#[allow(dead_code)]
impl<V> SparseDirectory<V> {
    pub(crate) fn new() -> Self {
        SparseDirectory { groups: Vec::new() }
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&V> {
        self.groups
            .get(chunk_group_index(index))?
            .as_ref()?
            .get(chunk_index_in_group(index))?
            .as_ref()
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut V> {
        self.groups
            .get_mut(chunk_group_index(index))?
            .as_mut()?
            .get_mut(chunk_index_in_group(index))?
            .as_mut()
    }

    #[inline]
    pub(crate) fn get_or_insert_with(&mut self, index: usize, make: impl FnOnce() -> V) -> &mut V {
        if self.get_mut(index).is_some() {
            return self.get_mut(index).expect("directory entry exists");
        }
        self.insert_with(index, make)
    }

    #[cold]
    fn insert_with(&mut self, index: usize, make: impl FnOnce() -> V) -> &mut V {
        let group_index = chunk_group_index(index);
        if self.groups.len() <= group_index {
            self.groups.resize_with(group_index + 1, || None);
        }
        let group = self.groups[group_index]
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| None)));
        group[chunk_index_in_group(index)].get_or_insert_with(make)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &V)> + '_ {
        self.groups.iter().enumerate().flat_map(|(group_index, group)| {
            let group = group.as_deref();
            (0..CHUNKS_PER_GROUP).filter_map(move |chunk_index_in_group| {
                let value = group?.get(chunk_index_in_group)?.as_ref()?;
                Some((group_index * CHUNKS_PER_GROUP + chunk_index_in_group, value))
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn for_each_mut(&mut self, mut f: impl FnMut(usize, &mut V)) {
        for (group_index, group) in self.groups.iter_mut().enumerate() {
            let Some(group) = group.as_deref_mut() else {
                continue;
            };
            for (chunk_index_in_group, value) in group.iter_mut().enumerate() {
                if let Some(value) = value.as_mut() {
                    f(group_index * CHUNKS_PER_GROUP + chunk_index_in_group, value);
                }
            }
        }
    }

    pub(crate) fn allocated_entry_count(&self) -> usize {
        self.iter().count()
    }

    pub(crate) fn allocated_group_count(&self) -> usize {
        self.groups.iter().filter(|group| group.is_some()).count()
    }

    pub(crate) fn directory_bytes(&self) -> usize {
        self.groups.capacity() * size_of::<Option<Box<[Option<V>; CHUNKS_PER_GROUP]>>>()
            + self.allocated_group_count() * size_of::<[Option<V>; CHUNKS_PER_GROUP]>()
    }
}

const MAX_CHUNK_COUNT: usize = (MAX_SLOT_INDEX + 1) / SLOTS_PER_CHUNK;
const CHUNK_GROUP_COUNT: usize = MAX_CHUNK_COUNT / CHUNKS_PER_GROUP;

#[repr(transparent)]
struct OwnedSlot<V>(AtomicPtr<V>);

impl<V> Drop for OwnedSlot<V> {
    fn drop(&mut self) {
        let ptr = *self.0.get_mut();
        if !ptr.is_null() {
            // SAFETY: `ptr` was allocated with `Box::into_raw` and not yet freed.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

#[repr(transparent)]
struct OwnedGroup<V, const N: usize>(AtomicPtr<[OwnedSlot<V>; N]>);

impl<V, const N: usize> Drop for OwnedGroup<V, N> {
    fn drop(&mut self) {
        let ptr = *self.0.get_mut();
        if !ptr.is_null() {
            // SAFETY: `ptr` was allocated with `Box::into_raw` as `[AtomicPtr<V>; N]`,
            // which is layout-identical to `[OwnedSlot<V>; N]`.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

type StableChunkGroup<V> = [AtomicPtr<V>; CHUNKS_PER_GROUP];

/// A sparse, append-only 2-level chunk directory (64 groups × 64 chunks = 4096 chunks).
///
/// Entries live at stable heap addresses for the lifetime of the directory so
/// readers can traverse chunks via plain atomic pointer loads without locking.
pub(crate) struct StableChunks<V> {
    groups: [AtomicPtr<StableChunkGroup<V>>; CHUNK_GROUP_COUNT],
    cached_index: usize,
    cached_ptr: *mut V,
}

// SAFETY: `StableChunks<V>` owns its boxed groups and `V` leaves; shared access
// only exposes `&V` after an `Acquire`/`Release` publication pair.
unsafe impl<V: Send + Sync> Sync for StableChunks<V> {}
// SAFETY: Owning `StableChunks<V>` exclusively allows moving it across threads when `V: Send`.
unsafe impl<V: Send> Send for StableChunks<V> {}

impl<V> StableChunks<V> {
    pub(crate) fn new() -> Self {
        Self {
            groups: std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())),
            cached_index: usize::MAX,
            cached_ptr: ptr::null_mut(),
        }
    }

    #[inline]
    pub(crate) fn get(&self, chunk: usize) -> Option<&V> {
        let group_ptr = self
            .groups
            .get(chunk_group_index(chunk))?
            .load(Ordering::Acquire);
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_ptr = group[chunk_index_in_group(chunk)].load(Ordering::Acquire);
        if entry_ptr.is_null() {
            None
        } else {
            // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
            Some(unsafe { &*entry_ptr })
        }
    }

    #[inline]
    pub(crate) fn get_relaxed(&self, chunk: usize) -> Option<&V> {
        let group_ptr = self
            .groups
            .get(chunk_group_index(chunk))?
            .load(Ordering::Relaxed);
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: caller holds `&mut World` or guarantees prior publication; `group_ptr` stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_ptr = group[chunk_index_in_group(chunk)].load(Ordering::Relaxed);
        if entry_ptr.is_null() {
            None
        } else {
            // SAFETY: `entry_ptr` stays live until `Drop` and has no conflicting mutable borrow.
            Some(unsafe { &*entry_ptr })
        }
    }

    #[inline]
    pub(crate) fn get_or_init(&self, chunk: usize, make: impl FnOnce() -> Box<V>) -> &V {
        let group_cell = &self.groups[chunk_group_index(chunk)];
        let mut group_ptr = group_cell.load(Ordering::Acquire);
        if group_ptr.is_null() {
            group_ptr = Self::init_group(group_cell);
        }
        // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_cell = &group[chunk_index_in_group(chunk)];
        let entry_ptr = entry_cell.load(Ordering::Acquire);
        if !entry_ptr.is_null() {
            // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
            return unsafe { &*entry_ptr };
        }
        Self::init_entry(entry_cell, make)
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, chunk: usize) -> Option<&mut V> {
        if chunk == self.cached_index && !self.cached_ptr.is_null() {
            // SAFETY: `&mut self` grants exclusive access, and `cached_ptr` was
            // stored from a live leaf in this append-only directory.
            return Some(unsafe { &mut *self.cached_ptr });
        }
        self.get_mut_slow(chunk)
    }

    #[inline(never)]
    fn get_mut_slow(&mut self, chunk: usize) -> Option<&mut V> {
        let group_ptr = *self.groups.get_mut(chunk_group_index(chunk))?.get_mut();
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: `&mut self` grants exclusive access to the group array and its entries.
        let group = unsafe { &mut *group_ptr };
        let entry_ptr = *group[chunk_index_in_group(chunk)].get_mut();
        if entry_ptr.is_null() {
            None
        } else {
            self.cached_index = chunk;
            self.cached_ptr = entry_ptr;
            // SAFETY: `&mut self` grants exclusive access to the leaf `V`.
            Some(unsafe { &mut *entry_ptr })
        }
    }

    #[inline]
    pub(crate) fn get_or_init_mut(&mut self, chunk: usize, make: impl FnOnce() -> Box<V>) -> &mut V {
        if chunk == self.cached_index && !self.cached_ptr.is_null() {
            // SAFETY: `&mut self` grants exclusive access, and `cached_ptr` was
            // stored from a live leaf in this append-only directory.
            return unsafe { &mut *self.cached_ptr };
        }
        self.get_or_init_mut_slow(chunk, make)
    }

    #[inline(never)]
    fn get_or_init_mut_slow(&mut self, chunk: usize, make: impl FnOnce() -> Box<V>) -> &mut V {
        let group_cell = &mut self.groups[chunk_group_index(chunk)];
        let mut group_ptr = *group_cell.get_mut();
        if group_ptr.is_null() {
            group_ptr = Self::init_group_mut(group_cell);
        }
        // SAFETY: `&mut self` grants exclusive access to the group array.
        let group = unsafe { &mut *group_ptr };
        let entry_cell = group[chunk_index_in_group(chunk)].get_mut();
        if (*entry_cell).is_null() {
            *entry_cell = Box::into_raw(make());
        }
        let ptr = *entry_cell;
        self.cached_index = chunk;
        self.cached_ptr = ptr;
        // SAFETY: `&mut self` grants exclusive access to the newly or previously initialized `V`.
        unsafe { &mut *ptr }
    }

    #[cold]
    #[inline(never)]
    fn init_group(group_cell: &AtomicPtr<StableChunkGroup<V>>) -> *mut StableChunkGroup<V> {
        let fresh: Box<StableChunkGroup<V>> =
            Box::new(std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())));
        let raw = Box::into_raw(fresh);
        match group_cell.compare_exchange(
            ptr::null_mut(),
            raw,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => raw,
            Err(existing) => {
                // SAFETY: `raw` was never published; free the losing allocation.
                drop(unsafe { Box::from_raw(raw) });
                existing
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn init_entry(entry_cell: &AtomicPtr<V>, make: impl FnOnce() -> Box<V>) -> &V {
        let raw = Box::into_raw(make());
        match entry_cell.compare_exchange(
            ptr::null_mut(),
            raw,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            // SAFETY: `raw` is now published and lives until `Drop`.
            Ok(_) => unsafe { &*raw },
            Err(existing) => {
                // SAFETY: `raw` was never published; free the losing allocation.
                drop(unsafe { Box::from_raw(raw) });
                // SAFETY: `existing` was published via `Release` and lives until `Drop`.
                unsafe { &*existing }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn init_group_mut(group_cell: &mut AtomicPtr<StableChunkGroup<V>>) -> *mut StableChunkGroup<V> {
        let fresh: Box<StableChunkGroup<V>> =
            Box::new(std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())));
        let raw = Box::into_raw(fresh);
        *group_cell.get_mut() = raw;
        raw
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &V)> + '_ {
        self.groups.iter().enumerate().flat_map(|(group_index, group_cell)| {
            let group_ptr = group_cell.load(Ordering::Acquire);
            let group = if group_ptr.is_null() {
                None
            } else {
                // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
                Some(unsafe { &*group_ptr })
            };
            group.into_iter().flat_map(move |group| {
                let base = group_index * CHUNKS_PER_GROUP;
                group.iter().enumerate().filter_map(move |(offset, entry_cell)| {
                    let entry_ptr = entry_cell.load(Ordering::Acquire);
                    if entry_ptr.is_null() {
                        None
                    } else {
                        // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
                        Some((base + offset, unsafe { &*entry_ptr }))
                    }
                })
            })
        })
    }

    pub(crate) fn allocated_entry_count(&self) -> usize {
        self.iter().count()
    }

    pub(crate) fn allocated_group_count(&self) -> usize {
        self.groups
            .iter()
            .filter(|group| !group.load(Ordering::Acquire).is_null())
            .count()
    }

    pub(crate) fn directory_bytes(&self) -> usize {
        self.allocated_group_count() * size_of::<StableChunkGroup<V>>()
    }
}

impl<V> Drop for StableChunks<V> {
    fn drop(&mut self) {
        // SAFETY: `AtomicPtr<StableChunkGroup<V>>` is layout-identical to
        // `OwnedGroup<V, CHUNKS_PER_GROUP>`, and `AtomicPtr` has no `Drop` glue,
        // so `drop_in_place` lets Rust's array drop glue release every
        // remaining group and leaf even if an earlier `V::drop` panics.
        let groups: &mut [OwnedGroup<V, CHUNKS_PER_GROUP>; CHUNK_GROUP_COUNT] =
            unsafe { &mut *ptr::from_mut(&mut self.groups).cast() };
        unsafe { ptr::drop_in_place(groups) };
    }
}

const SEGMENTS_PER_GROUP: usize = CHUNKS_PER_GROUP * SEGMENTS_PER_CHUNK;
const SEGMENT_GROUP_COUNT: usize = (MAX_SLOT_INDEX + 1) / SLOTS_PER_SEGMENT / SEGMENTS_PER_GROUP;

type SegmentGroup<V> = [AtomicPtr<V>; SEGMENTS_PER_GROUP];

/// A sparse, append-only 2-level directory for segment pages (64 groups × 1,024 segments).
///
/// Entries live at stable heap addresses for the lifetime of the directory so
/// readers can look up pages via plain atomic pointer loads without locking.
pub(crate) struct StableSegments<V> {
    groups: [AtomicPtr<SegmentGroup<V>>; SEGMENT_GROUP_COUNT],
    cached_index: usize,
    cached_ptr: *mut V,
}

// SAFETY: `StableSegments<V>` owns its boxed groups and `V` leaves; shared access
// only exposes `&V` after an `Acquire`/`Release` publication pair.
unsafe impl<V: Send + Sync> Sync for StableSegments<V> {}
// SAFETY: Owning `StableSegments<V>` exclusively allows moving it across threads when `V: Send`.
unsafe impl<V: Send> Send for StableSegments<V> {}

impl<V> StableSegments<V> {
    pub(crate) fn new() -> Self {
        Self {
            groups: std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())),
            cached_index: usize::MAX,
            cached_ptr: ptr::null_mut(),
        }
    }

    #[inline]
    pub(super) fn get(&self, segment: usize) -> Option<&V> {
        let group_ptr = self
            .groups
            .get(segment / SEGMENTS_PER_GROUP)?
            .load(Ordering::Acquire);
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_ptr = group[segment % SEGMENTS_PER_GROUP].load(Ordering::Acquire);
        if entry_ptr.is_null() {
            None
        } else {
            // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
            Some(unsafe { &*entry_ptr })
        }
    }

    #[inline]
    pub(super) fn get_relaxed(&self, segment: usize) -> Option<&V> {
        let group_ptr = self
            .groups
            .get(segment / SEGMENTS_PER_GROUP)?
            .load(Ordering::Relaxed);
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: caller holds `&mut World` or guarantees prior publication; `group_ptr` stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_ptr = group[segment % SEGMENTS_PER_GROUP].load(Ordering::Relaxed);
        if entry_ptr.is_null() {
            None
        } else {
            // SAFETY: `entry_ptr` stays live until `Drop` and has no conflicting mutable borrow.
            Some(unsafe { &*entry_ptr })
        }
    }

    /// Returns the raw leaf pointer for `segment` via relaxed atomic loads.
    #[inline]
    pub(super) fn get_ptr_relaxed(&self, segment: usize) -> Option<*mut V> {
        let group_ptr = self
            .groups
            .get(segment / SEGMENTS_PER_GROUP)?
            .load(Ordering::Relaxed);
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: `group_ptr` stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_ptr = group[segment % SEGMENTS_PER_GROUP].load(Ordering::Relaxed);
        (!entry_ptr.is_null()).then_some(entry_ptr)
    }

    #[cfg(test)]
    pub(crate) fn get_or_init(&self, segment: usize, make: impl FnOnce() -> Box<V>) -> &V {
        let group_cell = &self.groups[segment / SEGMENTS_PER_GROUP];
        let mut group_ptr = group_cell.load(Ordering::Acquire);
        if group_ptr.is_null() {
            group_ptr = Self::init_group(group_cell);
        }
        // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
        let group = unsafe { &*group_ptr };
        let entry_cell = &group[segment % SEGMENTS_PER_GROUP];
        let entry_ptr = entry_cell.load(Ordering::Acquire);
        if !entry_ptr.is_null() {
            // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
            return unsafe { &*entry_ptr };
        }
        Self::init_entry(entry_cell, make)
    }

    #[inline]
    pub(super) fn get_mut(&mut self, segment: usize) -> Option<&mut V> {
        if segment == self.cached_index && !self.cached_ptr.is_null() {
            // SAFETY: `&mut self` grants exclusive access, and `cached_ptr` was
            // stored from a live leaf in this append-only directory.
            return Some(unsafe { &mut *self.cached_ptr });
        }
        self.get_mut_slow(segment)
    }

    #[inline(never)]
    fn get_mut_slow(&mut self, segment: usize) -> Option<&mut V> {
        let group_ptr = *self.groups.get_mut(segment / SEGMENTS_PER_GROUP)?.get_mut();
        if group_ptr.is_null() {
            return None;
        }
        // SAFETY: `&mut self` grants exclusive access to the group array and its entries.
        let group = unsafe { &mut *group_ptr };
        let entry_ptr = *group[segment % SEGMENTS_PER_GROUP].get_mut();
        if entry_ptr.is_null() {
            None
        } else {
            self.cached_index = segment;
            self.cached_ptr = entry_ptr;
            // SAFETY: `&mut self` grants exclusive access to the leaf `V`.
            Some(unsafe { &mut *entry_ptr })
        }
    }

    #[inline]
    pub(super) fn get_or_init_mut(&mut self, segment: usize, make: impl FnOnce() -> Box<V>) -> &mut V {
        if segment == self.cached_index && !self.cached_ptr.is_null() {
            // SAFETY: `&mut self` grants exclusive access, and `cached_ptr` was
            // stored from a live leaf in this append-only directory.
            return unsafe { &mut *self.cached_ptr };
        }
        self.get_or_init_mut_slow(segment, make)
    }

    #[inline(never)]
    fn get_or_init_mut_slow(&mut self, segment: usize, make: impl FnOnce() -> Box<V>) -> &mut V {
        let group_cell = &mut self.groups[segment / SEGMENTS_PER_GROUP];
        let mut group_ptr = *group_cell.get_mut();
        if group_ptr.is_null() {
            group_ptr = Self::init_group_mut(group_cell);
        }
        // SAFETY: `&mut self` grants exclusive access to the group array.
        let group = unsafe { &mut *group_ptr };
        let entry_cell = group[segment % SEGMENTS_PER_GROUP].get_mut();
        if (*entry_cell).is_null() {
            *entry_cell = Box::into_raw(make());
        }
        let ptr = *entry_cell;
        self.cached_index = segment;
        self.cached_ptr = ptr;
        // SAFETY: `&mut self` grants exclusive access to the newly or previously initialized `V`.
        unsafe { &mut *ptr }
    }

    #[cfg(test)]
    #[cold]
    #[inline(never)]
    fn init_group(group_cell: &AtomicPtr<SegmentGroup<V>>) -> *mut SegmentGroup<V> {
        let fresh: Box<SegmentGroup<V>> =
            Box::new(std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())));
        let raw = Box::into_raw(fresh);
        match group_cell.compare_exchange(
            ptr::null_mut(),
            raw,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            Ok(_) => raw,
            Err(existing) => {
                // SAFETY: `raw` was never published; free the losing allocation.
                drop(unsafe { Box::from_raw(raw) });
                existing
            }
        }
    }

    #[cfg(test)]
    #[cold]
    #[inline(never)]
    fn init_entry(entry_cell: &AtomicPtr<V>, make: impl FnOnce() -> Box<V>) -> &V {
        let raw = Box::into_raw(make());
        match entry_cell.compare_exchange(
            ptr::null_mut(),
            raw,
            Ordering::Release,
            Ordering::Acquire,
        ) {
            // SAFETY: `raw` is now published and lives until `Drop`.
            Ok(_) => unsafe { &*raw },
            Err(existing) => {
                // SAFETY: `raw` was never published; free the losing allocation.
                drop(unsafe { Box::from_raw(raw) });
                // SAFETY: `existing` was published via `Release` and lives until `Drop`.
                unsafe { &*existing }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn init_group_mut(group_cell: &mut AtomicPtr<SegmentGroup<V>>) -> *mut SegmentGroup<V> {
        let fresh: Box<SegmentGroup<V>> =
            Box::new(std::array::from_fn(|_| AtomicPtr::new(ptr::null_mut())));
        let raw = Box::into_raw(fresh);
        *group_cell.get_mut() = raw;
        raw
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (usize, &V)> {
        self.groups.iter().enumerate().flat_map(|(group_index, group_cell)| {
            let group_ptr = group_cell.load(Ordering::Acquire);
            let group = if group_ptr.is_null() {
                None
            } else {
                // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
                Some(unsafe { &*group_ptr })
            };
            group.into_iter().flat_map(move |group| {
                let base = group_index * SEGMENTS_PER_GROUP;
                group.iter().enumerate().filter_map(move |(offset, entry_cell)| {
                    let entry_ptr = entry_cell.load(Ordering::Acquire);
                    if entry_ptr.is_null() {
                        None
                    } else {
                        // SAFETY: `entry_ptr` was published via `Release` and stays live until `Drop`.
                        Some((base + offset, unsafe { &*entry_ptr }))
                    }
                })
            })
        })
    }

    #[allow(dead_code)]
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut V)> {
        self.groups.iter_mut().enumerate().flat_map(|(group_index, group_cell)| {
            let group_ptr = *group_cell.get_mut();
            let group = if group_ptr.is_null() {
                None
            } else {
                // SAFETY: `&mut self` grants exclusive access to the group array and its entries.
                Some(unsafe { &mut *group_ptr })
            };
            group.into_iter().flat_map(move |group| {
                let base = group_index * SEGMENTS_PER_GROUP;
                group.iter_mut().enumerate().filter_map(move |(offset, entry_cell)| {
                    let entry_ptr = *entry_cell.get_mut();
                    if entry_ptr.is_null() {
                        None
                    } else {
                        // SAFETY: `&mut self` grants exclusive access to the leaf `V`.
                        Some((base + offset, unsafe { &mut **entry_cell.get_mut() }))
                    }
                })
            })
        })
    }

    pub(super) fn group_count(&self) -> usize {
        self.groups
            .iter()
            .filter(|group| !group.load(Ordering::Acquire).is_null())
            .count()
    }

    pub(super) fn chunk_count(&self) -> usize {
        self.groups
            .iter()
            .filter_map(|group_cell| {
                let group_ptr = group_cell.load(Ordering::Acquire);
                if group_ptr.is_null() {
                    None
                } else {
                    // SAFETY: `group_ptr` was published via `Release` and stays live until `Drop`.
                    Some(unsafe { &*group_ptr })
                }
            })
            .flat_map(|group| group.chunks_exact(SEGMENTS_PER_CHUNK))
            .filter(|chunk| {
                chunk
                    .iter()
                    .any(|entry| !entry.load(Ordering::Acquire).is_null())
            })
            .count()
    }

    pub(super) fn allocated_bytes(&self) -> usize {
        self.group_count() * size_of::<SegmentGroup<V>>()
    }
}

impl<V> Drop for StableSegments<V> {
    fn drop(&mut self) {
        // SAFETY: `AtomicPtr<SegmentGroup<V>>` is layout-identical to
        // `OwnedGroup<V, SEGMENTS_PER_GROUP>`, and `AtomicPtr` has no `Drop` glue,
        // so `drop_in_place` lets Rust's array drop glue release every
        // remaining group and leaf even if an earlier `V::drop` panics.
        let groups: &mut [OwnedGroup<V, SEGMENTS_PER_GROUP>; SEGMENT_GROUP_COUNT] =
            unsafe { &mut *ptr::from_mut(&mut self.groups).cast() };
        unsafe { ptr::drop_in_place(groups) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_index_allocates_one_group_and_one_entry() {
        let mut directory = SparseDirectory::<u32>::new();
        let high = 4095;

        *directory.get_or_insert_with(high, || 7) = 9;

        assert_eq!(directory.get(high), Some(&9));
        assert_eq!(directory.allocated_entry_count(), 1);
        assert_eq!(directory.allocated_group_count(), 1);
        assert!(directory.directory_bytes() < 2048);
        for index in [0, 1, high / 2, high - 1] {
            assert_eq!(directory.get(index), None);
        }
    }

    #[test]
    fn iteration_is_ascending_and_skips_empty_groups() {
        let mut directory = SparseDirectory::<u32>::new();
        for index in [4095, 0, 64, 63] {
            *directory.get_or_insert_with(index, || index as u32) = index as u32;
        }

        let seen: Vec<_> = directory.iter().map(|(index, _)| index).collect();
        assert_eq!(seen, vec![0, 63, 64, 4095]);
    }

    #[test]
    fn get_mut_and_for_each_mut_visit_allocated_entries() {
        let mut directory = SparseDirectory::<u32>::new();
        directory.get_or_insert_with(0, || 1);
        directory.get_or_insert_with(4095, || 2);

        *directory.get_mut(0).expect("entry 0 exists") = 10;
        directory.for_each_mut(|_, value| *value *= 10);

        assert_eq!(directory.get(0), Some(&100));
        assert_eq!(directory.get(4095), Some(&20));
    }

    #[test]
    fn stable_chunks_get_iter_and_drop_count() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        struct DropWatch(u32, Arc<AtomicUsize>);
        impl Drop for DropWatch {
            fn drop(&mut self) {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        {
            let mut chunks = StableChunks::<DropWatch>::new();
            assert_eq!(chunks.get(0).map(|w| w.0), None);
            assert_eq!(chunks.get(4096).map(|w| w.0), None);
            assert_eq!(chunks.get_or_init(0, || Box::new(DropWatch(1, drops.clone()))).0, 1);
            assert_eq!(chunks.get_or_init_mut(4095, || Box::new(DropWatch(2, drops.clone()))).0, 2);
            chunks.get_mut(4095).unwrap().0 = 20;
            assert_eq!(chunks.get_relaxed(0).map(|w| w.0), Some(1));
            assert_eq!(chunks.get(4095).map(|w| w.0), Some(20));
            assert_eq!(chunks.allocated_entry_count(), 2);
            assert_eq!(chunks.allocated_group_count(), 2);
            let seen: Vec<_> = chunks.iter().map(|(i, w)| (i, w.0)).collect();
            assert_eq!(seen, vec![(0, 1), (4095, 20)]);
        }
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn stable_segments_get_iter_and_drop_count() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicUsize;

        struct DropWatch(u32, Arc<AtomicUsize>);
        impl Drop for DropWatch {
            fn drop(&mut self) {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        {
            let mut segments = StableSegments::<DropWatch>::new();
            assert_eq!(segments.get(0).map(|w| w.0), None);
            assert_eq!(segments.get(65_536).map(|w| w.0), None);
            assert_eq!(segments.get_or_init(0, || Box::new(DropWatch(10, drops.clone()))).0, 10);
            assert_eq!(
                segments
                    .get_or_init_mut(65_535, || Box::new(DropWatch(20, drops.clone())))
                    .0,
                20
            );
            segments.get_mut(65_535).unwrap().0 = 99;
            assert_eq!(segments.get_relaxed(0).map(|w| w.0), Some(10));
            assert_eq!(segments.get(65_535).map(|w| w.0), Some(99));
            assert_eq!(segments.group_count(), 2);
            assert_eq!(segments.chunk_count(), 2);
            let seen: Vec<_> = segments.iter().map(|(i, w)| (i, w.0)).collect();
            assert_eq!(seen, vec![(0, 10), (65_535, 99)]);
            for (_, item) in segments.iter_mut() {
                item.0 += 1;
            }
            assert_eq!(segments.get(0).map(|w| w.0), Some(11));
            assert_eq!(segments.get(65_535).map(|w| w.0), Some(100));
        }
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }
}
