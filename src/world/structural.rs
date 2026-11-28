use std::marker::PhantomData;
use std::ptr::NonNull;

use crate::storage::{BLOCKS_PER_CHUNK, BLOCKS_PER_SEGMENT, SLOTS_PER_BLOCK};
use crate::world::World;
use crate::world::entities::Segment;
use crate::{Bundle, Component, Entity, QueryFilter};

/// Read-only handle to one live entity obtained from [`World::entity`].
#[derive(Clone, Copy)]
pub struct EntityRef<'w> {
    world: &'w World,
    id: Entity,
}

impl<'w> EntityRef<'w> {
    #[inline]
    pub(crate) fn new(world: &'w World, id: Entity) -> Self {
        Self { world, id }
    }

    /// Returns this entity's world-tagged generational identity.
    #[inline]
    pub fn id(&self) -> Entity {
        self.id
    }

    /// Returns whether the entity currently has component or tag `T`.
    #[inline]
    pub fn has<T: Component>(&self) -> bool {
        let Some(id) = self.world.declared_id::<T>("entity::has") else {
            return false;
        };
        self.world.has_known_id(self.id.local_index() as usize, id)
    }

    /// Returns a reference to payload `T`, or `None` if absent.
    #[inline]
    pub fn get<T: Component>(&self) -> Option<&'w T> {
        let id = self.world.declared_id::<T>("entity::get")?;
        self.world
            .read_known_id::<T>(self.id.local_index() as usize, id)
    }

    /// Borrows a present payload `T`. Panics if absent.
    #[inline]
    pub fn read<T: Component>(&self) -> &'w T {
        self.get::<T>().expect("entity payload is missing")
    }
}

/// Exclusive mutable handle to one live entity.
///
/// Obtained from [`World::spawn`], [`World::entity_mut`], or
/// [`Query::entities`](crate::Query::entities). Supports immediate component
/// edits, nested read-only [`EntityMut::world`] queries, child spawning, and
/// [`EntityMut::despawn`].
///
/// ```compile_fail,E0499
/// use nagara_ecs::{Component, World};
/// struct Value(i32);
/// impl Component for Value {}
/// let mut world = World::builder().types::<Value>().build();
/// let mut entity = world.spawn((Value(1),));
/// let held = entity.write::<Value>();
/// entity.despawn();
/// held.0 += 1;
/// ```
pub struct EntityMut<'w> {
    world: NonNull<World>,
    id: Entity,
    alive: bool,
    from_iter: bool,
    _marker: PhantomData<&'w mut World>,
}

impl Drop for EntityMut<'_> {
    #[inline]
    fn drop(&mut self) {
        if self.from_iter {
            // SAFETY: `self.world` is valid for `'w` and this handle owns the
            // active iterator loan until drop.
            unsafe {
                self.world.as_mut().entity_loan_active = false;
            }
        }
    }
}

impl<'w> EntityMut<'w> {
    #[inline]
    pub(crate) fn new(world: &'w mut World, id: Entity) -> Self {
        Self {
            world: NonNull::from(world),
            id,
            alive: true,
            from_iter: false,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn from_iter(world: *mut World, id: Entity) -> Self {
        // SAFETY: `world` is non-null, exclusively borrowed for `'w`, and no
        // other `EntityMut` loan is active.
        unsafe {
            debug_assert!(!(*world).entity_loan_active);
            (*world).entity_loan_active = true;
        }
        Self {
            world: NonNull::new(world).expect("world pointer is non-null"),
            id,
            alive: true,
            from_iter: true,
            _marker: PhantomData,
        }
    }

    #[inline(always)]
    fn world_ref(&self) -> &World {
        // SAFETY: `self.world` is uniquely borrowed by `self` for `'w`.
        unsafe { self.world.as_ref() }
    }

    #[inline(always)]
    fn world_mut(&mut self) -> &mut World {
        // SAFETY: `self.world` is uniquely borrowed by `self` for `'w`.
        unsafe { self.world.as_mut() }
    }

    /// Returns this entity's world-tagged generational identity.
    #[inline]
    pub fn id(&self) -> Entity {
        self.id
    }

    /// Returns `true` if this handle still points to a live entity.
    #[inline]
    pub fn is_alive(&self) -> bool {
        debug_assert_eq!(self.alive, self.world_ref().is_alive_exclusive(self.id));
        self.alive
    }

    /// Shared view of the owning [`World`] for nested read-only queries or
    /// reading resources while iterating entities.
    #[inline]
    pub fn world(&self) -> &World {
        self.world_ref()
    }

    /// Returns whether the live entity currently has component or tag `T`.
    #[inline]
    pub fn has<T: Component>(&self) -> bool {
        if !self.is_alive() {
            return false;
        }
        let world = self.world_ref();
        let Some(id) = world.declared_id::<T>("entity_mut::has") else {
            return false;
        };
        world.has_known_id(self.id.local_index() as usize, id)
    }

    /// Returns a reference to payload `T`, or `None` if absent.
    #[inline]
    pub fn get<T: Component>(&self) -> Option<&T> {
        if !self.is_alive() {
            return None;
        }
        let world = self.world_ref();
        let id = world.declared_id::<T>("entity_mut::get")?;
        world.read_known_id::<T>(self.id.local_index() as usize, id)
    }

    /// Mutably borrows payload `T` and marks its change bit when tracked,
    /// returning `None` if absent.
    #[inline]
    pub fn get_mut<T: Component>(&mut self) -> Option<&mut T> {
        if !self.is_alive() {
            return None;
        }
        let id = self.world_ref().declared_id::<T>("entity_mut::get_mut")?;
        let slot = self.id.local_index() as usize;
        self.world_mut().get_mut_known_id::<T>(slot, id)
    }

    /// Mutably borrows payload `T` without marking change tracking, returning
    /// `None` if absent.
    #[inline]
    pub fn get_mut_untracked<T: Component>(&mut self) -> Option<&mut T> {
        if !self.is_alive() {
            return None;
        }
        let id = self.world_ref().declared_id::<T>("entity_mut::get_mut_untracked")?;
        let slot = self.id.local_index() as usize;
        self.world_mut().get_ref_known_id::<T>(slot, id)
    }

    /// Borrows a present payload `T` immutably. Panics if absent.
    #[inline]
    pub fn read<T: Component>(&self) -> &T {
        self.get::<T>().expect("entity payload is missing")
    }

    /// Mutably borrows a present payload `T` and marks its change bit when
    /// tracked. Panics if absent.
    #[inline]
    pub fn write<T: Component>(&mut self) -> &mut T {
        assert!(self.is_alive(), "entity is not alive");
        self.get_mut::<T>().expect("entity payload is missing")
    }

    /// Mutably borrows a present payload `T` without marking change tracking.
    /// Panics if absent.
    #[inline]
    pub fn write_untracked<T: Component>(&mut self) -> &mut T {
        assert!(self.is_alive(), "entity is not alive");
        self.get_mut_untracked::<T>().expect("entity payload is missing")
    }

    /// Sets component or tag `T` on the entity immediately and runs its hook.
    #[inline]
    pub fn set<T: Component>(&mut self, value: T) -> &mut Self {
        assert!(self.is_alive(), "entity is not alive");
        let entity = self.id;
        let world = self.world_mut();
        let Some(id) = world.resolve_component::<T>("entity_mut::set") else {
            return self;
        };
        world.set_known_id(entity, id, value);
        if world.hooks_active() && !world.is_alive_exclusive(entity) {
            self.alive = false;
        }
        self
    }

    /// Inserts `T::default()` if absent, then returns tracked mutable access.
    #[inline]
    pub fn add<T: Component + Default>(&mut self) -> &mut T {
        if !self.has::<T>() {
            self.set(T::default());
        }
        self.write::<T>()
    }

    /// Removes component or tag `T`, returning whether it was present.
    #[inline]
    pub fn delete<T: Component>(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        let id_entity = self.id;
        let world = self.world_mut();
        let Some(id) = world.component_registry.id::<T>() else {
            return false;
        };
        let removed = world.remove_known_id::<T>(id_entity, id);
        if removed && world.hooks_active() && !world.is_alive_exclusive(id_entity) {
            self.alive = false;
        }
        removed
    }

    /// Adds tag `T` to this entity and returns `&mut Self` for chaining.
    ///
    /// Unlike [`EntityMut::set`], this works even for uninhabited marker tags
    /// (such as `enum Frozen {}`).
    #[inline]
    pub fn set_tag<T: crate::Tag>(&mut self) -> &mut Self {
        assert!(self.is_alive(), "entity is not alive");
        let id_entity = self.id;
        let world = self.world_mut();
        world.set_tag::<T>(id_entity);
        if world.hooks_active() && !world.is_alive_exclusive(id_entity) {
            self.alive = false;
        }
        self
    }

    /// Toggles tag `T`: adds it when absent, removes it when present.
    ///
    /// Returns `true` when the tag was added and `false` when it was removed
    /// (or when the entity is no longer alive).
    #[inline]
    pub fn toggle_tag<T: crate::Tag>(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        let id_entity = self.id;
        let world = self.world_mut();
        let added = world.toggle_tag::<T>(id_entity);
        if world.hooks_active() && !world.is_alive_exclusive(id_entity) {
            self.alive = false;
        }
        added
    }

    /// Conditionally sets (`present == true`) or removes tag `T`.
    #[inline]
    pub fn apply_tag<T: crate::Tag>(&mut self, present: bool) {
        if !self.is_alive() {
            return;
        }
        let id_entity = self.id;
        let world = self.world_mut();
        world.apply_tag::<T>(id_entity, present);
        if world.hooks_active() && !world.is_alive_exclusive(id_entity) {
            self.alive = false;
        }
    }

    /// Despawns this entity immediately.
    #[inline]
    pub fn despawn(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        self.alive = false;
        let id = self.id;
        self.world_mut().despawn(id)
    }

    /// Spawns a new entity into the world and returns its identity.
    ///
    /// When called during [`Query::entities`](crate::Query::entities), the
    /// newborn entity is birth-fenced out of the active traversal.
    #[inline]
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> Entity {
        let was_alive = self.alive;
        let self_id = self.id;
        let world = self.world_mut();
        let child = world.spawn_id(bundle);
        if was_alive && world.hooks_active() && !world.is_alive_exclusive(self_id) {
            self.alive = false;
        }
        child
    }
}

/// Exclusive structural iterator over live entities matching filter `F`.
///
/// Birth-fenced at entry so entities spawned during the loop are not visited.
/// Performs zero heap allocations.
pub struct Entities<'a, 'w, F: QueryFilter> {
    world: *mut World,
    filter_state: &'a F::State,
    last_birth: u64,
    end_block: usize,
    next_block: usize,
    pending: u64,
    pending_revision: u64,
    current_segment: *const Segment,
    current_chunk: usize,
    current_seg_in_chunk: usize,
    current_word: usize,
    current_slot_base: usize,
    cached_chunk: usize,
    cached_chunk_mask: u64,
    _marker: PhantomData<(&'w mut World, &'a F)>,
}

impl<'a, 'w, F: QueryFilter> Entities<'a, 'w, F> {
    #[inline]
    pub(crate) fn new(world: &'w mut World, filter_state: &'a F::State) -> Self {
        let last_birth = world.entity_dir.last_birth();
        let end_block = world.entity_dir.allocated_chunk_count() * BLOCKS_PER_CHUNK;
        let pending_revision = world.structural_revision();
        Self {
            world: world as *mut World,
            filter_state,
            last_birth,
            end_block,
            next_block: 0,
            pending: 0,
            pending_revision,
            current_segment: std::ptr::null(),
            current_chunk: 0,
            current_seg_in_chunk: 0,
            current_word: 0,
            current_slot_base: 0,
            cached_chunk: usize::MAX,
            cached_chunk_mask: 0,
            _marker: PhantomData,
        }
    }

    #[inline(never)]
    fn next_live_block(&mut self) -> Option<u64> {
        // SAFETY: `self.world` is exclusively borrowed for `'w`, and no `EntityMut`
        // is alive when advancing to the next block.
        let world = unsafe { &*self.world };
        let current_rev = world.structural_revision();
        if current_rev != self.pending_revision {
            self.cached_chunk = usize::MAX;
            self.pending_revision = current_rev;
        }
        while self.next_block < self.end_block {
            let chunk_index = self.next_block / BLOCKS_PER_CHUNK;
            let first = self.next_block % BLOCKS_PER_CHUNK;
            let candidate_chunks = if chunk_index == self.cached_chunk {
                self.cached_chunk_mask
            } else {
                let mask = world.entity_dir.chunk_alive_not_empty(chunk_index)
                    & F::chunk_mask(self.filter_state, world, chunk_index);
                self.cached_chunk = chunk_index;
                self.cached_chunk_mask = mask;
                mask
            };
            let remaining = candidate_chunks >> first;
            if remaining == 0 {
                self.next_block = (chunk_index + 1) * BLOCKS_PER_CHUNK;
                continue;
            }
            let block_in_chunk = first + remaining.trailing_zeros() as usize;
            let seg_in_chunk = block_in_chunk / BLOCKS_PER_SEGMENT;
            let Some(segment) = world.entity_dir.segment_ref(chunk_index, seg_in_chunk) else {
                self.next_block = chunk_index * BLOCKS_PER_CHUNK + block_in_chunk + 1;
                continue;
            };
            let block_in_seg = block_in_chunk % BLOCKS_PER_SEGMENT;
            let filter_fetch = F::fetch(self.filter_state, world, chunk_index, seg_in_chunk);
            let alive = segment.alive_word(block_in_seg) & F::block_mask(&filter_fetch, block_in_seg);
            if alive != 0 {
                let block = chunk_index * BLOCKS_PER_CHUNK + block_in_chunk;
                self.next_block = block + 1;
                self.current_segment = segment as *const Segment;
                self.current_chunk = chunk_index;
                self.current_seg_in_chunk = seg_in_chunk;
                self.current_word = block_in_seg;
                self.current_slot_base = block * SLOTS_PER_BLOCK;
                return Some(alive);
            }
            self.next_block = chunk_index * BLOCKS_PER_CHUNK + block_in_chunk + 1;
        }
        None
    }
}

impl<'a, 'w, F: QueryFilter> Iterator for Entities<'a, 'w, F> {
    type Item = EntityMut<'w>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        // SAFETY: Check `entity_loan_active` via raw pointer BEFORE creating any
        // `&World` or `&mut World` reference so a live `EntityMut` cannot alias.
        unsafe {
            assert!(
                !(*self.world).entity_loan_active,
                "cannot hold multiple EntityMut handles from Query::entities at once"
            );
        }
        // SAFETY: No `EntityMut` is alive, so `self.world` is unaliased for this step.
        let world = unsafe { &*self.world };
        loop {
            if self.pending == 0 {
                self.pending = self.next_live_block()?;
            }

            // SAFETY: `self.current_segment` was set by `next_live_block` and points to
            // a `Segment` in `World::entity_dir` that remains at a stable heap address.
            let segment = unsafe { &*self.current_segment };
            let word = self.current_word;
            let current_rev = world.structural_revision();
            if current_rev != self.pending_revision {
                self.cached_chunk = usize::MAX;
                let filter_fetch = F::fetch(
                    self.filter_state,
                    world,
                    self.current_chunk,
                    self.current_seg_in_chunk,
                );
                self.pending &= segment.alive_word(word) & F::block_mask(&filter_fetch, word);
                self.pending_revision = current_rev;
            } else {
                self.pending &= segment.alive_word(word);
            }
            while self.pending != 0 {
                let bit = self.pending.trailing_zeros() as usize;
                self.pending &= self.pending - 1;
                let offset = word * SLOTS_PER_BLOCK + bit;
                if segment.birth_at(offset) > self.last_birth {
                    continue;
                }
                let generation = segment.generation_at(offset);
                let id = Entity::new_unchecked(
                    world.id(),
                    (self.current_slot_base + bit) as u32,
                    generation,
                );
                return Some(EntityMut::from_iter(self.world, id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Component, ComponentHooks, HookContext, World};

    struct Parent;
    struct Child;
    impl Component for Parent {}
    impl Component for Child {}

    #[test]
    fn entity_mut_set_hook_despawning_self_marks_handle_dead() {
        fn despawn_self(ctx: &mut HookContext<'_>) {
            ctx.despawn();
        }

        let mut world = World::builder().types::<(Parent, Child)>().build();
        world.register_hooks::<Child>(ComponentHooks::new().on_add(despawn_self));

        let mut parent = world.spawn((Parent,));
        assert!(parent.is_alive());
        parent.set(Child);
        assert!(!parent.is_alive());
        let child = parent.spawn((Parent,));
        drop(parent);
        assert!(world.is_alive(child));
    }
}
