use std::any::{Any as StdAny, TypeId};
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::placement::{EntityType, EntityTypeRegistry};
use crate::registry::TypeIdHasher;
use crate::storage::{ColumnEntry, SLOTS_PER_CHUNK};
use crate::tracking::{ChangeWindow, WorldTracking};
use crate::world_id::release_world_id;
use crate::registry::Registry;
use crate::{ClusterId, Component, ComponentId, EntityTypeId, WorldId};
use entities::{EntityAllocator, EntityDirectory};

mod batch;
mod builder;
mod components;
mod entities;
mod hooks;
mod query;
mod resources;
pub(crate) mod structural;
mod tags;
mod tick;
mod tracking;

pub use builder::{ComponentSet, TagSet, WorldBuilder};
pub use hooks::{ComponentHook, ComponentHooks, HookContext};
pub use structural::{Entities, EntityMut, EntityRef};
use hooks::HookEvent;
pub use query::{
    Added, And, Any, BlockItems, BlockIter, BlockView, Changed, Deleted, DenseIter, FilterList,
    Nothing, Or, ParBlockIter, ParBlockIterMut, ParDenseIter, ParDenseIterMut, ParQueryIter,
    ParQueryIterMut, Query, QueryData, QueryFilter, QueryIter, RunData, RunMeta, Unchanged, With,
    Without, query,
};
pub use tick::Tick;
pub use entities::WorldStats;

static NEXT_WORLD_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn acquire_world_instance_id() -> u64 {
    NEXT_WORLD_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Entity index space and cluster configuration for a `World`.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct WorldConfig {
    /// Index space in slots; a multiple of 4096, at least 4096.
    pub entity_capacity: usize,
    /// Number of pre-registered clusters; cluster 0 always exists.
    pub base_clusters: usize,
}

impl Default for WorldConfig {
    fn default() -> Self {
        WorldConfig {
            entity_capacity: 4096,
            base_clusters: 1,
        }
    }
}

impl WorldConfig {
    fn validate(self) {
        assert!(
            self.entity_capacity >= SLOTS_PER_CHUNK,
            "WorldConfig.entity_capacity must be at least {SLOTS_PER_CHUNK}"
        );
        assert!(
            self.entity_capacity % SLOTS_PER_CHUNK == 0,
            "WorldConfig.entity_capacity must be a multiple of {SLOTS_PER_CHUNK}"
        );
        assert!(
            self.entity_capacity <= 1usize << crate::entity::LOCAL_BITS,
            "WorldConfig.entity_capacity exceeds the 24-bit index space"
        );
        assert!(
            self.base_clusters >= 1,
            "WorldConfig.base_clusters must be at least 1"
        );
        assert!(
            self.base_clusters <= u16::MAX as usize + 1,
            "WorldConfig.base_clusters exceeds the u16 cluster id space"
        );
    }
}

/// Simulation storage and runtime services; component access is entity-centric.
///
/// Scalar World component writers are not public:
///
/// ```compile_fail
/// use nagara_ecs::{Component, World};
/// struct Value;
/// impl Component for Value {}
/// let mut world = World::builder().types::<Value>().build();
/// let id = world.spawn_id(());
/// world.set(id, Value);
/// ```
///
/// Scalar World component readers are not public either:
///
/// ```compile_fail
/// use nagara_ecs::{Component, World};
/// struct Value;
/// impl Component for Value {}
/// let mut world = World::builder().types::<Value>().build();
/// let id = world.spawn_id((Value,));
/// let _ = world.get::<Value>(id);
/// ```
pub struct World {
    world_id: WorldId,
    instance_id: u64,
    sealed: bool,
    structural_revision: u64,
    tick: Tick,
    tracking: WorldTracking,
    change_scopes: Vec<ChangeWindow>,
    entity_loan_active: bool,
    entity_dir: EntityDirectory,
    entities: EntityAllocator,
    component_registry: Registry,
    entity_types: EntityTypeRegistry,
    component_columns: Vec<OnceLock<ColumnEntry>>,
    bundle_ids: BundleIdCache,
    resources_by_type: HashMap<TypeId, Box<dyn StdAny + Send + Sync>>,
    component_hooks: Vec<Option<ComponentHooks>>,
    hook_count: usize,
    hook_events: std::collections::VecDeque<HookEvent>,
    pending_spawn_hooks: Vec<HookEvent>,
    collect_spawn_hooks: bool,
}

/// Inline + fast-hashed cache of resolved component ids per bundle type.
///
/// `ComponentId`s are dense and append-only for a world's registry, so the
/// cache never has to be invalidated as columns grow. `None` records a bundle
/// that cannot use the known-absent path, either because it repeats a component
/// type or because a sealed world does not declare one of its types.
///
/// Most spawn loops create one bundle type repeatedly; `last_*` serves that hit
/// with a single `TypeId` comparison and zero hashing or pointer chasing.
const INLINE_BUNDLE_CAP: usize = 16;

struct BundleIdCache {
    last_type: Option<TypeId>,
    last_valid: bool,
    last_ids: [ComponentId; INLINE_BUNDLE_CAP],
    entries: HashMap<TypeId, CachedBundleIds, BuildHasherDefault<TypeIdHasher>>,
}

impl Default for BundleIdCache {
    fn default() -> Self {
        BundleIdCache {
            last_type: None,
            last_valid: false,
            last_ids: [ComponentId::from_index(0); INLINE_BUNDLE_CAP],
            entries: HashMap::default(),
        }
    }
}

impl BundleIdCache {
    #[inline]
    fn remember<const N: usize>(&mut self, bundle_type: TypeId, ids: Option<[ComponentId; N]>) {
        if N <= INLINE_BUNDLE_CAP {
            self.last_type = Some(bundle_type);
            if let Some(ids) = ids {
                self.last_valid = true;
                self.last_ids[..N].copy_from_slice(&ids);
            } else {
                self.last_valid = false;
            }
        }
    }
}

struct CachedBundleIds {
    ids: Option<Box<[ComponentId]>>,
}

impl World {
    /// Returns the world's identifier.
    #[inline]
    pub fn id(&self) -> WorldId {
        self.world_id
    }

    /// Unique per world instance, including instances that reuse a `WorldId`.
    #[inline]
    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    /// Monotonic structural change counter for prepared query plans.
    #[inline]
    pub fn structural_revision(&self) -> u64 {
        self.structural_revision
    }

    /// Simulation step index, advanced once by [`World::begin_step`].
    #[inline]
    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// Advances the simulation tick once and flushes any deferred slot reuse.
    pub fn begin_step(&mut self) -> Tick {
        self.flush_deferred_reuse();
        self.tick = self.tick.next();
        self.tracking.begin_step();
        self.tick
    }

    /// Ends the fixed step and commits the change write counter as visible.
    ///
    /// Commit is idempotent. Writes made after this call are stamped with the
    /// same change tick until the next [`World::begin_step`].
    pub fn end_step(&mut self) {
        self.tracking.end_step();
    }

    #[inline]
    pub(crate) fn bump_structural_revision_mut(&mut self, count: u64) {
        if count != 0 {
            self.structural_revision = self.structural_revision.wrapping_add(count);
        }
    }

    pub(crate) fn allocator(&self) -> &EntityAllocator {
        &self.entities
    }

    pub(crate) fn allocator_mut(&mut self) -> &mut EntityAllocator {
        &mut self.entities
    }

    #[inline]
    pub(crate) fn debug_assert_query_idle(&self) {}

    /// Releases slot and segment reuse that was deferred to the end of a query.
    pub(crate) fn flush_deferred_reuse(&mut self) {
        if !self.entities.deferral_active() {
            return;
        }
        self.clear_deferred_columns();
        let dir = &self.entity_dir;
        self.entities.flush_deferred_reuse(dir);
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn registry_probe_count(&self) -> usize {
        self.component_registry.probe_count()
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn reset_registry_probe_count(&self) {
        self.component_registry.reset_probe_count();
    }

    /// Registers a new cluster and returns its handle.
    ///
    /// Cluster `0` is pre-registered by [`WorldConfig::base_clusters`].
    pub fn register_cluster(&mut self) -> ClusterId {
        self.debug_assert_query_idle();
        self.allocator_mut().register_cluster()
    }

    /// Yields every registered cluster in ascending id order.
    pub fn cluster_ids(&self) -> impl Iterator<Item = ClusterId> + '_ {
        self.allocator().cluster_ids().collect::<Vec<_>>().into_iter()
    }

    /// Registers an entity type by its [`EntityType::ID`].
    ///
    /// Registration is idempotent for the same type. A duplicate id from a
    /// different type, or the reserved id `0`, panics.
    pub fn register_entity_type<T: EntityType>(&mut self) -> EntityTypeId {
        self.debug_assert_query_idle();
        self.entity_types.register::<T>()
    }

    /// Returns the dense [`ComponentId`] assigned to `T` at build time, or
    /// `None` if `T` was not declared.
    #[inline]
    pub fn component_id<T: Component>(&self) -> Option<ComponentId> {
        self.component_registry.id::<T>()
    }

    /// Registers a component type and returns its dense id.
    ///
    /// In a sealed builder world, a declared type returns its existing id and
    /// an undeclared type panics with its type name.
    ///
    /// # Panics
    ///
    /// Panics when `T` was not declared at build in a sealed world.
    pub(crate) fn register<T: Component>(&mut self) -> ComponentId {
        self.debug_assert_query_idle();
        if self.sealed {
            if let Some(id) = self.component_registry.id::<T>() {
                return id;
            }
            panic!(
                "register: component type {} was not declared at build",
                std::any::type_name::<T>()
            );
        }
        self.register_component_id::<T>()
    }

    /// Test-only world with a reserved id and a sealed, empty type set.
    #[cfg(test)]
    #[doc(hidden)]
    pub(crate) fn with_id(world_id: WorldId) -> Option<Self> {
        crate::world_id::reserve_world_id(world_id).then(|| {
            Self::from_sealed_parts(world_id, WorldConfig::default(), Registry::new())
        })
    }

    fn from_id(world_id: WorldId, config: WorldConfig) -> Self {
        World {
            world_id,
            instance_id: acquire_world_instance_id(),
            sealed: false,
            structural_revision: 0,
            tick: Tick::ZERO,
            tracking: WorldTracking::default(),
            change_scopes: Vec::new(),
            entity_loan_active: false,
            entity_dir: EntityDirectory::new(),
            entities: EntityAllocator::new(config.entity_capacity, config.base_clusters),
            component_registry: Registry::new(),
            entity_types: EntityTypeRegistry::new(),
            component_columns: Vec::new(),
            bundle_ids: BundleIdCache::default(),
            resources_by_type: HashMap::new(),
            component_hooks: Vec::new(),
            hook_count: 0,
            hook_events: std::collections::VecDeque::new(),
            pending_spawn_hooks: Vec::new(),
            collect_spawn_hooks: false,
        }
    }

    fn from_sealed_parts(world_id: WorldId, config: WorldConfig, registry: Registry) -> Self {
        let declared_type_count = registry.len();
        let mut world = Self::from_id(world_id, config);
        world.component_registry = registry;
        world.component_columns = Vec::new();
        world
            .component_columns
            .resize_with(declared_type_count, OnceLock::new);
        world
            .allocator_mut()
            .ensure_present_mask_capacity(declared_type_count);
        world.sealed = true;
        world
    }
}

impl Drop for World {
    fn drop(&mut self) {
        release_world_id(self.world_id);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::storage::{BlockPresence, Column};
    use crate::{Component, WorldId};

    #[derive(Debug, PartialEq)]
    struct Position(f32);

    impl Component for Position {}

    fn world() -> World {
        World::builder().build()
    }

    fn position_world() -> World {
        World::builder().types::<Position>().build()
    }

    struct ClearCountingColumn {
        presence: BlockPresence,
        clear_count: Arc<AtomicUsize>,
    }

    impl Column for ClearCountingColumn {
        fn clear_slot(&mut self, _slot: usize) -> bool {
            self.clear_count.fetch_add(1, Ordering::SeqCst);
            false
        }

        fn presence(&self) -> &BlockPresence {
            &self.presence
        }

        fn allocated_page_count(&self) -> usize {
            0
        }
    }

    #[test]
    fn despawn_clears_every_registered_column_once() {
        let mut world = world();
        let entity = world.spawn_id(());
        let clear_count = Arc::new(AtomicUsize::new(0));

        for _ in 0..3 {
            world.component_columns.push(OnceLock::from(ColumnEntry::new(
                ClearCountingColumn {
                    presence: BlockPresence::new(),
                    clear_count: clear_count.clone(),
                },
            )));
        }

        assert!(world.despawn(entity));
        assert_eq!(clear_count.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn world_instance_ids_are_unique_per_instance() {
        let a = world();
        let b = world();
        assert_ne!(a.instance_id(), b.instance_id());
    }

    #[test]
    fn world_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<World>();
    }

    #[test]
    fn live_worlds_with_the_same_local_and_generation_are_distinct() {
        let mut a = world();
        let mut b = world();
        let ea = a.spawn_id(());
        let eb = b.spawn_id(());

        assert_eq!(ea.local_index(), eb.local_index());
        assert_eq!(ea.generation(), eb.generation());
        assert_ne!(ea.world_id(), eb.world_id());
        assert_ne!(ea, eb);
    }

    #[test]
    fn foreign_world_handles_are_rejected() {
        let mut owner = position_world();
        let mut other = position_world();
        let e = owner.spawn_id(());
        owner.set(e, Position(5.0));

        assert!(!other.is_alive(e));
        assert!(other.get::<Position>(e).is_none());
        assert!(other.get_mut::<Position>(e).is_none());
        assert!(other.remove::<Position>(e).is_none());
        assert_eq!(other.resolve(e), None);
        assert!(!other.despawn(e));

        assert!(owner.is_alive(e));
        assert_eq!(owner.get::<Position>(e).map(|p| p.0), Some(5.0));
        assert_eq!(owner.resolve(e), Some(e));
    }

    #[test]
    fn with_id_reserves_a_specific_id_once() {
        let id = WorldId::from_raw(255);
        let world = World::with_id(id).expect("id 255 is free");
        assert_eq!(world.id(), id);
        assert!(World::with_id(id).is_none());
        drop(world);
    }

    #[test]
    fn with_id_rejects_an_id_held_by_a_live_world() {
        let live = world();
        assert!(
            World::with_id(live.id()).is_none(),
            "a live world's id must not be reservable a second time"
        );
        drop(live);
    }
}
