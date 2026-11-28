use std::any::TypeId;
use std::marker::PhantomData;

use crate::storage::{BLOCKS_PER_SEGMENT, SEGMENTS_PER_CHUNK};
use crate::tracking::{ChangeBand, ChangeWindow};
use crate::registry::StorageKind;
use crate::{Component, ComponentId, World};

mod list;

pub use list::FilterList;

/// A query filter with a chunk-level block mask and a block-level slot mask.
///
/// Sealed trait: compose filters using [`With`], [`Without`], [`Any`],
/// [`And`], [`Or`], [`Added`], [`Changed`], [`Deleted`], [`Nothing`], and tuples.
///
/// ```compile_fail
/// use nagara_ecs::{QueryFilter, World};
/// struct CustomFilter;
/// impl QueryFilter for CustomFilter {
///     type State = ();
///     type Fetch<'a> = ();
/// }
/// ```
pub trait QueryFilter: crate::sealed::QueryFilter {
    #[doc(hidden)]
    type State: Send + Sync + 'static;
    #[doc(hidden)]
    type Fetch<'a>
    where
        Self: 'a;

    /// Whether this filter depends on the ambient change window.
    ///
    /// Prepared query plans use this to rebuild when the window moves without
    /// a structural revision. Plain presence filters leave it `false`.
    const TRACKS_CHANGES: bool = false;

    #[doc(hidden)]
    fn init_state(world: &World) -> Self::State;

    #[doc(hidden)]
    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64;

    #[doc(hidden)]
    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>);
}

/// Matches entities that have every component in `T`.
pub struct With<T: FilterList>(PhantomData<T>);

/// Matches entities that have at least one component in `T`.
pub struct Any<T: FilterList>(PhantomData<T>);

/// Matches entities that have none of the components in `T`.
pub struct Without<T: FilterList>(PhantomData<T>);

/// AND of two filters.
pub struct And<A: QueryFilter, B: QueryFilter>(PhantomData<(A, B)>);

/// OR of two filters.
pub struct Or<A: QueryFilter, B: QueryFilter>(PhantomData<(A, B)>);

/// Matches every entity.
pub struct Nothing;

impl crate::sealed::QueryFilter for () {}
impl QueryFilter for () {
    type State = ();
    type Fetch<'a> = ();

    fn init_state(_world: &World) {}

    fn chunk_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {}

    fn block_mask<'a>(_fetch: &Self::Fetch<'a>, _block: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>) {}
}

impl crate::sealed::QueryFilter for Nothing {}
impl QueryFilter for Nothing {
    type State = ();
    type Fetch<'a> = ();

    fn init_state(_world: &World) {}

    fn chunk_mask(_state: &Self::State, _world: &World, _chunk: usize) -> u64 {
        u64::MAX
    }

    fn fetch<'a>(
        _state: &Self::State,
        _world: &'a World,
        _chunk: usize,
        _segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {}

    fn block_mask<'a>(_fetch: &Self::Fetch<'a>, _block: usize) -> u64
    where
        Self: 'a,
    {
        u64::MAX
    }

    fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>) {}
}

/// Matches entities where `T` became present in the ambient change window.
pub struct Added<T: Component>(PhantomData<T>);

/// Matches entities where `T` changed value in the ambient change window.
///
/// A tag has no value to observe, so `Changed<Tag>` is rejected.
pub struct Changed<T: Component>(PhantomData<T>);

/// Matches live entities where `T` became absent in the ambient change window.
///
/// Current presence is not required; combine with [`Without`] to require absence.
/// A despawn is not a `Deleted` match.
pub struct Deleted<T: Component>(PhantomData<T>);

#[doc(hidden)]
#[derive(Debug, Copy, Clone)]
pub struct ChangeFilterState {
    id: Option<ComponentId>,
    band: ChangeBand,
    window: ChangeWindow,
    require_presence: bool,
}

#[doc(hidden)]
#[derive(Debug, Copy, Clone)]
pub struct ChangeFilterFetch {
    marks: [u64; BLOCKS_PER_SEGMENT],
    presence: [u64; BLOCKS_PER_SEGMENT],
}

fn band_name(band: ChangeBand) -> &'static str {
    match band {
        ChangeBand::Added => "Added",
        ChangeBand::Changed => "Changed",
        ChangeBand::Deleted => "Deleted",
    }
}

fn disabled_state(world: &World, band: ChangeBand) -> ChangeFilterState {
    ChangeFilterState {
        id: None,
        band,
        window: world.change_window(),
        require_presence: band != ChangeBand::Deleted,
    }
}

fn init_change_state<T: Component>(world: &World, band: ChangeBand) -> ChangeFilterState {
    let disabled = disabled_state(world, band);
    let Some(id) = world.component_registry.id::<T>() else {
        debug_assert!(
            false,
            "{}<{}> requires an opted-in tracked type; call World::track or World::track_tag",
            band_name(band),
            std::any::type_name::<T>()
        );
        return disabled;
    };
    let meta = *world.component_registry.meta(id);
    if band == ChangeBand::Changed && meta.storage == StorageKind::Tag {
        #[cfg(debug_assertions)]
        panic!(
            "Changed<{}> is invalid for a tag: tags have no value to observe",
            std::any::type_name::<T>()
        );
        #[cfg(not(debug_assertions))]
        return disabled;
    }
    if !meta.tracked.contains(band.mask()) {
        debug_assert!(
            false,
            "{}<{}> requires the type to be tracked with that band",
            band_name(band),
            std::any::type_name::<T>()
        );
        return disabled;
    }
    ChangeFilterState {
        id: Some(id),
        band,
        window: world.change_window(),
        require_presence: band != ChangeBand::Deleted,
    }
}

pub(super) fn presence_segment_words(
    world: &World,
    id: ComponentId,
    chunk: usize,
    segment: usize,
) -> [u64; BLOCKS_PER_SEGMENT] {
    let Some(column) = world
        .component_columns
        .get(id.index())
        .and_then(std::sync::OnceLock::get)
    else {
        return [0; BLOCKS_PER_SEGMENT];
    };
    column
        .presence()
        .segment_words(chunk, segment)
        .unwrap_or([0; BLOCKS_PER_SEGMENT])
}

fn presence_not_empty(world: &World, id: ComponentId, chunk: usize) -> u64 {
    world
        .component_columns
        .get(id.index())
        .and_then(std::sync::OnceLock::get)
        .map_or(0, |column| column.presence().not_empty_word(chunk))
}

fn change_chunk_mask(state: &ChangeFilterState, world: &World, chunk: usize) -> u64 {
    let Some(id) = state.id else {
        return 0;
    };
    let marks = world
        .tracking
        .window_chunk_mask(id, chunk, state.window, state.band);
    if state.require_presence {
        marks & presence_not_empty(world, id, chunk)
    } else {
        marks
    }
}

fn change_fetch(
    state: &ChangeFilterState,
    world: &World,
    chunk: usize,
    segment: usize,
) -> ChangeFilterFetch {
    let Some(id) = state.id else {
        return ChangeFilterFetch {
            marks: [0; BLOCKS_PER_SEGMENT],
            presence: [0; BLOCKS_PER_SEGMENT],
        };
    };
    let global_segment = chunk * SEGMENTS_PER_CHUNK + segment;
    let marks = world
        .tracking
        .window_segment_words(id, global_segment, state.window, state.band);
    let presence = if state.require_presence {
        presence_segment_words(world, id, chunk, segment)
    } else {
        [u64::MAX; BLOCKS_PER_SEGMENT]
    };
    ChangeFilterFetch { marks, presence }
}

fn change_block_mask(fetch: &ChangeFilterFetch, block: usize) -> u64 {
    fetch.marks[block] & fetch.presence[block]
}

macro_rules! impl_change_filter {
    ($filter:ident, $band:expr) => {
        impl<T: Component> crate::sealed::QueryFilter for $filter<T> {}
        impl<T: Component> QueryFilter for $filter<T> {
            type State = ChangeFilterState;
            type Fetch<'a> = ChangeFilterFetch where Self: 'a;
            const TRACKS_CHANGES: bool = true;

            fn init_state(world: &World) -> Self::State {
                init_change_state::<T>(world, $band)
            }

            fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
                change_chunk_mask(state, world, chunk)
            }

            fn fetch<'a>(
                state: &Self::State,
                world: &'a World,
                chunk: usize,
                segment: usize,
            ) -> Self::Fetch<'a>
            where
                Self: 'a,
            {
                change_fetch(state, world, chunk, segment)
            }

            fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                change_block_mask(fetch, block)
            }

            fn add_accesses(_state: &Self::State, _reads: &mut Vec<TypeId>) {}
        }
    };
}

impl_change_filter!(Added, ChangeBand::Added);
impl_change_filter!(Changed, ChangeBand::Changed);
impl_change_filter!(Deleted, ChangeBand::Deleted);

impl<T: FilterList> crate::sealed::QueryFilter for With<T> {}
impl<T: FilterList> QueryFilter for With<T> {
    type State = T::State;
    type Fetch<'a> = T::Fetch<'a> where Self: 'a;

    fn init_state(world: &World) -> Self::State {
        T::init_state(world)
    }

    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        T::chunk_not_empty(state, world, chunk)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {
        T::fetch(state, world, chunk, segment)
    }

    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        T::block_all(fetch, block)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
        T::add_accesses(state, reads);
    }
}

impl<T: FilterList> crate::sealed::QueryFilter for Without<T> {}
impl<T: FilterList> QueryFilter for Without<T> {
    type State = T::State;
    type Fetch<'a> = T::Fetch<'a> where Self: 'a;

    fn init_state(world: &World) -> Self::State {
        T::init_state(world)
    }

    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        T::chunk_not_full(state, world, chunk)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {
        T::fetch(state, world, chunk, segment)
    }

    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        T::block_none(fetch, block)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
        T::add_accesses(state, reads);
    }
}

impl<T: FilterList> crate::sealed::QueryFilter for Any<T> {}
impl<T: FilterList> QueryFilter for Any<T> {
    type State = T::State;
    type Fetch<'a> = T::Fetch<'a> where Self: 'a;

    fn init_state(world: &World) -> Self::State {
        T::init_state(world)
    }

    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        T::chunk_any_not_empty(state, world, chunk)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {
        T::fetch(state, world, chunk, segment)
    }

    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        T::block_any(fetch, block)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
        T::add_accesses(state, reads);
    }
}

impl<A: QueryFilter, B: QueryFilter> crate::sealed::QueryFilter for And<A, B> {}
impl<A: QueryFilter, B: QueryFilter> QueryFilter for And<A, B> {
    type State = (A::State, B::State);
    type Fetch<'a> = (A::Fetch<'a>, B::Fetch<'a>) where Self: 'a;
    const TRACKS_CHANGES: bool = A::TRACKS_CHANGES || B::TRACKS_CHANGES;

    fn init_state(world: &World) -> Self::State {
        (A::init_state(world), B::init_state(world))
    }

    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        A::chunk_mask(&state.0, world, chunk) & B::chunk_mask(&state.1, world, chunk)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {
        (
            A::fetch(&state.0, world, chunk, segment),
            B::fetch(&state.1, world, chunk, segment),
        )
    }

    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        A::block_mask(&fetch.0, block) & B::block_mask(&fetch.1, block)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
        A::add_accesses(&state.0, reads);
        B::add_accesses(&state.1, reads);
    }
}

impl<A: QueryFilter, B: QueryFilter> crate::sealed::QueryFilter for Or<A, B> {}
impl<A: QueryFilter, B: QueryFilter> QueryFilter for Or<A, B> {
    type State = (A::State, B::State);
    type Fetch<'a> = (A::Fetch<'a>, B::Fetch<'a>) where Self: 'a;
    const TRACKS_CHANGES: bool = A::TRACKS_CHANGES || B::TRACKS_CHANGES;

    fn init_state(world: &World) -> Self::State {
        (A::init_state(world), B::init_state(world))
    }

    fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
        A::chunk_mask(&state.0, world, chunk) | B::chunk_mask(&state.1, world, chunk)
    }

    fn fetch<'a>(
        state: &Self::State,
        world: &'a World,
        chunk: usize,
        segment: usize,
    ) -> Self::Fetch<'a>
    where
        Self: 'a,
    {
        (
            A::fetch(&state.0, world, chunk, segment),
            B::fetch(&state.1, world, chunk, segment),
        )
    }

    fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        A::block_mask(&fetch.0, block) | B::block_mask(&fetch.1, block)
    }

    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
        A::add_accesses(&state.0, reads);
        B::add_accesses(&state.1, reads);
    }
}

macro_rules! impl_query_filter_tuple {
    ($(($T:ident, $t:ident)),+) => {
        impl<$($T: QueryFilter),+> crate::sealed::QueryFilter for ($($T,)+) {}
        impl<$($T: QueryFilter),+> QueryFilter for ($($T,)+) {
            type State = ($($T::State,)+);
            type Fetch<'a> = ($($T::Fetch<'a>,)+) where Self: 'a;
            const TRACKS_CHANGES: bool = false $(|| $T::TRACKS_CHANGES)+;

            fn init_state(world: &World) -> Self::State {
                ($($T::init_state(world),)+)
            }

            fn chunk_mask(state: &Self::State, world: &World, chunk: usize) -> u64 {
                let ($($t,)+) = state;
                let mut mask = u64::MAX;
                $(mask &= $T::chunk_mask($t, world, chunk);)+
                mask
            }

            fn fetch<'a>(
                state: &Self::State,
                world: &'a World,
                chunk: usize,
                segment: usize,
            ) -> Self::Fetch<'a>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                ($($T::fetch($t, world, chunk, segment),)+)
            }

            fn block_mask<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                let mut mask = u64::MAX;
                $(mask &= $T::block_mask($t, block);)+
                mask
            }

            fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
                let ($($t,)+) = state;
                $($T::add_accesses($t, reads);)+
            }
        }
    };
}

impl_query_filter_tuple!((A, a));
impl_query_filter_tuple!((A, a), (B, b));
impl_query_filter_tuple!((A, a), (B, b), (C, c));
impl_query_filter_tuple!((A, a), (B, b), (C, c), (D, d));
impl_query_filter_tuple!((A, a), (B, b), (C, c), (D, d), (E, e));
impl_query_filter_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f));
impl_query_filter_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g));
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o)
);
impl_query_filter_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o), (P, p)
);
