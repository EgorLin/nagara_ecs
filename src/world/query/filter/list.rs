use std::any::TypeId;

use crate::storage::BLOCKS_PER_SEGMENT;
use crate::{Component, ComponentId, World};

/// A list of component types accepted by [`With`](crate::With),
/// [`Without`](crate::Without), and [`Any`](crate::Any).
///
/// Implemented for a single `Component` and for tuples of components.
pub trait FilterList: crate::sealed::FilterList {
    #[doc(hidden)]
    type State: Send + Sync + 'static;
    #[doc(hidden)]
    type Fetch<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    fn init_state(world: &World) -> Self::State;

    #[doc(hidden)]
    fn chunk_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64;

    #[doc(hidden)]
    fn chunk_not_full(state: &Self::State, world: &World, chunk: usize) -> u64;

    #[doc(hidden)]
    fn chunk_any_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64;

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
    fn block_all<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    fn block_none<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    fn block_any<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>);
}

impl<T: Component> crate::sealed::FilterList for T {}
impl<T: Component> FilterList for T {
    type State = Option<ComponentId>;
    type Fetch<'a>
        = Option<[u64; BLOCKS_PER_SEGMENT]>
    where
        Self: 'a;

    fn init_state(world: &World) -> Self::State {
        world.component_registry.id::<T>()
    }

    fn chunk_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64 {
        let Some(id) = *state else {
            return 0;
        };
        world
            .component_columns
            .get(id.index())
            .and_then(|column| column.get())
            .map_or(0, |column| column.presence().not_empty_word(chunk))
    }

    fn chunk_not_full(state: &Self::State, world: &World, chunk: usize) -> u64 {
        let Some(id) = *state else {
            return u64::MAX;
        };
        world
            .component_columns
            .get(id.index())
            .and_then(|column| column.get())
            .map_or(u64::MAX, |column| !column.presence().full_word(chunk))
    }

    fn chunk_any_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64 {
        Self::chunk_not_empty(state, world, chunk)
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
        let id = (*state)?;
        let column = world
            .component_columns
            .get(id.index())?
            .get()?;
        column.presence().segment_words(chunk, segment)
    }

    fn block_all<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.map_or(0, |words| words[block])
    }

    fn block_none<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.map_or(u64::MAX, |words| !words[block])
    }

    fn block_any<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.map_or(0, |words| words[block])
    }

    fn add_accesses(_state: &Self::State, reads: &mut Vec<TypeId>) {
        reads.push(TypeId::of::<T>());
    }
}

macro_rules! impl_filter_list_tuple {
    ($(($T:ident, $t:ident)),+) => {
        impl<$($T: FilterList),+> crate::sealed::FilterList for ($($T,)+) {}
        impl<$($T: FilterList),+> FilterList for ($($T,)+) {
            type State = ($($T::State,)+);
            type Fetch<'a> = ($($T::Fetch<'a>,)+) where Self: 'a;

            fn init_state(world: &World) -> Self::State {
                ($($T::init_state(world),)+)
            }

            fn chunk_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64 {
                let ($($t,)+) = state;
                let mut mask = u64::MAX;
                $(mask &= $T::chunk_not_empty($t, world, chunk);)+
                mask
            }

            fn chunk_not_full(state: &Self::State, world: &World, chunk: usize) -> u64 {
                let ($($t,)+) = state;
                let mut mask = u64::MAX;
                $(mask &= $T::chunk_not_full($t, world, chunk);)+
                mask
            }

            fn chunk_any_not_empty(state: &Self::State, world: &World, chunk: usize) -> u64 {
                let ($($t,)+) = state;
                let mut mask = 0;
                $(mask |= $T::chunk_any_not_empty($t, world, chunk);)+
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

            fn block_all<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                let mut mask = u64::MAX;
                $(mask &= $T::block_all($t, block);)+
                mask
            }

            fn block_none<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                let mut mask = u64::MAX;
                $(mask &= $T::block_none($t, block);)+
                mask
            }

            fn block_any<'a>(fetch: &Self::Fetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                let mut mask = 0;
                $(mask |= $T::block_any($t, block);)+
                mask
            }

            fn add_accesses(state: &Self::State, reads: &mut Vec<TypeId>) {
                let ($($t,)+) = state;
                $($T::add_accesses($t, reads);)+
            }
        }
    };
}

impl_filter_list_tuple!((A, a));
impl_filter_list_tuple!((A, a), (B, b));
impl_filter_list_tuple!((A, a), (B, b), (C, c));
impl_filter_list_tuple!((A, a), (B, b), (C, c), (D, d));
impl_filter_list_tuple!((A, a), (B, b), (C, c), (D, d), (E, e));
impl_filter_list_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f));
impl_filter_list_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g));
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o)
);
impl_filter_list_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o), (P, p)
);
