use std::sync::atomic::{AtomicU32, Ordering};

use crate::{Component, Entity, World, WorldId};

use super::{
    DenseColumnRef, DenseMutPageFetch, DensePageFetch, QueryData, Unchanged,
    acquire_dense_mut_page_from, acquire_dense_page_from, resolve_dense_column,
};

/// Required query data that can be borrowed as a contiguous run.
///
/// Implemented for `&T`, `&mut T`, and tuples of those. `Entity` and
/// `Option<&T>` stay on the per-item query path.
pub trait RunData: QueryData + crate::sealed::RunData {
    /// Contiguous slice or tuple of slices yielded for a dense run.
    type Run<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    type DenseColumn<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    type DenseFetch<'a>
    where
        Self: 'a;

    #[doc(hidden)]
    /// # Safety
    ///
    /// `start..start + len` must be a contiguous range of initialized slots in
    /// the segment fetched by `fetch`, and mutable runs must be disjoint.
    unsafe fn run<'page>(
        fetch: &Self::Fetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page;

    /// Resolves typed columns once before the dense read chunk/segment loop.
    #[doc(hidden)]
    fn prepare_dense<'a>(state: &Self::State, world: &'a World) -> Option<Self::DenseColumn<'a>>
    where
        Self: 'a;

    /// Fetches a zero-alloc dense view from pre-resolved columns.
    ///
    /// # Safety
    ///
    /// For mutable `RunData`, the caller must hold exclusive world access and
    /// have verified component access disjointness via `check_access`, and must
    /// not alias the returned mutable page borrows with any other live fetch.
    #[doc(hidden)]
    unsafe fn fetch_dense_from<'a>(
        columns: &Self::DenseColumn<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::DenseFetch<'a>>
    where
        Self: 'a;

    #[doc(hidden)]
    fn dense_chunk_not_empty<'a>(columns: &Self::DenseColumn<'a>, chunk: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    fn dense_required_word<'a>(fetch: &Self::DenseFetch<'a>, block: usize) -> u64
    where
        Self: 'a;

    #[doc(hidden)]
    /// # Safety
    ///
    /// `start..start + len` must be a contiguous initialized range in `fetch`,
    /// and mutable runs must be disjoint.
    unsafe fn dense_run<'page>(
        fetch: &Self::DenseFetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page;
}

/// Identity of one contiguous run of matching slots.
#[derive(Clone, Copy, Debug)]
pub struct RunMeta<'a> {
    world_id: WorldId,
    base_slot: u32,
    start: usize,
    len: usize,
    generations: &'a [AtomicU32],
}

impl<'a> RunMeta<'a> {
    #[inline(always)]
    pub(crate) fn new(
        world_id: WorldId,
        base_slot: u32,
        start: usize,
        len: usize,
        generations: &'a [AtomicU32],
    ) -> Self {
        RunMeta {
            world_id,
            base_slot,
            start,
            len,
            generations,
        }
    }

    /// Number of slots in this run.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether this run has no slots.
    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Local-index base slot of this run.
    #[inline(always)]
    pub fn base_slot(&self) -> u32 {
        self.base_slot
    }

    /// Entity at `index` within this run.
    #[inline(always)]
    pub fn entity(&self, index: usize) -> Entity {
        debug_assert!(
            index < self.len,
            "run index {index} exceeds run length {}",
            self.len
        );
        Entity::new_unchecked(
            self.world_id,
            self.base_slot + index as u32,
            self.generations[self.start + index].load(Ordering::Acquire),
        )
    }
}

impl<T: Component> crate::sealed::RunData for &T {}
impl<T: Component> RunData for &T {
    type Run<'a>
        = &'a [T]
    where
        Self: 'a;
    type DenseColumn<'a>
        = DenseColumnRef<'a, T>
    where
        Self: 'a;
    type DenseFetch<'a>
        = DensePageFetch<'a, T>
    where
        Self: 'a;

    #[inline(always)]
    unsafe fn run<'page>(
        fetch: &Self::Fetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        fetch.slice(start, len)
    }

    #[inline(always)]
    fn prepare_dense<'a>(state: &Self::State, world: &'a World) -> Option<Self::DenseColumn<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    unsafe fn fetch_dense_from<'a>(
        column: &Self::DenseColumn<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::DenseFetch<'a>>
    where
        Self: 'a,
    {
        acquire_dense_page_from(column, chunk, segment)
    }

    #[inline(always)]
    fn dense_chunk_not_empty<'a>(column: &Self::DenseColumn<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        column.not_empty_word(chunk)
    }

    #[inline(always)]
    fn dense_required_word<'a>(fetch: &Self::DenseFetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.presence_word(block)
    }

    #[inline(always)]
    unsafe fn dense_run<'page>(
        fetch: &Self::DenseFetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        fetch.slice(start, len)
    }
}

impl<T: Component> crate::sealed::RunData for &mut T {}
impl<T: Component> RunData for &mut T {
    type Run<'a>
        = &'a mut [T]
    where
        Self: 'a;
    type DenseColumn<'a>
        = DenseColumnRef<'a, T>
    where
        Self: 'a;
    type DenseFetch<'a>
        = DenseMutPageFetch<'a, T>
    where
        Self: 'a;

    #[inline(always)]
    unsafe fn run<'page>(
        fetch: &Self::Fetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        unsafe { fetch.slice_mut(start, len) }
    }

    #[inline(always)]
    fn prepare_dense<'a>(state: &Self::State, world: &'a World) -> Option<Self::DenseColumn<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    unsafe fn fetch_dense_from<'a>(
        column: &Self::DenseColumn<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::DenseFetch<'a>>
    where
        Self: 'a,
    {
        // SAFETY: forwarded from caller.
        unsafe { acquire_dense_mut_page_from(column, chunk, segment) }
    }

    #[inline(always)]
    fn dense_chunk_not_empty<'a>(column: &Self::DenseColumn<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        column.not_empty_word(chunk)
    }

    #[inline(always)]
    fn dense_required_word<'a>(fetch: &Self::DenseFetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.presence_word(block)
    }

    #[inline(always)]
    unsafe fn dense_run<'page>(
        fetch: &Self::DenseFetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        unsafe { fetch.slice_mut(start, len) }
    }
}

impl<T: Component> crate::sealed::RunData for Unchanged<T> {}
impl<T: Component> RunData for Unchanged<T> {
    type Run<'a>
        = &'a mut [T]
    where
        Self: 'a;
    type DenseColumn<'a>
        = DenseColumnRef<'a, T>
    where
        Self: 'a;
    type DenseFetch<'a>
        = DenseMutPageFetch<'a, T>
    where
        Self: 'a;

    #[inline(always)]
    unsafe fn run<'page>(
        fetch: &Self::Fetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        unsafe { fetch.slice_mut(start, len) }
    }

    #[inline(always)]
    fn prepare_dense<'a>(state: &Self::State, world: &'a World) -> Option<Self::DenseColumn<'a>>
    where
        Self: 'a,
    {
        resolve_dense_column(state, world)
    }

    #[inline(always)]
    unsafe fn fetch_dense_from<'a>(
        column: &Self::DenseColumn<'a>,
        chunk: usize,
        segment: usize,
    ) -> Option<Self::DenseFetch<'a>>
    where
        Self: 'a,
    {
        // SAFETY: forwarded from caller.
        unsafe { acquire_dense_mut_page_from(column, chunk, segment) }
    }

    #[inline(always)]
    fn dense_chunk_not_empty<'a>(column: &Self::DenseColumn<'a>, chunk: usize) -> u64
    where
        Self: 'a,
    {
        column.not_empty_word(chunk)
    }

    #[inline(always)]
    fn dense_required_word<'a>(fetch: &Self::DenseFetch<'a>, block: usize) -> u64
    where
        Self: 'a,
    {
        fetch.presence_word(block)
    }

    #[inline(always)]
    unsafe fn dense_run<'page>(
        fetch: &Self::DenseFetch<'page>,
        start: usize,
        len: usize,
    ) -> Self::Run<'page>
    where
        Self: 'page,
    {
        unsafe { fetch.slice_mut(start, len) }
    }
}

macro_rules! impl_run_data_tuple {
    ($(($T:ident, $t:ident)),+) => {
        impl<$($T: RunData),+> crate::sealed::RunData for ($($T,)+) {}
        impl<$($T: RunData),+> RunData for ($($T,)+) {
            type Run<'a> = ($($T::Run<'a>,)+) where Self: 'a;
            type DenseColumn<'a> = ($($T::DenseColumn<'a>,)+) where Self: 'a;
            type DenseFetch<'a> = ($($T::DenseFetch<'a>,)+) where Self: 'a;

            #[inline(always)]
            unsafe fn run<'page>(
                fetch: &Self::Fetch<'page>,
                start: usize,
                len: usize,
            ) -> Self::Run<'page>
            where
                Self: 'page,
            {
                let ($($t,)+) = fetch;
                ($(unsafe { $T::run($t, start, len) },)+)
            }

            #[inline(always)]
            fn prepare_dense<'a>(
                state: &Self::State,
                world: &'a World,
            ) -> Option<Self::DenseColumn<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = state;
                Some(($($T::prepare_dense($t, world)?,)+))
            }

            #[inline(always)]
            unsafe fn fetch_dense_from<'a>(
                columns: &Self::DenseColumn<'a>,
                chunk: usize,
                segment: usize,
            ) -> Option<Self::DenseFetch<'a>>
            where
                Self: 'a,
            {
                let ($($t,)+) = columns;
                Some(($(unsafe { $T::fetch_dense_from($t, chunk, segment)? },)+))
            }

            #[inline(always)]
            fn dense_chunk_not_empty<'a>(columns: &Self::DenseColumn<'a>, chunk: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = columns;
                let mut mask = u64::MAX;
                $(mask &= $T::dense_chunk_not_empty($t, chunk);)+
                mask
            }

            #[inline(always)]
            fn dense_required_word<'a>(fetch: &Self::DenseFetch<'a>, block: usize) -> u64
            where
                Self: 'a,
            {
                let ($($t,)+) = fetch;
                let mut mask = u64::MAX;
                $(mask &= $T::dense_required_word($t, block);)+
                mask
            }

            #[inline(always)]
            unsafe fn dense_run<'page>(
                fetch: &Self::DenseFetch<'page>,
                start: usize,
                len: usize,
            ) -> Self::Run<'page>
            where
                Self: 'page,
            {
                let ($($t,)+) = fetch;
                ($(unsafe { $T::dense_run($t, start, len) },)+)
            }
        }
    };
}

impl_run_data_tuple!((A, a));
impl_run_data_tuple!((A, a), (B, b));
impl_run_data_tuple!((A, a), (B, b), (C, c));
impl_run_data_tuple!((A, a), (B, b), (C, c), (D, d));
impl_run_data_tuple!((A, a), (B, b), (C, c), (D, d), (E, e));
impl_run_data_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f));
impl_run_data_tuple!((A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g));
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o)
);
impl_run_data_tuple!(
    (A, a), (B, b), (C, c), (D, d), (E, e), (F, f), (G, g), (H, h), (I, i), (J, j),
    (K, k), (L, l), (M, m), (N, n), (O, o), (P, p)
);
