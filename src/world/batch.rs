use crate::bundle::{BundleBatchTarget, BundleFusedTarget};
use crate::storage::ColumnData;
use crate::registry::StorageKind;
use crate::{
    Bundle, ClusterId, Component, ComponentId, Entity, EntityIndexExhausted, EntityType,
    EntityTypeId,
};

use super::components::column_mut;
use super::hooks::HookKind;
use super::World;

const INSERT_CHUNK: usize = 512;
const SPAWN_CHUNK: usize = 512;

impl World {
    /// Spawns one entity per bundle in cluster `0` and the default type.
    ///
    /// The result is in input order. Panics on index exhaustion, matching
    /// [`World::spawn_id`] for the same sequence.
    pub fn spawn_batch<B: Bundle>(
        &mut self,
        bundles: impl IntoIterator<Item = B>,
    ) -> Vec<Entity> {
        self.spawn_batch_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, bundles)
    }

    /// Spawns one entity per bundle in a cluster using a registered entity
    /// type.
    pub fn spawn_batch_in<T: EntityType, B: Bundle>(
        &mut self,
        cluster: ClusterId,
        bundles: impl IntoIterator<Item = B>,
    ) -> Vec<Entity> {
        let entity_type = self.register_entity_type::<T>();
        self.spawn_batch_in_type(cluster, entity_type, bundles)
    }

    /// Spawns one entity per bundle in a cluster with an explicit entity-type
    /// handle.
    pub fn spawn_batch_in_type<B: Bundle>(
        &mut self,
        cluster: ClusterId,
        entity_type: EntityTypeId,
        bundles: impl IntoIterator<Item = B>,
    ) -> Vec<Entity> {
        self.flush_deferred_reuse();
        let mut bundles = bundles.into_iter();
        let (lower, upper) = bundles.size_hint();
        let mut entities: Vec<Entity> = Vec::with_capacity(upper.unwrap_or(lower));
        let mut chunk: Vec<B> = Vec::with_capacity(SPAWN_CHUNK);
        let mut slots: Vec<(u32, u32)> = Vec::with_capacity(SPAWN_CHUNK);
        let outer_collecting = self.collect_spawn_hooks;

        loop {
            chunk.clear();
            chunk.extend(bundles.by_ref().take(SPAWN_CHUNK));
            if chunk.is_empty() {
                break;
            }

            slots.clear();
            let requested = chunk.len();
            let transitions = self.entities.try_allocate_slot_run(
                &self.entity_dir,
                cluster,
                entity_type,
                &mut slots,
                requested,
            );
            if transitions > 0 {
                self.bump_structural_revision_mut(transitions);
            }

            let start = entities.len();
            entities.extend(slots.iter().map(|&(local_index, generation)| {
                Entity::new(self.world_id, local_index, generation)
            }));
            let spawned = &entities[start..];
            chunk.truncate(spawned.len());
            if spawned.is_empty() {
                panic!("entity index space exhausted: {:?}", EntityIndexExhausted);
            }

            self.collect_spawn_hooks = true;
            match B::spawn_batch_fused(BundleBatchTarget::new(self, spawned), &mut chunk) {
                Some(shape_changes) => {
                    if shape_changes > 0 {
                        self.bump_structural_revision_mut(shape_changes);
                    }
                }
                None => {
                    debug_assert_eq!(chunk.len(), spawned.len(), "batch bundle count");
                    for (&entity, bundle) in spawned.iter().zip(chunk.drain(..)) {
                        bundle.spawn_fused(BundleFusedTarget::new(self, entity));
                    }
                }
            }
            if !outer_collecting {
                self.flush_spawn_hooks();
            }

            if spawned.len() < requested {
                panic!("entity index space exhausted: {:?}", EntityIndexExhausted);
            }
        }

        entities
    }

    /// Despawns every entity and returns the number that were alive.
    pub fn despawn_batch(&mut self, entities: impl IntoIterator<Item = Entity>) -> usize {
        let mut despawned = 0;
        for entity in entities {
            if self.despawn(entity) {
                despawned += 1;
            }
        }
        despawned
    }

    /// Sets components in input order and returns the previous values.
    ///
    /// Matching [`EntityMut::set`](crate::EntityMut::set): a dead entity panics;
    /// a foreign entity debug-panics and yields `None` in release.
    pub fn set_batch<T: Component>(
        &mut self,
        items: impl IntoIterator<Item = (Entity, T)>,
    ) -> Vec<Option<T>> {
        self.flush_deferred_reuse();
        self.debug_assert_query_idle();
        if let Some(id) = self.batch_tag_id::<T>() {
            return self.set_batch_tag(id, items);
        }
        if self.sealed && self.component_registry.id::<T>().is_none() {
            #[cfg(debug_assertions)]
            panic!(
                "set_batch: component type {} was not declared at build",
                std::any::type_name::<T>()
            );
            #[cfg(not(debug_assertions))]
            return items.into_iter().map(|_| None).collect();
        }
        let items = items.into_iter();
        let (lower, upper) = items.size_hint();
        let mut previous = Vec::with_capacity(upper.unwrap_or(lower));
        let mut hook_events: Vec<(Entity, bool)> = Vec::new();
        let mut resolved_component: Option<ComponentId> = None;
        let mut registry_grew = false;

        {
            let mut pending: Vec<(usize, T)> = Vec::with_capacity(INSERT_CHUNK);
            let mut pending_slots: Vec<usize> = Vec::new();
            let mut pending_entities: Vec<Entity> = Vec::new();

            let world_id = self.world_id;
            let component_hooks = &self.component_hooks;
            let entity_dir = &self.entity_dir;
            let entity_allocator = &mut self.entities;
            let registry = &mut self.component_registry;
            let columns = &mut self.component_columns;
            let tracking = &mut self.tracking;
            let revision = &mut self.structural_revision;

            let mut column: Option<&mut ColumnData<T>> = None;
            let mut resolved_id: Option<usize> = None;
            let mut track_hooks = false;
            let mut track_added = false;
            let mut track_changed = false;

            macro_rules! flush {
                () => {
                    if !pending.is_empty() {
                        let column = column.as_mut().expect("set batch column resolved");
                        let id = resolved_id.expect("set batch component id resolved");
                        entity_allocator
                            .set_present_run(id, pending.iter().map(|(slot, _)| *slot));
                        let start = previous.len();
                        let changes = column.set_run(pending.drain(..), &mut previous);
                        if changes > 0 {
                            *revision = revision.wrapping_add(changes);
                        }
                        if track_added || track_changed {
                            let component = resolved_component.expect("set batch component id");
                            for (offset, &slot) in pending_slots.iter().enumerate() {
                                let was_present = previous[start + offset].is_some();
                                if !was_present && track_added {
                                    tracking.mark(
                                        component,
                                        slot,
                                        crate::tracking::ChangeBand::Added,
                                    );
                                }
                                if track_changed {
                                    tracking.mark(
                                        component,
                                        slot,
                                        crate::tracking::ChangeBand::Changed,
                                    );
                                }
                            }
                            pending_slots.clear();
                        }
                        if track_hooks {
                            for (local, &entity) in pending_entities.iter().enumerate() {
                                hook_events.push((entity, previous[start + local].is_some()));
                            }
                        }
                        pending_entities.clear();
                    }
                };
            }

            for (entity, value) in items {
                if entity.world_id() != world_id {
                    flush!();
                    debug_assert!(false, "set: entity belongs to another world");
                    previous.push(None);
                    continue;
                }
                if !entity_dir.is_alive(entity.local_index(), entity.generation()) {
                    flush!();
                    panic!("set: entity is not alive");
                }

                if column.is_none() {
                    let id = registry.id::<T>().unwrap_or_else(|| {
                        let id = registry.register::<T>();
                        registry_grew = true;
                        entity_allocator.ensure_present_mask_capacity(registry.len());
                        id
                    });
                    resolved_id = Some(id.index());
                    resolved_component = Some(id);
                    let mask = registry.meta(id).tracked;
                    track_added = mask.contains(crate::TrackMask::ADDED);
                    track_changed = mask.contains(crate::TrackMask::CHANGED);
                    track_hooks = component_hooks
                        .get(id.index())
                        .and_then(|hooks| *hooks)
                        .is_some_and(|hooks| !hooks.is_empty());
                    column = Some(column_mut::<T>(columns, id.index()));
                }
                let slot = entity.local_index() as usize;
                pending.push((slot, value));
                if track_added || track_changed {
                    pending_slots.push(slot);
                }
                if track_hooks {
                    pending_entities.push(entity);
                }
                if pending.len() == INSERT_CHUNK {
                    flush!();
                }
            }
            flush!();
        }

        let _ = registry_grew;

        if let Some(id) = resolved_component {
            for (entity, replace) in hook_events {
                self.fire_hook(
                    id,
                    entity,
                    if replace {
                        HookKind::Replace
                    } else {
                        HookKind::Add
                    },
                );
            }
        }

        previous
    }

    /// Removes a component from every entity and returns the removed values in
    /// input order.
    ///
    /// Stale or component-less entities yield `None`, matching
    /// [`EntityMut::delete`](crate::EntityMut::delete) for the same sequence.
    pub fn delete_batch<T: Component>(
        &mut self,
        entities: impl IntoIterator<Item = Entity>,
    ) -> Vec<Option<T>> {
        entities
            .into_iter()
            .map(|entity| self.remove::<T>(entity))
            .collect()
    }

    /// Returns the id when `T` was registered as a tag.
    ///
    /// An unregistered type stays on the generic path, which registers it as
    /// an ordinary component; tags are explicit-registration only.
    fn batch_tag_id<T: Component>(&self) -> Option<ComponentId> {
        let id = self.component_registry.id::<T>()?;
        (self.component_registry.meta(id).storage == StorageKind::Tag).then_some(id)
    }

    /// Presence-only `set_batch` for a registered tag.
    fn set_batch_tag<T: Component>(
        &mut self,
        id: ComponentId,
        items: impl IntoIterator<Item = (Entity, T)>,
    ) -> Vec<Option<T>> {
        let items = items.into_iter();
        let (lower, upper) = items.size_hint();
        let mut previous = Vec::with_capacity(upper.unwrap_or(lower));
        let world_id = self.world_id;
        let hook = self.hook(id, HookKind::Add);
        let mut added = Vec::new();

        for (entity, _value) in items {
            if entity.world_id() != world_id {
                debug_assert!(false, "set: entity belongs to another world");
                previous.push(None);
                continue;
            }
            if !self
                .entity_dir
                .is_alive(entity.local_index(), entity.generation())
            {
                panic!("set: entity is not alive");
            }
            let (changed, shape_changed) =
                self.write_tag_presence(id, entity.local_index() as usize, true);
            if shape_changed {
                self.bump_structural_revision_mut(1);
            }
            if changed && hook.is_some() {
                added.push(entity);
            }
            previous.push(None);
        }

        if let Some(hook) = hook {
            for entity in added {
                self.emit_hook(hook, entity);
            }
        }
        previous
    }
}
