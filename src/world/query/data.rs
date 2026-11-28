use std::any::TypeId;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::ptr::NonNull;

use crate::storage::{
    BLOCKS_PER_SEGMENT, ColumnData, Page, SLOTS_PER_SEGMENT,
};
use crate::registry::StorageKind;
use crate::{Component, ComponentId, Entity, World};

mod impls;
mod run;

pub use run::{RunData, RunMeta};

pub(super) fn resolve_data_id<T: Component>(world: &World) -> Option<ComponentId> {
    let id = world.component_registry.id::<T>()?;
    let is_tag = world.component_registry.meta(id).storage == StorageKind::Tag;
    debug_assert!(
        !is_tag,
        "query data cannot borrow tag type {}: tags are filter-only; \
         use All/Without/Any and World::has",
        std::any::type_name::<T>()
    );
    if is_tag {
        return None;
    }
    Some(id)
}

fn component_chunk_not_empty(
    state: &Option<ComponentId>,
    world: &World,
    chunk: usize,
) -> u64 {
    let Some(id) = *state else {
        return 0;
    };
    world
        .component_columns
        .get(id.index())
        .and_then(|column| column.get())
        .map_or(0, |column| column.presence().not_empty_word(chunk))
}

/// Types that can be fetched from a query (e.g. `Entity`, `&T`, `&mut T`, `Option<&T>`, `Unchanged<T>`, and tuples).
pub trait QueryData: crate::sealed::QueryData {
    /// Item yielded by iterating this query data.
    type Item<'a>
    where
        Self: 'a;
    #[doc(hidden)]
    type Fetch<'a>: Clone
    where
        Self: 'a;
    #[doc(hidden)]
    type State: Send + Sync + 'static;
    /// Read-only counterpart of this query data type.
    type ReadOnly: QueryData + 'static;
    #[doc(hidden)]
    type AccessKey: 'static;
    #[doc(hidden)]
    type Columns<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    const READ_ONLY: bool = false;

    #[doc(hidden)]
    const NEEDS_ENTITY: bool = true;

    #[doc(hidden)]
    fn init_state(world: &World) -> Self::State;

    #[doc(hidden)]
    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a;

    #[doc(hidden)]
    fn fetch_mask<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Self::fetch(state, world, chunk, segment)
    }

    #[doc(hidden)]
    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a;

    #[doc(hidden)]
    fn fetch_mut_mask<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Self::fetch_mut(state, world, chunk, segment)
    }

    #[doc(hidden)]
    fn chunk_not_empty_mask(state: &Self::State, world: &World, chunk: usize) -> u64;

    #[doc(hidden)]
    fn item<'a>(fetch: &Self::Fetch<'a>, entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    fn mark_changed_block(_state: &Self::State, _world: &mut World, _base_slot: usize) {}

    #[doc(hidden)]
    fn add_accesses(
        state: &Self::State,
        reads: &mut Vec<TypeId>,
        writes: &mut Vec<TypeId>,
    );

    #[doc(hidden)]
    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a;

    #[doc(hidden)]
    fn chunk_not_empty_from_columns<'a>(columns: &Self::Columns<'a>, chunk: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    /// # Safety
    ///
    /// For mutable `QueryData`, the caller must hold exclusive world access and
    /// have verified component access disjointness via `check_access`, and must
    /// not alias the returned mutable page borrows with any other live fetch.
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a;
}

/// Query data that borrows `&mut T` without marking change tracking.
pub struct Unchanged<T: Component> {
    _marker: PhantomData<fn() -> T>,
}

#[doc(hidden)]
pub struct ReadKey<T: Component>(PhantomData<fn() -> T>);

#[doc(hidden)]
pub struct WriteKey<T: Component>(PhantomData<fn() -> T>);

#[doc(hidden)]
#[derive(Copy, Clone)]
pub struct WorldMut<'a> {
    ptr: *mut World,
    _marker: PhantomData<&'a mut World>,
}

impl<'a> WorldMut<'a> {
    #[cfg(test)]
    pub(crate) unsafe fn new(ptr: *mut World) -> Self {
        WorldMut {
            ptr,
            _marker: PhantomData,
        }
    }

    fn shared(self) -> &'a World {
        // SAFETY: the query holds the exclusive `&mut World` for its lifetime.
        unsafe { &*self.ptr }
    }

    fn get_mut(self) -> &'a mut World {
        // SAFETY: callers build at most one fetch per segment, and the query
        // holds the exclusive borrow for `'a`.
        unsafe { &mut *self.ptr }
    }
}

type PresenceWords = [u64; BLOCKS_PER_SEGMENT];

/// Stack-only read fetch for `DenseIter`.
#[doc(hidden)]
pub struct DensePageFetch<'a, T: Component> {
    base: NonNull<T>,
    presence: PresenceWords,
    _marker: PhantomData<&'a [T]>,
}

impl<'a, T: Component> DensePageFetch<'a, T> {
    #[inline(always)]
    fn presence_word(&self, block: usize) -> u64 {
        self.presence[block]
    }

    #[inline(always)]
    fn slice(&self, start: usize, len: usize) -> &'a [T] {
        debug_assert!(start <= SLOTS_PER_SEGMENT && len <= SLOTS_PER_SEGMENT - start);
        if len == 0 {
            return &[];
        }
        // SAFETY: `self.base` has full-array provenance on the immutable page,
        // and the caller guarantees `start..start + len` is a contiguous initialized run.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(start), len) }
    }
}

/// Per-item read-only view of one fixed-slot IBH page (8 bytes).
#[doc(hidden)]
pub struct PageFetch<'a, T: Component> {
    base: NonNull<T>,
    _marker: PhantomData<&'a T>,
}

impl<T: Component> Clone for PageFetch<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Component> Copy for PageFetch<'_, T> {}

impl<'a, T: Component> PageFetch<'a, T> {
    fn new(page: &'a Page<T>) -> Self {
        let base = NonNull::new(page.base_ptr().cast_mut())
            .expect("page payload pointer is non-null");
        PageFetch {
            base,
            _marker: PhantomData,
        }
    }

    #[inline(always)]
    fn get(&self, offset: usize) -> &'a T {
        debug_assert!(offset < SLOTS_PER_SEGMENT);
        // SAFETY: `self.base` has full-array provenance for `'a`, and `offset`
        // was selected from presence.
        unsafe { &*self.base.as_ptr().add(offset) }
    }

    #[inline(always)]
    fn slice(&self, start: usize, len: usize) -> &'a [T] {
        debug_assert!(start <= SLOTS_PER_SEGMENT && len <= SLOTS_PER_SEGMENT - start);
        if len == 0 {
            return &[];
        }
        // SAFETY: `self.base` has full-array provenance for `'a`, and the
        // caller guarantees `start..start + len` is initialized.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(start), len) }
    }
}

/// Optional read-only view pairing a compact `PageFetch` with segment presence.
#[doc(hidden)]
pub struct OptPageFetch<'a, T: Component> {
    fetch: PageFetch<'a, T>,
    presence: PresenceWords,
}

impl<T: Component> Clone for OptPageFetch<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Component> Copy for OptPageFetch<'_, T> {}

impl<'a, T: Component> OptPageFetch<'a, T> {
    #[inline(always)]
    fn has_slot(&self, offset: usize) -> bool {
        let block = offset / 64;
        let bit = 1u64 << (offset % 64);
        self.presence[block] & bit != 0
    }
}

/// A typed mutable view of one fixed-slot IBH page (8 bytes).
#[doc(hidden)]
pub struct MutPageFetch<'a, T: Component> {
    values: NonNull<MaybeUninit<T>>,
    _marker: PhantomData<&'a mut T>,
}

impl<T: Component> Clone for MutPageFetch<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Component> Copy for MutPageFetch<'_, T> {}

impl<'a, T: Component> MutPageFetch<'a, T> {
    fn new(page: &'a mut Page<T>) -> Self {
        let values = NonNull::new(page.slots_mut_ptr()).expect("page payload pointer is non-null");
        MutPageFetch {
            values,
            _marker: PhantomData,
        }
    }

    /// # Safety
    ///
    /// `offset` must have its component presence bit set in this segment and
    /// each offset must be visited at most once by the query.
    #[inline(always)]
    unsafe fn get_mut(&self, offset: usize) -> &'a mut T {
        debug_assert!(
            offset < SLOTS_PER_SEGMENT,
            "offset {offset} exceeds SLOTS_PER_SEGMENT"
        );
        // SAFETY: `self.values` has exclusive full-array provenance for `'a`,
        // `offset` is initialized, and the caller visits each offset at most once.
        unsafe { (*self.values.as_ptr().add(offset)).assume_init_mut() }
    }

    /// # Safety
    ///
    /// `start..start + len` must be inside this segment, every slot must be
    /// initialized, and this range must not overlap another live mutable run.
    #[inline(always)]
    unsafe fn slice_mut(&self, start: usize, len: usize) -> &'a mut [T] {
        debug_assert!(
            start <= SLOTS_PER_SEGMENT && len <= SLOTS_PER_SEGMENT - start,
            "run {start}..{} exceeds SLOTS_PER_SEGMENT",
            start + len
        );
        if len == 0 {
            return &mut [];
        }
        // SAFETY: `self.values` has exclusive full-array provenance for `'a` and
        // caller guarantees a disjoint initialized run `start..start + len`.
        unsafe { std::slice::from_raw_parts_mut(self.values.as_ptr().add(start).cast::<T>(), len) }
    }
}

/// Optional mutable view pairing a compact `MutPageFetch` with segment presence.
#[doc(hidden)]
pub struct OptMutPageFetch<'a, T: Component> {
    fetch: MutPageFetch<'a, T>,
    presence: PresenceWords,
}

impl<T: Component> Clone for OptMutPageFetch<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Component> Copy for OptMutPageFetch<'_, T> {}

impl<'a, T: Component> OptMutPageFetch<'a, T> {
    #[inline(always)]
    fn has_slot(&self, offset: usize) -> bool {
        let block = offset / 64;
        let bit = 1u64 << (offset % 64);
        self.presence[block] & bit != 0
    }
}

/// Mutable dense run view storing segment presence alongside the page base.
#[doc(hidden)]
pub struct DenseMutPageFetch<'a, T: Component> {
    values: NonNull<MaybeUninit<T>>,
    presence: PresenceWords,
    _marker: PhantomData<&'a mut T>,
}

impl<'a, T: Component> DenseMutPageFetch<'a, T> {
    #[inline(always)]
    fn presence_word(&self, block: usize) -> u64 {
        self.presence[block]
    }

    #[inline(always)]
    unsafe fn slice_mut(&self, start: usize, len: usize) -> &'a mut [T] {
        debug_assert!(
            start <= SLOTS_PER_SEGMENT && len <= SLOTS_PER_SEGMENT - start,
            "run {start}..{} exceeds SLOTS_PER_SEGMENT",
            start + len
        );
        if len == 0 {
            return &mut [];
        }
        // SAFETY: `self.values` has exclusive full-array provenance for `'a` and
        // caller guarantees a disjoint initialized run `start..start + len`.
        unsafe { std::slice::from_raw_parts_mut(self.values.as_ptr().add(start).cast::<T>(), len) }
    }
}

/// Opaque pre-resolved typed column reference for `RunData` and `QueryData`.
#[doc(hidden)]
pub struct DenseColumnRef<'a, T: Component>(&'a ColumnData<T>);

impl<'a, T: Component> DenseColumnRef<'a, T> {
    #[inline(always)]
    pub(super) fn not_empty_word(&self, chunk: usize) -> u64 {
        self.0.presence().not_empty_word(chunk)
    }
}

/// Resolves the typed `ColumnData<T>` reference once per query.
#[inline]
pub(super) fn resolve_dense_column<'a, T: Component>(
    state: &Option<ComponentId>,
    world: &'a World,
) -> Option<DenseColumnRef<'a, T>> {
    let id = (*state)?;
    let column = world.component_columns.get(id.index())?.get()?;
    Some(DenseColumnRef(column.downcast_ref::<ColumnData<T>>()?))
}

#[inline(always)]
pub(super) fn acquire_page_from<'a, T: Component>(
    data: &DenseColumnRef<'a, T>,
    chunk: usize,
    segment: usize,
) -> Option<(PageFetch<'a, T>, PresenceWords)> {
    let page = data.0.page_for_segment(chunk, segment)?;
    let presence: PresenceWords = std::array::from_fn(|b| page.present_word(b));
    Some((PageFetch::new(page), presence))
}

/// # Safety
///
/// Caller must hold exclusive access to this component's pages and must not
/// alias the returned mutable page with any other live fetch of the same segment.
#[inline(always)]
pub(super) unsafe fn acquire_page_mut_from<'a, T: Component>(
    data: &DenseColumnRef<'a, T>,
    chunk: usize,
    segment: usize,
) -> Option<(MutPageFetch<'a, T>, PresenceWords)> {
    // SAFETY: forwarded from caller.
    let (presence, page) = unsafe { data.0.page_and_presence_mut_unchecked(chunk, segment)? };
    Some((MutPageFetch::new(page), presence))
}

/// # Safety
///
/// Caller must hold exclusive access to this component's pages and must not
/// alias the returned mutable page with any other live fetch of the same segment.
#[inline(always)]
pub(super) unsafe fn acquire_dense_mut_page_from<'a, T: Component>(
    data: &DenseColumnRef<'a, T>,
    chunk: usize,
    segment: usize,
) -> Option<DenseMutPageFetch<'a, T>> {
    // SAFETY: forwarded from caller.
    let (presence, page) = unsafe { data.0.page_and_presence_mut_unchecked(chunk, segment)? };
    let values = NonNull::new(page.slots_mut_ptr()).expect("page payload pointer is non-null");
    Some(DenseMutPageFetch {
        values,
        presence,
        _marker: PhantomData,
    })
}

#[inline(always)]
pub(super) fn acquire_dense_page_from<'a, T: Component>(
    data: &DenseColumnRef<'a, T>,
    chunk: usize,
    segment: usize,
) -> Option<DensePageFetch<'a, T>> {
    let page = data.0.page_for_segment(chunk, segment)?;
    let presence: PresenceWords = std::array::from_fn(|b| page.present_word(b));
    let base = NonNull::new(page.base_ptr().cast_mut()).expect("page payload pointer is non-null");
    Some(DensePageFetch {
        base,
        presence,
        _marker: PhantomData,
    })
}

#[inline]
fn fetch_page<'a, T: Component>(
    state: &Option<ComponentId>,
    world: &'a World,
    chunk: usize,
    segment: usize,
) -> Option<PageFetch<'a, T>> {
    let id = (*state)?;
    let column = world.component_columns.get(id.index())?.get()?;
    let data = column.downcast_ref::<ColumnData<T>>()?;
    let page = data.page_for_segment(chunk, segment)?;
    Some(PageFetch::new(page))
}

#[inline]
fn fetch_page_with_presence<'a, T: Component>(
    state: &Option<ComponentId>,
    world: &'a World,
    chunk: usize,
    segment: usize,
) -> Option<(PageFetch<'a, T>, PresenceWords)> {
    let id = (*state)?;
    let column = world.component_columns.get(id.index())?.get()?;
    let data = column.downcast_ref::<ColumnData<T>>()?;
    let page = data.page_for_segment(chunk, segment)?;
    let presence: PresenceWords = std::array::from_fn(|b| page.present_word(b));
    Some((PageFetch::new(page), presence))
}

fn fetch_page_mut<'a, T: Component>(
    state: &Option<ComponentId>,
    world: &'a mut World,
    chunk: usize,
    segment: usize,
) -> Option<MutPageFetch<'a, T>> {
    fetch_page_mut_with_presence(state, world, chunk, segment).map(|(mf, _)| mf)
}

fn fetch_page_mut_with_presence<'a, T: Component>(
    state: &Option<ComponentId>,
    world: &'a mut World,
    chunk: usize,
    segment: usize,
) -> Option<(MutPageFetch<'a, T>, PresenceWords)> {
    let id = (*state)?;
    let column = world.component_columns.get_mut(id.index())?.get_mut()?;
    let data = column.downcast_mut::<ColumnData<T>>()?;
    let (presence, page) = data.page_and_presence_mut(chunk, segment)?;
    Some((MutPageFetch::new(page), presence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldConfig;

    #[derive(Debug, PartialEq)]
    struct Marker(u32);

    impl Component for Marker {}

    fn populated() -> (World, Vec<Entity>) {
        let mut world = World::builder()
            .config(WorldConfig {
                entity_capacity: 4096,
                base_clusters: 1,
            })
            .types::<Marker>()
            .build();
        let entities: Vec<Entity> = (0..SLOTS_PER_SEGMENT)
            .map(|_| world.spawn_id(()))
            .collect();
        for (slot, &entity) in entities.iter().enumerate() {
            world.set(entity, Marker(slot as u32));
        }
        (world, entities)
    }

    #[test]
    fn mutable_run_accepts_cross_block_empty_and_full_segment_ranges() {
        let (mut world, entities) = populated();
        let state = <&mut Marker as QueryData>::init_state(&world);
        {
            let world_mut = unsafe { WorldMut::new(&mut world as *mut World) };
            let fetch = <&mut Marker as QueryData>::fetch_mut(&state, world_mut, 0, 0)
                .expect("segment 0 has a page");

            let cross = unsafe { <&mut Marker as RunData>::run(&fetch, 63, 2) };
            assert_eq!(cross.len(), 2);
            assert_eq!((cross[0].0, cross[1].0), (63, 64));

            let empty = unsafe { <&mut Marker as RunData>::run(&fetch, 0, 0) };
            assert!(empty.is_empty());
            let end_empty = unsafe { <&mut Marker as RunData>::run(&fetch, SLOTS_PER_SEGMENT, 0) };
            assert!(end_empty.is_empty());

            let full = unsafe { <&mut Marker as RunData>::run(&fetch, 0, SLOTS_PER_SEGMENT) };
            assert_eq!(full.len(), SLOTS_PER_SEGMENT);
            full[0].0 = 900;
        }
        assert_eq!(world.get::<Marker>(entities[0]).map(|m| m.0), Some(900));
    }

    #[test]
    fn unchanged_run_accepts_cross_block_empty_and_full_segment_ranges() {
        let (mut world, entities) = populated();
        let state = <Unchanged<Marker> as QueryData>::init_state(&world);
        {
            let world_mut = unsafe { WorldMut::new(&mut world as *mut World) };
            let fetch = <Unchanged<Marker> as QueryData>::fetch_mut(&state, world_mut, 0, 0)
                .expect("segment 0 has a page");

            let cross = unsafe { <Unchanged<Marker> as RunData>::run(&fetch, 63, 2) };
            assert_eq!(cross.len(), 2);
            assert_eq!((cross[0].0, cross[1].0), (63, 64));

            let empty = unsafe { <Unchanged<Marker> as RunData>::run(&fetch, 0, 0) };
            assert!(empty.is_empty());
            let end_empty =
                unsafe { <Unchanged<Marker> as RunData>::run(&fetch, SLOTS_PER_SEGMENT, 0) };
            assert!(end_empty.is_empty());

            let full = unsafe { <Unchanged<Marker> as RunData>::run(&fetch, 0, SLOTS_PER_SEGMENT) };
            assert_eq!(full.len(), SLOTS_PER_SEGMENT);
            full[255].0 = 901;
        }
        assert_eq!(world.get::<Marker>(entities[255]).map(|m| m.0), Some(901));
    }

    #[test]
    fn shared_query_yields_plain_references_across_segments() {
        let mut world = World::builder()
            .config(WorldConfig {
                entity_capacity: 4096,
                base_clusters: 1,
            })
            .types::<Marker>()
            .build();
        let count = SLOTS_PER_SEGMENT * 2 + 5;
        for i in 0..count {
            world.spawn_id((Marker(i as u32),));
        }
        let mut q = crate::Query::<()>::new();
        let sum: u64 = q.iter::<&Marker>(&world).map(|m| u64::from(m.0)).sum();
        assert_eq!(sum, (count as u64 * (count as u64 - 1)) / 2);

        let collected: Vec<&Marker> = q.iter::<&Marker>(&world).collect();
        assert_eq!(collected.len(), count);
        assert_eq!(collected[0].0, 0);
        assert_eq!(collected[SLOTS_PER_SEGMENT].0, SLOTS_PER_SEGMENT as u32);
        assert_eq!(collected[count - 1].0, (count - 1) as u32);

        let excl_sum: u64 = q
            .iter_mut::<&Marker>(&mut world)
            .map(|m| u64::from(m.0))
            .sum();
        assert_eq!(excl_sum, sum);
    }

    #[test]
    fn compact_fetch_sizes_are_8_and_8_bytes() {
        assert_eq!(std::mem::size_of::<PageFetch<'static, Marker>>(), 8);
        assert_eq!(std::mem::size_of::<MutPageFetch<'static, Marker>>(), 8);
    }
}
