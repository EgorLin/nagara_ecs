use std::any::{Any, TypeId};
use std::marker::PhantomData;

use crate::storage::BLOCKS_PER_SEGMENT;
use crate::tracking::{ChangeTick, ChangeWindow};
use crate::world::Entities;
use crate::{Component, Entity, QueryData, QueryFilter, RunData, World, WorldId};

use super::iter::{BlockIter, DenseIter, QueryIter, check_access};
use super::parallel::{
    ParBlockIter, ParBlockIterMut, ParDenseIter, ParDenseIterMut, ParQueryIter, ParQueryIterMut,
};

/// Creates a cached query handle for filter `F`.
pub fn query<F: QueryFilter>() -> Query<F> {
    Query::new()
}

struct DataPlan {
    data_key: TypeId,
    checked_access_key: Option<TypeId>,
    state: Box<dyn Any + Send + Sync>,
    chunks: Vec<usize>,
}

#[cold]
#[inline(never)]
fn check_query_access<Q: QueryData>(state: &Q::State) {
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    Q::add_accesses(state, &mut reads, &mut writes);
    check_access(&reads, &writes);
}

/// Filter-first cached query handle.
///
/// Lazy-binds to a [`World`] on first use and automatically rebuilds its
/// cached component/chunk plan whenever the world's structural revision or
/// change-tracking window advances.
pub struct Query<F: QueryFilter = ()> {
    bound: Option<(WorldId, u64)>,
    structural_revision: u64,
    visible_change: ChangeTick,
    change_window: ChangeWindow,
    filter_state: Option<F::State>,
    data_plan: Option<DataPlan>,
    _filter: PhantomData<fn() -> F>,
}

impl<F: QueryFilter> Default for Query<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: QueryFilter> Query<F> {
    /// Creates an unbound query handle with zero allocations.
    pub fn new() -> Self {
        Self {
            bound: None,
            structural_revision: u64::MAX,
            visible_change: ChangeTick::default(),
            change_window: ChangeWindow::default(),
            filter_state: None,
            data_plan: None,
            _filter: PhantomData,
        }
    }

    fn check_world(&mut self, world: &World) {
        let id = world.id();
        let instance_id = world.instance_id();
        match self.bound {
            None => {
                self.bound = Some((id, instance_id));
            }
            Some((bound_id, bound_instance)) => {
                assert_eq!(bound_id, id, "Query belongs to a different World");
                assert_eq!(
                    bound_instance, instance_id,
                    "Query is stale: the WorldId was reused with a different world instance"
                );
            }
        }
    }

    /// Ensures the filter state is bound and up to date with `world`.
    pub fn update(&mut self, world: &World) {
        self.check_world(world);
        let revision = world.structural_revision();
        let visible_change = world.visible_change_tick();
        let change_window = world.change_window();
        let change_stale =
            F::TRACKS_CHANGES && (self.visible_change != visible_change || self.change_window != change_window);
        if self.filter_state.is_none() || self.structural_revision != revision || change_stale {
            let filter_state = F::init_state(world);
            self.filter_state = Some(filter_state);
            self.visible_change = visible_change;
            self.change_window = change_window;
            self.structural_revision = revision;
            self.data_plan = None;
        }
    }

    fn prepare_data<Q: QueryData>(&mut self, world: &World, mutable: bool) -> (&Q::State, &F::State, &[usize]) {
        self.update(world);
        let data_key = TypeId::of::<Q::ReadOnly>();
        let needs_rebuild = match &self.data_plan {
            Some(plan) => plan.data_key != data_key,
            None => true,
        };
        if needs_rebuild {
            let state = Q::init_state(world);
            let checked_access_key = if mutable {
                check_query_access::<Q>(&state);
                Some(TypeId::of::<Q::AccessKey>())
            } else {
                None
            };
            let filter_state = self.filter_state.as_ref().expect("filter state initialized");
            let mut chunks = Vec::new();
            for chunk in 0..world.allocated_chunk_count() {
                let alive = world.entity_dir.chunk_alive_not_empty(chunk);
                if alive == 0 {
                    continue;
                }
                let required = Q::chunk_not_empty_mask(&state, world, chunk);
                let filtered = F::chunk_mask(filter_state, world, chunk);
                if alive & required & filtered != 0 {
                    chunks.push(chunk);
                }
            }
            self.data_plan = Some(DataPlan {
                data_key,
                checked_access_key,
                state: Box::new(state),
                chunks,
            });
        } else if mutable {
            let access_key = TypeId::of::<Q::AccessKey>();
            let plan = self.data_plan.as_mut().expect("data plan present");
            if plan.checked_access_key != Some(access_key) {
                let state = plan
                    .state
                    .downcast_ref::<Q::State>()
                    .expect("data plan state type matches Q::State");
                check_query_access::<Q>(state);
                plan.checked_access_key = Some(access_key);
            }
        }

        let plan = self.data_plan.as_ref().expect("data plan initialized");
        let state = plan
            .state
            .downcast_ref::<Q::State>()
            .expect("data plan state type matches Q::State");
        let filter_state = self.filter_state.as_ref().expect("filter state initialized");
        (state, filter_state, &plan.chunks)
    }

    /// Returns `true` if at least one live entity currently matches `F`.
    pub fn exists(&mut self, world: &World) -> bool {
        self.update(world);
        let filter_state = self.filter_state.as_ref().expect("filter state initialized");
        for chunk in 0..world.allocated_chunk_count() {
            let alive = world.entity_dir.chunk_alive_not_empty(chunk);
            if alive == 0 {
                continue;
            }
            let chunk_mask = alive & F::chunk_mask(filter_state, world, chunk);
            if chunk_mask == 0 {
                continue;
            }
            let mut seg_bits = chunk_mask;
            while seg_bits != 0 {
                let first_block = seg_bits.trailing_zeros() as usize;
                let seg_idx = first_block / BLOCKS_PER_SEGMENT;
                let seg_shift = seg_idx * BLOCKS_PER_SEGMENT;
                let seg_blocks = (chunk_mask >> seg_shift) & 0xF;
                seg_bits &= !(0xFu64 << seg_shift);

                let Some(segment) = world.entity_dir.segment_ref(chunk, seg_idx) else {
                    continue;
                };
                let filter_fetch = F::fetch(filter_state, world, chunk, seg_idx);
                let alive_words = segment.alive_words_snapshot();
                let mut block_bits = seg_blocks;
                while block_bits != 0 {
                    let b = block_bits.trailing_zeros() as usize;
                    block_bits &= block_bits - 1;
                    if alive_words[b] & F::block_mask(&filter_fetch, b) != 0 {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Returns the number of live entities matching `F`.
    ///
    /// Counts set bits across matching 64-slot blocks (`O(blocks)`) without
    /// iterating individual entities.
    pub fn count(&mut self, world: &World) -> usize {
        self.blocks::<()>(world)
            .map(|block| block.len() as usize)
            .sum()
    }

    /// Iterates matching live entities with exclusive access to each [`EntityMut`](crate::EntityMut).
    ///
    /// Performs zero heap allocations, even on a cold query.
    pub fn entities<'a, 'w>(&'a mut self, world: &'w mut World) -> Entities<'a, 'w, F> {
        self.update(world);
        let filter_state = self.filter_state.as_ref().expect("filter state initialized");
        Entities::new(world, filter_state)
    }

    /// Despawns entities matching `F` at the start of the call and returns the count.
    ///
    /// Uses the ordinary despawn path when hooks, tracking, or payload destructors
    /// are present. Entities created during the batch are never targets.
    pub fn despawn_batch(&mut self, world: &mut World) -> usize {
        if !world.can_despawn_blocks() {
            let targets: Vec<_> = self.iter::<Entity>(world).collect();
            return world.despawn_batch(targets);
        }

        let blocks: Vec<_> = self
            .blocks::<()>(world)
            .map(|block| (block.base_slot() as usize, block.mask()))
            .collect();
        blocks
            .into_iter()
            .map(|(base_slot, mask)| world.despawn_block(base_slot, mask))
            .sum()
    }

    /// Deletes component or tag `T` from the initial matches and counts removals.
    pub fn delete_batch<T: Component>(&mut self, world: &mut World) -> usize {
        let targets: Vec<_> = self.iter::<Entity>(world).collect();
        targets
            .into_iter()
            .filter(|&id| world.entity_mut(id).is_some_and(|mut entity| entity.delete::<T>()))
            .count()
    }

    /// Inserts `T::default()` wherever `T` is absent in the initial matches.
    ///
    /// Returns the number of insertions. Existing values and their change
    /// tracking are left alone.
    ///
    /// # Panics
    ///
    /// In debug builds, panics if there are matches but `T` was not declared
    /// in a sealed world.
    pub fn add_batch<T: Component + Default>(&mut self, world: &mut World) -> usize {
        let targets: Vec<_> = self.iter::<Entity>(world).collect();
        if targets.is_empty() {
            return 0;
        }
        let Some(component) = world.resolve_component::<T>("query::add_batch") else {
            return 0;
        };
        let mut count = 0;
        for entity in targets {
            if world.is_alive_exclusive(entity)
                && !world.has_known_id(entity.local_index() as usize, component)
            {
                world.set_known_id(entity, component, T::default());
                count += 1;
            }
        }
        count
    }

    /// Sets a clone of `value` on each initial match and counts the writes.
    ///
    /// Uses the same insertion, replacement, hooks, and tracking as setting
    /// a value on one entity. A panic leaves completed writes in place.
    ///
    /// # Panics
    ///
    /// In debug builds, panics if there are matches but `T` was not declared
    /// in a sealed world.
    pub fn set_batch<T: Component + Clone>(&mut self, world: &mut World, value: T) -> usize {
        let targets: Vec<_> = self.iter::<Entity>(world).collect();
        if targets.is_empty() {
            return 0;
        }
        let Some(component) = world.resolve_component::<T>("query::set_batch") else {
            return 0;
        };
        let mut count = 0;
        for entity in targets {
            if world.is_alive_exclusive(entity) {
                world.set_known_id(entity, component, value.clone());
                count += 1;
            }
        }
        count
    }

    /// Iterates read-only query data `Q` over entities matching `F`.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::iter_mut`] instead.
    pub fn iter<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w World) -> QueryIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(Q::READ_ONLY, "Query::iter requires read-only query data; use iter_mut");
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        QueryIter::new_read(world, state, filter_state, chunks)
    }

    /// Iterates mutable (or mixed) query data `Q` over entities matching `F`.
    pub fn iter_mut<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w mut World) -> QueryIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        QueryIter::new_mut(world, state, filter_state, chunks)
    }

    /// Iterates contiguous read-only component runs `(RunMeta, Q::Run)` over entities matching `F`.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::dense_mut`] instead.
    pub fn dense<'a, 'w, Q: RunData + 'w>(&'a mut self, world: &'w World) -> DenseIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(Q::READ_ONLY, "Query::dense requires read-only query data; use dense_mut");
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        DenseIter::new_read(world, state, filter_state, chunks)
    }

    /// Iterates contiguous mutable component runs `(RunMeta, Q::Run)` over entities matching `F`.
    pub fn dense_mut<'a, 'w, Q: RunData + 'w>(&'a mut self, world: &'w mut World) -> DenseIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        DenseIter::new_mut(world, state, filter_state, chunks)
    }

    /// Iterates matching 64-slot blocks with read-only access.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::blocks_mut`] instead.
    pub fn blocks<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w World) -> BlockIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(Q::READ_ONLY, "Query::blocks requires read-only query data; use blocks_mut");
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        BlockIter::new_read(world, state, filter_state, chunks)
    }

    /// Iterates matching 64-slot blocks with mutable access.
    pub fn blocks_mut<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w mut World) -> BlockIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        BlockIter::new_mut(world, state, filter_state, chunks)
    }

    /// Returns a parallel read-only per-entity handle over entities matching `F`.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::par_iter_mut`] instead.
    pub fn par_iter<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w World) -> ParQueryIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(
            Q::READ_ONLY,
            "Query::par_iter requires read-only query data; use par_iter_mut"
        );
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        ParQueryIter::new(world, state, filter_state, chunks)
    }

    /// Returns a parallel mutable per-entity handle over entities matching `F`.
    pub fn par_iter_mut<'a, 'w, Q: QueryData + 'w>(
        &'a mut self,
        world: &'w mut World,
    ) -> ParQueryIterMut<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        ParQueryIterMut::new(world, state, filter_state, chunks)
    }

    /// Returns a parallel read-only dense-run handle over entities matching `F`.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::par_dense_mut`] instead.
    pub fn par_dense<'a, 'w, Q: RunData + 'w>(&'a mut self, world: &'w World) -> ParDenseIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(
            Q::READ_ONLY,
            "Query::par_dense requires read-only query data; use par_dense_mut"
        );
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        ParDenseIter::new(world, state, filter_state, chunks)
    }

    /// Returns a parallel mutable dense-run handle over entities matching `F`.
    pub fn par_dense_mut<'a, 'w, Q: RunData + 'w>(
        &'a mut self,
        world: &'w mut World,
    ) -> ParDenseIterMut<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        ParDenseIterMut::new(world, state, filter_state, chunks)
    }

    /// Returns a parallel read-only block handle over entities matching `F`.
    ///
    /// # Panics
    ///
    /// Panics if `Q` requests mutable access; use [`Query::par_blocks_mut`] instead.
    pub fn par_blocks<'a, 'w, Q: QueryData + 'w>(&'a mut self, world: &'w World) -> ParBlockIter<'a, 'w, Q, F>
    where
        F: 'w,
    {
        assert!(
            Q::READ_ONLY,
            "Query::par_blocks requires read-only query data; use par_blocks_mut"
        );
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, false);
        ParBlockIter::new(world, state, filter_state, chunks)
    }

    /// Returns a parallel mutable block handle over entities matching `F`.
    pub fn par_blocks_mut<'a, 'w, Q: QueryData + 'w>(
        &'a mut self,
        world: &'w mut World,
    ) -> ParBlockIterMut<'a, 'w, Q, F>
    where
        F: 'w,
    {
        let (state, filter_state, chunks) = self.prepare_data::<Q>(world, true);
        ParBlockIterMut::new(world, state, filter_state, chunks)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Component, Entity, Query, World, WorldId, query};

    struct A(i32);
    struct B(i32);
    impl Component for A {}
    impl Component for B {}

    #[test]
    #[should_panic(expected = "different world instance")]
    fn stale_state_rejects_a_recycled_world_id() {
        let _acquisition = crate::world_id::lock_world_id_acquisition();
        let id = WorldId::from_raw(254);
        let old = World::with_id(id).expect("id 254 is free");
        let mut q = Query::<()>::new();
        q.update(&old);
        drop(old);

        // `with_id` frees the id on drop; the new world gets a fresh instance id.
        let new = World::with_id(id).expect("id 254 is free again");
        let _ = q.iter::<Entity>(&new);
    }

    #[test]
    #[should_panic(expected = "query access conflict")]
    fn cached_plan_still_rejects_conflicting_mut_after_read() {
        let mut world = World::builder().types::<A>().build();
        world.spawn((A(1),));

        let mut q = query::<()>();
        let count = q.iter::<(&A, &A)>(&world).count();
        assert_eq!(count, 1);

        let _ = q.iter_mut::<(&mut A, &A)>(&mut world);
    }

    #[test]
    #[should_panic(expected = "query access conflict")]
    fn cached_plan_still_rejects_duplicate_mut_after_read() {
        let mut world = World::builder().types::<A>().build();
        world.spawn((A(1),));

        let mut q = query::<()>();
        let count = q.iter::<(&A, &A)>(&world).count();
        assert_eq!(count, 1);

        let _ = q.iter_mut::<(&mut A, &mut A)>(&mut world);
    }

    #[test]
    fn cached_plan_allows_switching_valid_mut_shapes() {
        let mut world = World::builder().types::<(A, B)>().build();
        let e = world.spawn_id((A(1), B(2)));

        let mut q = query::<()>();
        for (a, b) in q.iter_mut::<(&mut A, &B)>(&mut world) {
            a.0 += b.0;
        }
        for (a, b) in q.iter_mut::<(&A, &mut B)>(&mut world) {
            b.0 += a.0;
        }

        let r = world.entity(e).expect("live entity");
        assert_eq!(r.read::<A>().0, 3);
        assert_eq!(r.read::<B>().0, 5);
    }
}
