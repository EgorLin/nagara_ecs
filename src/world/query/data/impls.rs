use std::any::TypeId;

use crate::storage::BLOCKS_PER_SEGMENT;
use crate::tracking::ChangeBand;
use crate::{Component, ComponentId, Entity, World};

use super::{
    DenseColumnRef, MutPageFetch, OptMutPageFetch, OptPageFetch, PageFetch, QueryData, ReadKey,
    Unchanged, WorldMut, WriteKey, acquire_page_from, acquire_page_mut_from,
    component_chunk_not_empty, fetch_page, fetch_page_mut, fetch_page_mut_with_presence,
    fetch_page_with_presence, resolve_data_id, resolve_dense_column,
};

impl crate::sealed::QueryData for () {}
impl QueryData for () {
    type Item<'a> = ();
    type Fetch<'a> = ();
    type State = ();
    type ReadOnly = ();
    type AccessKey = ();
    type Columns<'a> = ();
    const READ_ONLY: bool = true;
    const NEEDS_ENTITY: bool = false;

    fn init_state(_world: &World) {}

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn fetch_mut<'a>(
        _state: &Self::State,
        _world: WorldMut<'a>,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn chunk_not_empty_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn item<'a>(_fetch: &Self::Fetch<'a>, _entity: Entity, _offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, _writes: &mut Vec<TypeId>) {}

    fn prepare_columns<'a>(_state: &Self::State, _world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn chunk_not_empty_from_columns<'a>(_columns: &Self::Columns<'a>, _chunk: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    unsafe fn fetch_from_columns<'a>(
        _columns: &Self::Columns<'a>,
        _chunk: usize,
        _segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }
}

impl crate::sealed::QueryData for Entity {}
impl QueryData for Entity {
    type Item<'a> = Entity;
    type Fetch<'a> = ();
    type State = ();
    type ReadOnly = Entity;
    type AccessKey = Entity;
    type Columns<'a> = ();
    const READ_ONLY: bool = true;

    fn init_state(_world: &World) {}

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn fetch_mut<'a>(
        _state: &Self::State,
        _world: WorldMut<'a>,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn chunk_not_empty_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn item<'a>(_fetch: &Self::Fetch<'a>, entity: Entity, _offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        entity
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, _writes: &mut Vec<TypeId>) {}

    fn prepare_columns<'a>(_state: &Self::State, _world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        Some(())
    }

    fn chunk_not_empty_from_columns<'a>(_columns: &Self::Columns<'a>, _chunk: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    unsafe fn fetch_from_columns<'a>(
        _columns: &Self::Columns<'a>,
        _chunk: usize,
        _segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(())
    }
}

impl<T: Component> crate::sealed::QueryData for &T {}
impl<T: Component> QueryData for &T {
    type Item<'a> = &'a T where Self: 'a;
    type Fetch<'a> = PageFetch<'a, T> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = &'static T;
    type AccessKey = ReadKey<T>;
    type Columns<'a> = DenseColumnRef<'a, T> where Self: 'a;
    const READ_ONLY: bool = true;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        fetch_page(state, world, chunk, segment)
    }

    fn fetch_mask<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        let (fetch, presence) = fetch_page_with_presence(state, world, chunk, segment)?;
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        fetch_page(state, world.shared(), chunk, segment)
    }

    fn fetch_mut_mask<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        let (fetch, presence) = fetch_page_with_presence(state, world.shared(), chunk, segment)?;
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }

    fn chunk_not_empty_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        component_chunk_not_empty(state, world, chunk)
    }

    #[inline(always)]
    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        fetch.get(offset)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>, _writes: &mut Vec<TypeId>) {
        let _ = state;
        reads.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(columns: &Self::Columns<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        columns.not_empty_word(chunk)
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        let (fetch, presence) = acquire_page_from(columns, chunk, segment)?;
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }
}

impl<T: Component> crate::sealed::QueryData for Option<&T> {}
impl<T: Component> QueryData for Option<&T> {
    type Item<'a> = Option<&'a T> where Self: 'a;
    type Fetch<'a> = Option<OptPageFetch<'a, T>> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = Option<&'static T>;
    type AccessKey = Option<ReadKey<T>>;
    type Columns<'a> = Option<DenseColumnRef<'a, T>> where Self: 'a;
    const READ_ONLY: bool = true;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            fetch_page_with_presence(state, world, chunk, segment)
                .map(|(fetch, presence)| OptPageFetch { fetch, presence }),
        )
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            fetch_page_with_presence(state, world.shared(), chunk, segment)
                .map(|(fetch, presence)| OptPageFetch { fetch, presence }),
        )
    }

    fn chunk_not_empty_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    #[inline(always)]
    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        let opt = fetch.as_ref()?;
        opt.has_slot(offset).then(|| opt.fetch.get(offset))
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>, _writes: &mut Vec<TypeId>) {
        let _ = state;
        reads.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        Some(resolve_dense_column(state, world))
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(_columns: &Self::Columns<'a>, _chunk: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            columns
                .as_ref()
                .and_then(|c| acquire_page_from(c, chunk, segment))
                .map(|(fetch, presence)| OptPageFetch { fetch, presence }),
        )
    }
}

impl<T: Component> crate::sealed::QueryData for &mut T {}
impl<T: Component> QueryData for &mut T {
    type Item<'a> = &'a mut T where Self: 'a;
    type Fetch<'a> = MutPageFetch<'a, T> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = &'static T;
    type AccessKey = WriteKey<T>;
    type Columns<'a> = DenseColumnRef<'a, T> where Self: 'a;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        None
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        fetch_page_mut(state, world.get_mut(), chunk, segment)
    }

    fn fetch_mut_mask<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        let (fetch, presence) =
            fetch_page_mut_with_presence(state, world.get_mut(), chunk, segment)?;
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }

    fn chunk_not_empty_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        component_chunk_not_empty(state, world, chunk)
    }

    #[inline(always)]
    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        // SAFETY: the block mask is `alive & presence`, and the access set
        // guarantees no other read/write of this component.
        unsafe { fetch.get_mut(offset) }
    }

    fn mark_changed_block(state: &Self::State, world: &mut World, base_slot: usize) {
        if let Some(id) = *state {
            world.mark_block_change(id, base_slot, ChangeBand::Changed);
        }
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, writes: &mut Vec<TypeId>) {
        writes.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(columns: &Self::Columns<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        columns.not_empty_word(chunk)
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        // SAFETY: forwarded from caller.
        let (fetch, presence) = unsafe { acquire_page_mut_from(columns, chunk, segment)? };
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }
}

impl<T: Component> crate::sealed::QueryData for Option<&mut T> {}
impl<T: Component> QueryData for Option<&mut T> {
    type Item<'a> = Option<&'a mut T> where Self: 'a;
    type Fetch<'a> = Option<OptMutPageFetch<'a, T>> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = Option<&'static T>;
    type AccessKey = Option<WriteKey<T>>;
    type Columns<'a> = Option<DenseColumnRef<'a, T>> where Self: 'a;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(None)
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            fetch_page_mut_with_presence(state, world.get_mut(), chunk, segment)
                .map(|(fetch, presence)| OptMutPageFetch { fetch, presence }),
        )
    }

    fn chunk_not_empty_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        let opt = fetch.as_ref()?;
        opt.has_slot(offset)
            .then(|| unsafe { opt.fetch.get_mut(offset) })
    }

    fn mark_changed_block(state: &Self::State, world: &mut World, base_slot: usize) {
        if let Some(id) = *state {
            world.mark_block_change(id, base_slot, ChangeBand::Changed);
        }
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, writes: &mut Vec<TypeId>) {
        writes.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        Some(resolve_dense_column(state, world))
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(_columns: &Self::Columns<'a>, _chunk: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            columns
                .as_ref()
                // SAFETY: forwarded from caller.
                .and_then(|c| unsafe { acquire_page_mut_from(c, chunk, segment) })
                .map(|(fetch, presence)| OptMutPageFetch { fetch, presence }),
        )
    }
}

impl<T: Component> crate::sealed::QueryData for Unchanged<T> {}
impl<T: Component> QueryData for Unchanged<T> {
    type Item<'a> = &'a mut T where Self: 'a;
    type Fetch<'a> = MutPageFetch<'a, T> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = &'static T;
    type AccessKey = WriteKey<T>;
    type Columns<'a> = DenseColumnRef<'a, T> where Self: 'a;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        None
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        fetch_page_mut(state, world.get_mut(), chunk, segment)
    }

    fn fetch_mut_mask<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        let (fetch, presence) =
            fetch_page_mut_with_presence(state, world.get_mut(), chunk, segment)?;
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }

    fn chunk_not_empty_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        component_chunk_not_empty(state, world, chunk)
    }

    #[inline(always)]
    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        // SAFETY: the block mask is `alive & presence`; `Unchanged<T>` only
        // skips the change mark, not the access rules.
        unsafe { fetch.get_mut(offset) }
    }

    // SAFETY: forwarded from `fetch_from_columns` for `&mut T` (and `Unchanged<T>`).
    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, writes: &mut Vec<TypeId>) {
        writes.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(columns: &Self::Columns<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        columns.not_empty_word(chunk)
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        // SAFETY: forwarded from caller.
        let (fetch, presence) = unsafe { acquire_page_mut_from(columns, chunk, segment)? };
        for b in 0..BLOCKS_PER_SEGMENT {
            masks[b] &= presence[b];
        }
        Some(fetch)
    }
}

impl<T: Component> crate::sealed::QueryData for Option<Unchanged<T>> {}
impl<T: Component> QueryData for Option<Unchanged<T>> {
    type Item<'a> = Option<&'a mut T> where Self: 'a;
    type Fetch<'a> = Option<OptMutPageFetch<'a, T>> where Self: 'a;
    type State = Option<ComponentId>;
    type ReadOnly = Option<&'static T>;
    type AccessKey = Option<WriteKey<T>>;
    type Columns<'a> = Option<DenseColumnRef<'a, T>> where Self: 'a;
    const NEEDS_ENTITY: bool = false;

    fn init_state(world: &World) -> Self::State {
        resolve_data_id::<T>(world)
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(None)
    }

    fn fetch_mut<'a>(
        state: &Self::State,
        world: WorldMut<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            fetch_page_mut_with_presence(state, world.get_mut(), chunk, segment)
                .map(|(fetch, presence)| OptMutPageFetch { fetch, presence }),
        )
    }

    fn chunk_not_empty_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn item<'a>(fetch: &Self::Fetch<'a>, _entity: Entity, offset: usize) -> Self::Item<'a>
    where
        Self: 'a,
    {
        let opt = fetch.as_ref()?;
        opt.has_slot(offset)
            .then(|| unsafe { opt.fetch.get_mut(offset) })
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>, writes: &mut Vec<TypeId>) {
        writes.push(TypeId::of::<T>());
    }

    fn prepare_columns<'a>(state: &Self::State, world: &'a World) -> Option<Self::Columns<'a>>
    where
        Self: 'a,
    {
        Some(resolve_dense_column(state, world))
    }

    #[inline(always)]
    fn chunk_not_empty_from_columns<'a>(_columns: &Self::Columns<'a>, _chunk: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    #[inline(always)]
    unsafe fn fetch_from_columns<'a>(
        columns: &Self::Columns<'a>,
        chunk: usize,
        segment: usize,
        _masks: &mut [u64; BLOCKS_PER_SEGMENT],
    ) -> Option<Self::Fetch<'a>>
    where
        Self: 'a,
    {
        Some(
            columns
                .as_ref()
                // SAFETY: forwarded from caller.
                .and_then(|c| unsafe { acquire_page_mut_from(c, chunk, segment) })
                .map(|(fetch, presence)| OptMutPageFetch { fetch, presence }),
        )
    }
}

macro_rules! impl_query_data_tuple {
    ($(($T:ident, $t:ident, $p:ident)),+) => {
        impl<$($T: QueryData),+> crate::sealed::QueryData for ($($T,)+) {}
        impl<$($T: QueryData),+> QueryData for ($($T,)+) {
            type Item<'a> = ($($T::Item<'a>,)+) where Self: 'a;
            type Fetch<'a> = ($($T::Fetch<'a>,)+) where Self: 'a;
            type State = ($($T::State,)+);
            type ReadOnly = ($($T::ReadOnly,)+);
            type AccessKey = ($($T::AccessKey,)+);
            type Columns<'a> = ($($T::Columns<'a>,)+) where Self: 'a;
            const READ_ONLY: bool = true $(&& $T::READ_ONLY)+;
            const NEEDS_ENTITY: bool = false $(|| $T::NEEDS_ENTITY)+;

            fn init_state(world: &World) -> Self::State {
                ($($T::init_state(world),)+)
            }

            fn fetch<'a>(
                state: &Self::State,
                world: &'a World,
                chunk: usize,
                segment: usize,
            ) -> Option<Self::Fetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::fetch($t, world, chunk, segment)?,)+))
            }

            fn fetch_mask<'a>(
                state: &Self::State,
                world: &'a World,
                chunk: usize,
                segment: usize,
                masks: &mut [u64; BLOCKS_PER_SEGMENT],
            ) -> Option<Self::Fetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::fetch_mask($t, world, chunk, segment, masks)?,)+))
            }

            fn fetch_mut<'a>(
                state: &Self::State,
                world: WorldMut<'a>,
                chunk: usize,
                segment: usize,
            ) -> Option<Self::Fetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::fetch_mut($t, world, chunk, segment)?,)+))
            }

            fn fetch_mut_mask<'a>(
                state: &Self::State,
                world: WorldMut<'a>,
                chunk: usize,
                segment: usize,
                masks: &mut [u64; BLOCKS_PER_SEGMENT],
            ) -> Option<Self::Fetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::fetch_mut_mask($t, world, chunk, segment, masks)?,)+))
            }

            fn chunk_not_empty_mask(
                state: &Self::State,
                world: &World,
                chunk: usize,
            ) -> u64 {
                let ($($t,)+) = state;
                let mut mask = u64::MAX;
                $(mask &= $T::chunk_not_empty_mask($t, world, chunk);)+
                mask
            }

            #[inline(always)]
            fn item<'a>(
                fetch: &Self::Fetch<'a>,
                entity: Entity,
                offset: usize,
            ) -> Self::Item<'a>
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                ($($T::item($t, entity, offset),)+)
            }

            fn mark_changed_block(
                state: &Self::State,
                world: &mut World,
                base_slot: usize,
            ) {
                let ($($t,)+) = state;
                $($T::mark_changed_block($t, world, base_slot);)+
            }

            fn add_accesses(
                state: &Self::State,
                reads: &mut Vec<TypeId>,
                writes: &mut Vec<TypeId>,
            ) {
                let ($($t,)+) = state;
                $($T::add_accesses($t, reads, writes);)+
            }

            #[inline(always)]
            fn prepare_columns<'a>(
                state: &Self::State,
                world: &'a World,
            ) -> Option<Self::Columns<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::prepare_columns($t, world)?,)+))
            }

            #[inline(always)]
            fn chunk_not_empty_from_columns<'a>(
                columns: &Self::Columns<'a>,
                chunk: usize,
            ) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = columns;
                let mut mask = u64::MAX;
                $(mask &= $T::chunk_not_empty_from_columns($t, chunk);)+
                mask
            }

            #[inline(always)]
            unsafe fn fetch_from_columns<'a>(
                columns: &Self::Columns<'a>,
                chunk: usize,
                segment: usize,
                masks: &mut [u64; BLOCKS_PER_SEGMENT],
            ) -> Option<Self::Fetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = columns;
                Some(($(unsafe { $T::fetch_from_columns($t, chunk, segment, masks)? },)+))
            }
        }
    };
}

impl_query_data_tuple!((A, a, pa));
impl_query_data_tuple!((A, a, pa), (B, b, pb));
impl_query_data_tuple!((A, a, pa), (B, b, pb), (C, c, pc));
impl_query_data_tuple!((A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd));
impl_query_data_tuple!((A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe));
impl_query_data_tuple!((A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf));
impl_query_data_tuple!((A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg));
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk), (L, l, pl)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk), (L, l, pl), (M, m, pm)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk), (L, l, pl), (M, m, pm), (N, n, pn)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk), (L, l, pl), (M, m, pm), (N, n, pn), (O, o, po)
);
impl_query_data_tuple!(
    (A, a, pa), (B, b, pb), (C, c, pc), (D, d, pd), (E, e, pe), (F, f, pf), (G, g, pg), (H, h, ph),
    (I, i, pi), (J, j, pj), (K, k, pk), (L, l, pl), (M, m, pm), (N, n, pn), (O, o, po), (P, p, pp)
);
