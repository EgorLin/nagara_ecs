use crate::bundle::BundleFusedTarget;
use crate::storage::{
    ColumnEntry, SLOTS_PER_BLOCK, chunk_index, segment_index, segment_index_in_chunk,
    slot_index_in_segment,
};
use crate::world::World;
use crate::world::hooks::HookKind;
use crate::world::structural::{EntityMut, EntityRef};
use crate::{Bundle, ClusterId, ComponentId, Entity, EntityIndexExhausted, EntityType, EntityTypeId};

use super::layout::{bit_mask, present_mask_words, word_index};

/// Storage and slot counters returned by [`World::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStats {
    /// Slots in assigned segments.
    pub assigned_slots: usize,
    /// Slots retired at generation `u32::MAX` in assigned segments.
    pub retired_slots: usize,
    /// Free slots in assigned segments across all clusters and types.
    pub free_slots: usize,
    /// Slots in allocated chunks that belong to no assigned segment.
    pub unassigned_slots: usize,
    /// Allocated 256-slot pages across all component columns.
    pub allocated_pages: usize,
    /// Number of allocated 4096-slot chunks.
    pub allocated_chunks: usize,
}

impl World {
    /// Number of live entities.
    pub fn len(&self) -> usize {
        self.allocator().len()
    }

    /// Returns `true` when there are no live entities.
    pub fn is_empty(&self) -> bool {
        self.allocator().is_empty()
    }

    /// Index-space capacity: allocated chunks times 4096.
    pub fn capacity(&self) -> usize {
        self.allocator().capacity()
    }

    /// Returns a snapshot of slot, page, and chunk allocation counters.
    pub fn stats(&self) -> WorldStats {
        WorldStats {
            assigned_slots: self.assigned_slot_count(),
            retired_slots: self.retired_slot_count(),
            free_slots: self.free_slot_count(),
            unassigned_slots: self.unassigned_slot_count(),
            allocated_pages: self.allocated_page_count(),
            allocated_chunks: self.allocated_chunk_count(),
        }
    }

    /// Slots in assigned segments.
    pub(crate) fn assigned_slot_count(&self) -> usize {
        self.allocator().assigned_slot_count(&self.entity_dir)
    }

    /// Slots retired at generation `u32::MAX` in assigned segments.
    pub(crate) fn retired_slot_count(&self) -> usize {
        self.allocator().retired_slot_count(&self.entity_dir)
    }

    /// Free slots in assigned segments across all clusters and types.
    pub(crate) fn free_slot_count(&self) -> usize {
        self.allocator().free_slot_count(&self.entity_dir)
    }

    /// Slots in allocated chunks that belong to no assigned segment.
    pub(crate) fn unassigned_slot_count(&self) -> usize {
        self.allocator().unassigned_slot_count(&self.entity_dir)
    }

    /// Allocated 256-slot pages across all component columns.
    pub(crate) fn allocated_page_count(&self) -> usize {
        self.component_columns
            .iter()
            .filter_map(OnceLock::get)
            .map(|column| column.allocated_page_count())
            .sum()
    }

    /// Number of allocated 4096-slot chunks.
    pub(crate) fn allocated_chunk_count(&self) -> usize {
        self.entity_dir.allocated_chunk_count()
    }

    /// Returns `Some(entity)` if `entity` is currently alive in this world.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resolve(&self, entity: Entity) -> Option<Entity> {
        self.is_alive(entity).then_some(entity)
    }

    /// Borrows a live entity immutably for single-entity reads.
    pub fn entity(&self, entity: Entity) -> Option<EntityRef<'_>> {
        self.is_alive(entity).then(|| EntityRef::new(self, entity))
    }

    /// Borrows a live entity mutably for immediate component and structural edits.
    pub fn entity_mut(&mut self, entity: Entity) -> Option<EntityMut<'_>> {
        self.is_alive_exclusive(entity)
            .then(|| EntityMut::new(self, entity))
    }

    /// Spawns a new entity with `bundle` and returns a mutable handle to it.
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> EntityMut<'_> {
        let id = self.spawn_id(bundle);
        self.entity_mut(id)
            .expect("spawned entity was despawned during add hooks")
    }

    /// Spawns a new entity with `bundle` in cluster `0` and returns its identity.
    pub fn spawn_id<B: Bundle>(&mut self, bundle: B) -> Entity {
        self.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, bundle)
    }

    /// Tries to spawn a new entity with `bundle`, returning an error on exhaustion.
    pub fn try_spawn_id<B: Bundle>(&mut self, bundle: B) -> Result<Entity, EntityIndexExhausted> {
        self.try_spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, bundle)
    }

    /// Spawns a new entity with `bundle` in `cluster` using entity type `T`.
    pub fn spawn_id_in<T: EntityType, B: Bundle>(
        &mut self,
        cluster: ClusterId,
        bundle: B,
    ) -> Entity {
        self.try_spawn_id_in::<T, B>(cluster, bundle)
            .expect("entity index space exhausted")
    }

    /// Tries to spawn a new entity with `bundle` in `cluster` using entity type `T`.
    pub fn try_spawn_id_in<T: EntityType, B: Bundle>(
        &mut self,
        cluster: ClusterId,
        bundle: B,
    ) -> Result<Entity, EntityIndexExhausted> {
        self.flush_deferred_reuse();
        let entity_type = self.entity_types.resolve::<T>();
        let (local_index, generation) = self
            .entities
            .try_allocate_slot(&self.entity_dir, cluster, entity_type)
            .ok_or(EntityIndexExhausted)?;
        let entity = Entity::new(self.world_id, local_index, generation);

        self.entity_types.register::<T>();
        let collecting = self.collect_spawn_hooks;
        self.collect_spawn_hooks |= self.hooks_active();
        bundle.spawn_fused(BundleFusedTarget::new(self, entity));
        if !collecting {
            self.flush_spawn_hooks();
        }

        Ok(entity)
    }

    /// Spawns a new entity with `bundle` in `cluster` and explicit `entity_type`.
    pub fn spawn_id_in_type<B: Bundle>(
        &mut self,
        cluster: ClusterId,
        entity_type: EntityTypeId,
        bundle: B,
    ) -> Entity {
        self.try_spawn_id_in_type(cluster, entity_type, bundle)
            .expect("entity index space exhausted")
    }

    /// Tries to spawn a new entity with `bundle` in `cluster` and explicit `entity_type`.
    pub fn try_spawn_id_in_type<B: Bundle>(
        &mut self,
        cluster: ClusterId,
        entity_type: EntityTypeId,
        bundle: B,
    ) -> Result<Entity, EntityIndexExhausted> {
        self.flush_deferred_reuse();
        let ((local_index, generation), shape_changed) = {
            let allocated = self
                .entities
                .try_allocate_slot(&self.entity_dir, cluster, entity_type)
                .ok_or(EntityIndexExhausted)?;
            (allocated, self.entities.take_shape_changed())
        };
        if shape_changed {
            self.structural_revision = self.structural_revision.wrapping_add(1);
        }
        let entity = Entity::new(self.world_id, local_index, generation);
        let hooks = self.hooks_active();
        if hooks {
            let collecting = self.collect_spawn_hooks;
            self.collect_spawn_hooks = true;
            bundle.spawn_fused(BundleFusedTarget::new(self, entity));
            if !collecting {
                self.flush_spawn_hooks();
            }
        } else {
            bundle.spawn_fused(BundleFusedTarget::new(self, entity));
        }
        Ok(entity)
    }

    /// Despawns a live entity; dead, stale or foreign ids return `false`.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        self.despawn_internal(entity)
    }

    pub(crate) fn can_despawn_blocks(&self) -> bool {
        !self.hooks_active()
            && !self.tracking.is_active()
            && !self.component_registry.has_drop_components()
            && present_mask_words(self.component_registry.len()) == Some(self.entities.mask_words())
    }

    pub(crate) fn despawn_block(&mut self, base_slot: usize, mut targets: u64) -> usize {
        debug_assert!(self.can_despawn_blocks());
        debug_assert_eq!(base_slot % SLOTS_PER_BLOCK, 0);
        let chunk_index = chunk_index(base_slot);
        let segment_in_chunk = segment_index_in_chunk(base_slot);
        let Some(chunk) = self.entity_dir.chunk(chunk_index) else {
            return 0;
        };
        let Some(segment) = self.entity_dir.segment_ref(chunk_index, segment_in_chunk) else {
            return 0;
        };
        let offset = slot_index_in_segment(base_slot);
        targets &= segment.alive_word(word_index(offset));
        if targets == 0 {
            return 0;
        }

        let prune = self.entities.mask_words() > 1;
        let masks = self.entities.present_mask_words_mut(base_slot);
        for (word_index, word) in masks.iter_mut().enumerate() {
            let mut candidates = *word;
            while candidates != 0 {
                let bit = candidates.trailing_zeros() as usize;
                candidates &= candidates - 1;
                let id = word_index * 64 + bit;
                let Some(column) = self.component_columns.get_mut(id).and_then(OnceLock::get_mut)
                else {
                    continue;
                };
                let cleared = column.as_column_mut().clear_block_no_drop(base_slot, targets);
                self.structural_revision =
                    self.structural_revision.wrapping_add(u64::from(cleared.shape_changed));
                if prune && cleared.block_emptied {
                    *word &= !(1 << bit);
                }
            }
        }

        let count = targets.count_ones() as usize;
        let segment_index = segment_index(base_slot);
        while targets != 0 {
            let bit = targets.trailing_zeros() as usize;
            targets &= targets - 1;
            self.entities.release_slot_in(
                chunk, segment, segment_index, segment_in_chunk, offset + bit, false,
            );
        }
        let _ = self.entities.take_shape_changed();
        count
    }

    fn despawn_internal(&mut self, entity: Entity) -> bool {
        if entity.world_id() != self.world_id {
            return false;
        }
        let slot_index = entity.local_index() as usize;
        let chunk_idx = chunk_index(slot_index);
        let segment_in_chunk = segment_index_in_chunk(slot_index);
        let offset = slot_index_in_segment(slot_index);

        let Some(chunk) = self.entity_dir.chunk(chunk_idx) else {
            return false;
        };
        let Some(segment) = chunk.segments.get(segment_in_chunk).and_then(|cell| cell.get()).map(Box::as_ref) else {
            return false;
        };
        let alive = segment.alive_word(word_index(offset));
        if (alive & bit_mask(offset)) == 0
            || segment.generations()[offset].load(std::sync::atomic::Ordering::Relaxed)
                != entity.generation()
        {
            return false;
        }

        if self.tracking.is_active_mut() {
            self.tracking.exclusive().clear_slot(slot_index);
        }
        let seg_idx = segment_index(slot_index);
        self.entities
            .release_slot_in(chunk, segment, seg_idx, segment_in_chunk, offset, false);
        let _ = self.entities.take_shape_changed();

        if !self.hooks_active() {
            clear_entity_columns_no_hooks(
                &mut self.component_columns,
                &mut self.entities,
                &mut self.structural_revision,
                self.component_registry.len(),
                slot_index,
                self.component_registry.has_drop_components(),
            );
        } else {
            let cleared = clear_entity_columns_with_hooks(
                &mut self.component_columns,
                &mut self.entities,
                &mut self.structural_revision,
                self.component_registry.len(),
                slot_index,
                self.component_registry.has_drop_components(),
            );
            for id in cleared {
                self.fire_hook(id, entity, HookKind::Remove);
            }
        }
        true
    }

    pub(crate) fn clear_deferred_columns(&mut self) {
        let slots = self.entities.blocked_free_slots(&self.entity_dir);
        for slot_index in slots {
            self.clear_slot_changes_mut(slot_index as usize);
            clear_entity_columns_no_hooks(
                &mut self.component_columns,
                &mut self.entities,
                &mut self.structural_revision,
                self.component_registry.len(),
                slot_index as usize,
                self.component_registry.has_drop_components(),
            );
        }
    }

    /// Returns `true` when `entity` belongs to this world and is currently alive.
    #[inline]
    pub fn is_alive(&self, entity: Entity) -> bool {
        entity.world_id() == self.world_id
            && self.entity_dir.is_alive(entity.local_index(), entity.generation())
    }

    #[inline]
    pub(crate) fn is_alive_exclusive(&self, entity: Entity) -> bool {
        entity.world_id() == self.world_id
            && self
                .entity_dir
                .is_alive_relaxed(entity.local_index(), entity.generation())
    }

    #[cfg(test)]
    pub(super) fn set_generation(&mut self, entity: Entity, generation: u32) {
        self.entities
            .set_generation(&self.entity_dir, entity.local_index(), generation);
    }
}

use std::sync::OnceLock;

struct MaskGuard<'a> {
    component_columns: &'a mut [OnceLock<ColumnEntry>],
    revision: &'a mut u64,
    slot_index: usize,
    bits: u64,
}

impl Drop for MaskGuard<'_> {
    fn drop(&mut self) {
        while self.bits != 0 {
            let id = self.bits.trailing_zeros() as usize;
            self.bits &= self.bits - 1;
            if let Some(column) = self.component_columns.get_mut(id).and_then(OnceLock::get_mut)
                && column.clear_slot(self.slot_index)
            {
                *self.revision = self.revision.wrapping_add(1);
            }
        }
    }
}

#[cold]
#[inline(never)]
fn clear_entity_columns_word0_guarded(
    component_columns: &mut [OnceLock<ColumnEntry>],
    revision: &mut u64,
    slot_index: usize,
    bits: u64,
) {
    let mut guard = MaskGuard {
        component_columns,
        revision,
        slot_index,
        bits,
    };
    while guard.bits != 0 {
        let id = guard.bits.trailing_zeros() as usize;
        guard.bits &= guard.bits - 1;
        let Some(column) = guard.component_columns.get_mut(id).and_then(OnceLock::get_mut) else {
            continue;
        };
        if column.clear_slot(slot_index) {
            *guard.revision = guard.revision.wrapping_add(1);
        }
    }
    std::mem::forget(guard);
}

struct RemainingColumns<'a> {
    columns: &'a mut [OnceLock<ColumnEntry>],
    revision: &'a mut u64,
    slot: usize,
    next: usize,
}

impl RemainingColumns<'_> {
    fn clear(&mut self, id: usize, mask_bit: Option<(&mut u64, u64)>) {
        self.next = id;
        if let Some(column) = self.columns.get_mut(id).and_then(OnceLock::get_mut) {
            if let Some((word, bit)) = mask_bit {
                let cleared = column.clear_shortlisted_slot(self.slot);
                if cleared.block_emptied {
                    *word &= !bit;
                }
                if cleared.shape_changed {
                    *self.revision = self.revision.wrapping_add(1);
                }
            } else if column.clear_slot(self.slot) {
                *self.revision = self.revision.wrapping_add(1);
            }
        }
        self.next = id + 1;
    }
}

impl Drop for RemainingColumns<'_> {
    fn drop(&mut self) {
        // The slot is already released. Invalidate cached shape on unwind,
        // including a transition whose payload panicked before reporting it.
        *self.revision = self.revision.wrapping_add(1);
        for cell in &mut self.columns[self.next..] {
            if let Some(column) = cell.get_mut()
                && column.clear_slot(self.slot)
            {
                *self.revision = self.revision.wrapping_add(1);
            }
        }
    }
}

#[cold]
#[inline(never)]
fn clear_remaining_guarded<const HOOKS: bool>(
    columns: &mut [OnceLock<ColumnEntry>],
    revision: &mut u64,
    slot: usize,
    masks: Option<&mut [u64]>,
) -> Vec<ComponentId> {
    let mut guard = RemainingColumns { columns, revision, slot, next: 0 };
    let mut cleared = Vec::new();
    fn visit<const HOOKS: bool>(
        guard: &mut RemainingColumns<'_>,
        cleared: &mut Vec<ComponentId>,
        id: usize,
        mask_bit: Option<(&mut u64, u64)>,
    ) {
        if HOOKS
            && guard.columns.get(id).and_then(OnceLock::get).is_some_and(|column| {
                column.presence().has_relaxed(guard.slot)
            })
        {
            cleared.push(ComponentId::from_index(id));
        }
        guard.clear(id, mask_bit);
    }
    if let Some(masks) = masks {
        for (word_index, word) in masks.iter_mut().enumerate() {
            let mut bits = *word;
            while bits != 0 {
                let bit_index = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                visit::<HOOKS>(
                    &mut guard,
                    &mut cleared,
                    word_index * 64 + bit_index,
                    Some((&mut *word, 1 << bit_index)),
                );
            }
        }
    } else {
        let len = guard.columns.len();
        for id in 0..len {
            visit::<HOOKS>(&mut guard, &mut cleared, id, None);
        }
    }
    std::mem::forget(guard);
    cleared
}

#[cfg(debug_assertions)]
fn debug_assert_present_mask(
    component_columns: &[OnceLock<ColumnEntry>],
    entities: &super::EntityAllocator,
    slot_index: usize,
) {
    for (id, column) in component_columns.iter().enumerate() {
        let Some(column) = column.get() else {
            continue;
        };
        if column.presence().has(slot_index) {
            debug_assert!(
                entities.present_mask_bit(slot_index, id),
                "present-component mask missing component id {id} at slot {slot_index}"
            );
        }
    }
}

#[inline]
fn clear_entity_columns_no_hooks(
    component_columns: &mut [OnceLock<ColumnEntry>],
    entities: &mut super::EntityAllocator,
    revision: &mut u64,
    registered_type_count: usize,
    slot_index: usize,
    has_drop_components: bool,
) {
    let mask_words = present_mask_words(registered_type_count);
    let used_mask = mask_words.is_some_and(|words| words > 0 && entities.mask_words() == words);

    if has_drop_components && !(used_mask && mask_words == Some(1)) {
        #[cfg(debug_assertions)]
        if used_mask {
            debug_assert_present_mask(component_columns, entities, slot_index);
        }
        let masks = used_mask.then(|| entities.present_mask_words_mut(slot_index));
        clear_remaining_guarded::<false>(component_columns, revision, slot_index, masks);
        return;
    }

    if used_mask {
        #[cfg(debug_assertions)]
        debug_assert_present_mask(component_columns, entities, slot_index);

        if mask_words == Some(1) {
            let mut bits = entities.present_mask_word0(slot_index);
            if has_drop_components {
                clear_entity_columns_word0_guarded(component_columns, revision, slot_index, bits);
            } else {
                while bits != 0 {
                    let id = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let Some(column) = component_columns.get_mut(id).and_then(OnceLock::get_mut)
                    else {
                        continue;
                    };
                    if column.clear_slot(slot_index) {
                        *revision = revision.wrapping_add(1);
                    }
                }
            }
        } else {
            for (word_index, word) in entities
                .present_mask_words_mut(slot_index)
                .iter_mut()
                .enumerate()
            {
                let mut bits = *word;
                while bits != 0 {
                    let bit_index = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let id = word_index * 64 + bit_index;
                    let Some(column) = component_columns.get_mut(id).and_then(OnceLock::get_mut)
                    else {
                        continue;
                    };
                    let cleared = column.clear_shortlisted_slot(slot_index);
                    if cleared.shape_changed {
                        *revision = revision.wrapping_add(1);
                    }
                    if cleared.block_emptied {
                        *word &= !(1u64 << bit_index);
                    }
                }
            }
        }
    } else {
        for column in component_columns.iter_mut() {
            let Some(column) = column.get_mut() else {
                continue;
            };
            if column.clear_slot(slot_index) {
                *revision = revision.wrapping_add(1);
            }
        }
    }
}

#[cold]
#[inline(never)]
fn clear_entity_columns_with_hooks(
    component_columns: &mut [OnceLock<ColumnEntry>],
    entities: &mut super::EntityAllocator,
    revision: &mut u64,
    registered_type_count: usize,
    slot_index: usize,
    has_drop_components: bool,
) -> Vec<ComponentId> {
    let mut cleared = Vec::new();
    let mask_words = present_mask_words(registered_type_count);
    let used_mask = mask_words.is_some_and(|words| words > 0 && entities.mask_words() == words);

    if has_drop_components && !(used_mask && mask_words == Some(1)) {
        #[cfg(debug_assertions)]
        if used_mask {
            debug_assert_present_mask(component_columns, entities, slot_index);
        }
        let masks = used_mask.then(|| entities.present_mask_words_mut(slot_index));
        return clear_remaining_guarded::<true>(component_columns, revision, slot_index, masks);
    }

    if used_mask {
        #[cfg(debug_assertions)]
        debug_assert_present_mask(component_columns, entities, slot_index);

        if mask_words == Some(1) {
            let mut bits = entities.present_mask_word0(slot_index);
            if has_drop_components {
                let mut guard = MaskGuard {
                    component_columns,
                    revision,
                    slot_index,
                    bits,
                };
                while guard.bits != 0 {
                    let id = guard.bits.trailing_zeros() as usize;
                    guard.bits &= guard.bits - 1;
                    let Some(column) =
                        guard.component_columns.get_mut(id).and_then(OnceLock::get_mut)
                    else {
                        continue;
                    };
                    if column.presence().has_relaxed(slot_index) {
                        cleared.push(ComponentId::from_index(id));
                    }
                    if column.clear_slot(slot_index) {
                        *guard.revision = guard.revision.wrapping_add(1);
                    }
                }
                std::mem::forget(guard);
            } else {
                while bits != 0 {
                    let id = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let Some(column) = component_columns.get_mut(id).and_then(OnceLock::get_mut)
                    else {
                        continue;
                    };
                    if column.presence().has_relaxed(slot_index) {
                        cleared.push(ComponentId::from_index(id));
                    }
                    if column.clear_slot(slot_index) {
                        *revision = revision.wrapping_add(1);
                    }
                }
            }
        } else {
            for (word_index, word) in entities.present_mask_words_for(slot_index).enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let bit_index = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let id = word_index * 64 + bit_index;
                    let Some(column) = component_columns.get_mut(id).and_then(OnceLock::get_mut)
                    else {
                        continue;
                    };
                    if column.presence().has_relaxed(slot_index) {
                        cleared.push(ComponentId::from_index(id));
                    }
                    if column.clear_slot(slot_index) {
                        *revision = revision.wrapping_add(1);
                    }
                }
            }
        }
    } else {
        for (id, column) in component_columns.iter_mut().enumerate() {
            let Some(column) = column.get_mut() else {
                continue;
            };
            if column.presence().has_relaxed(slot_index) {
                cleared.push(ComponentId::from_index(id));
            }
            if column.clear_slot(slot_index) {
                *revision = revision.wrapping_add(1);
            }
        }
    }
    cleared
}
