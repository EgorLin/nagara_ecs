use std::any::TypeId;
use std::sync::OnceLock;

use crate::storage::{ColumnData, ColumnEntry, TagColumn};
use crate::registry::StorageKind;
use crate::{Component, ComponentId, Entity};

use super::hooks::HookKind;
use super::{CachedBundleIds, INLINE_BUNDLE_CAP, World};

impl World {
    #[inline]
    pub(crate) fn set<T: Component>(&mut self, entity: Entity, value: T) -> Option<T> {
        self.debug_assert_query_idle();
        if entity.world_id() != self.world_id {
            debug_assert!(false, "set: entity belongs to another world");
            return None;
        }
        assert!(self.is_alive(entity), "set: entity is not alive");

        let known_id = self.component_registry.id::<T>();
        let known_type = known_id.is_some();
        let id = match known_id {
            Some(id) => id,
            None if self.sealed => {
                debug_assert!(
                    false,
                    "set: component type {} was not declared at build",
                    std::any::type_name::<T>()
                );
                return None;
            }
            None => self.register_component_id::<T>(),
        };

        let slot = entity.local_index() as usize;
        if std::mem::size_of::<T>() == 0
            && self.component_registry.meta(id).storage == StorageKind::Tag
        {
            let missing_column = self
                .component_columns
                .get(id.index())
                .is_none_or(|column| column.get().is_none());
            let (changed, presence_shape) = self.write_tag_presence(id, slot, true);
            if !known_type || missing_column || presence_shape {
                self.bump_structural_revision_mut(1);
            }
            if changed && self.hooks_active() {
                self.fire_hook(id, entity, HookKind::Add);
            }
            return None;
        }

        let (replaced, presence_shape, created_column) = {
            let (column, created) = self.mut_column_with_created::<T>(id);
            let (replaced, shape) = column.set_returning_shape(slot, value);
            (replaced, shape, created)
        };
        let was_present = replaced.is_some();
        if !was_present {
            self.allocator_mut().set_present_component(slot, id.index());
        }
        if !known_type || created_column || presence_shape {
            self.bump_structural_revision_mut(1);
        }
        self.mark_value_write(id, slot, was_present);
        if self.hooks_active() {
            self.fire_hook(
                id,
                entity,
                if was_present {
                    HookKind::Replace
                } else {
                    HookKind::Add
                },
            );
        }
        replaced
    }

    pub(crate) fn register_component_id<T: Component>(&mut self) -> ComponentId {
        let id = self.component_registry.register::<T>();
        let count = self.component_registry.len();
        self.allocator_mut().ensure_present_mask_capacity(count);
        id
    }

    /// Resolves a component id for `operation`, registering it on first use in
    /// a lazy world.
    ///
    /// A sealed world only accepts a declared type: an undeclared type panics in
    /// debug builds with its type name and resolves to `None` in release.
    pub(crate) fn resolve_component<T: Component>(
        &mut self,
        operation: &str,
    ) -> Option<ComponentId> {
        if let Some(id) = self.component_registry.id::<T>() {
            return Some(id);
        }
        if self.sealed {
            debug_assert!(
                false,
                "{operation}: component type {} was not declared at build",
                std::any::type_name::<T>()
            );
            return None;
        }
        Some(self.register_component_id::<T>())
    }

    /// Returns the id of a declared component, rejecting an undeclared type in
    /// a sealed world.
    pub(crate) fn declared_id<T: Component>(&self, operation: &str) -> Option<ComponentId> {
        let id = self.component_registry.id::<T>();
        if id.is_none() && self.sealed {
            debug_assert!(
                false,
                "{operation}: component type {} was not declared at build",
                std::any::type_name::<T>()
            );
        }
        id
    }

    /// Returns the cached component ids for a bundle type, resolving and
    /// registering them on first sight.
    ///
    /// `None` means the bundle cannot use the known-absent path: it repeats a
    /// component type, or a sealed world does not declare a type. The caller
    /// falls back to the ordinary set loop.
    #[inline]
    pub(crate) fn cached_bundle_ids<const N: usize>(
        &mut self,
        bundle_type: TypeId,
        resolve: impl FnOnce(&mut World) -> Option<[ComponentId; N]>,
    ) -> Option<[ComponentId; N]> {
        if N <= INLINE_BUNDLE_CAP && self.bundle_ids.last_type == Some(bundle_type) {
            return self
                .bundle_ids
                .last_valid
                .then(|| std::array::from_fn(|index| self.bundle_ids.last_ids[index]));
        }
        if let Some(cached) = self.bundle_ids.entries.get(&bundle_type) {
            let ids = cached
                .ids
                .as_deref()
                .map(|ids| std::array::from_fn(|index| ids[index]));
            self.bundle_ids.remember(bundle_type, ids);
            return ids;
        }

        let ids = resolve(self)
            .filter(|ids| (0..N).all(|index| (0..index).all(|earlier| ids[index] != ids[earlier])));
        self.bundle_ids.entries.insert(
            bundle_type,
            CachedBundleIds {
                ids: ids.map(Into::into),
            },
        );
        self.bundle_ids.remember(bundle_type, ids);
        ids
    }

    #[inline]
    pub(crate) fn set_present_components(&mut self, slot: usize, ids: &[ComponentId]) {
        self.allocator_mut().set_present_components(slot, ids);
    }

    /// Writes a component value into a slot known to have no presence bit,
    /// leaving the entity's present-component mask to a batched caller update.
    ///
    /// Returns 1 when the write changed the column shape (the column was
    /// created or a block/segment transitioned), matching the revision bump a
    /// single [`World::set`] would have made. The value is written before
    /// the presence bit, preserving the `ColumnData::insert_absent` order.
    #[inline]
    pub(crate) fn insert_known_absent_unmasked<T: Component>(
        &mut self,
        id: ComponentId,
        entity: Entity,
        value: T,
    ) -> u64 {
        let slot = entity.local_index() as usize;
        let hook = if self.hooks_active() {
            self.hook(id, HookKind::Add)
        } else {
            None
        };
        if std::mem::size_of::<T>() == 0
            && self.component_registry.meta(id).storage == StorageKind::Tag
        {
            let missing_column = self
                .component_columns
                .get(id.index())
                .is_none_or(|column| column.get().is_none());
            let (changed, presence_shape) = self.write_tag_presence(id, slot, true);
            if changed {
                if let Some(hook) = hook {
                    self.emit_hook(hook, entity);
                }
            }
            return u64::from(missing_column || presence_shape);
        }
        let (column, created_column) = self.mut_column_with_created::<T>(id);
        let presence_shape = column.insert_absent(slot, value);
        self.mark_value_write(id, slot, false);
        if let Some(hook) = hook {
            self.emit_hook(hook, entity);
        }
        u64::from(created_column || presence_shape)
    }

    /// Writes one component value per entity into slots known to be absent.
    ///
    /// The column is resolved once for the whole run. Returns the number of
    /// shape transitions, matching the sum of `insert_known_absent` over the
    /// same writes: a new column's first write opens its first block, which is
    /// already one transition.
    pub(crate) fn insert_known_absent_run<T: Component>(
        &mut self,
        id: ComponentId,
        entities: &[Entity],
        values: Vec<T>,
    ) -> u64 {
        debug_assert_eq!(entities.len(), values.len(), "batch value count");
        if entities.is_empty() {
            return 0;
        }
        let hook = self.hook(id, HookKind::Add);
        let shape_changes = if self.component_registry.meta(id).storage == StorageKind::Tag {
            drop(values);
            let column = tag_column_mut(&mut self.component_columns, id.index());
            let shape_changes = column.set_run(
                entities
                    .iter()
                    .map(|entity| entity.local_index() as usize),
            );
            self.allocator_mut().set_present_run(
                id.index(),
                entities.iter().map(|entity| entity.local_index() as usize),
            );
            shape_changes
        } else {
            let column = self.mut_column::<T>(id);
            let shape_changes = column.insert_absent_run(
                entities.iter().map(|entity| entity.local_index() as usize),
                values,
            );
            self.allocator_mut().set_present_run(
                id.index(),
                entities.iter().map(|entity| entity.local_index() as usize),
            );
            shape_changes
        };
        let mask = self.tracking_mask(id);
        if mask.contains(crate::TrackMask::ADDED) || mask.contains(crate::TrackMask::CHANGED) {
            for &entity in entities {
                self.mark_value_write(id, entity.local_index() as usize, false);
            }
        }
        if let Some(hook) = hook {
            for &entity in entities {
                self.emit_hook(hook, entity);
            }
        }
        shape_changes
    }

    /// Applies one tag presence change and reports `(changed, shape_changed)`.
    ///
    /// A removal never creates an empty column. The entity present mask is
    /// updated when the tag is added.
    pub(crate) fn write_tag_presence(
        &mut self,
        id: ComponentId,
        slot: usize,
        present: bool,
    ) -> (bool, bool) {
        let (changed, shape_changed) = if present {
            let column = tag_column_mut(&mut self.component_columns, id.index());
            let changed = column.set(slot);
            (changed, column.take_shape_changed())
        } else {
            match self
                .component_columns
                .get_mut(id.index())
                .and_then(OnceLock::get_mut)
            {
                Some(column) => {
                    let column = column
                        .downcast_mut::<TagColumn>()
                        .expect("column type mismatch for tag component id");
                    let changed = column.remove(slot);
                    (changed, column.take_shape_changed())
                }
                None => (false, false),
            }
        };
        if present {
            self.allocator_mut().set_present_component(slot, id.index());
        }
        if changed {
            self.mark_change(
                id,
                slot,
                if present {
                    crate::tracking::ChangeBand::Added
                } else {
                    crate::tracking::ChangeBand::Deleted
                },
            );
        }
        (changed, shape_changed)
    }

    pub(crate) fn has<T: Component>(&self, entity: Entity) -> bool {
        if !self.is_alive(entity) {
            return false;
        }
        let Some(id) = self.declared_id::<T>("has") else {
            return false;
        };
        self.has_known_id(entity.local_index() as usize, id)
    }

    #[inline]
    pub(crate) fn has_known_id(&self, slot: usize, id: ComponentId) -> bool {
        let Some(column) = self.component_columns.get(id.index()).and_then(OnceLock::get) else {
            return false;
        };
        column.presence().has_relaxed(slot)
    }

    #[inline]
    pub(crate) fn read_known_id<T: Component>(&self, slot: usize, id: ComponentId) -> Option<&T> {
        let column = self.component_columns.get(id.index())?.get()?;
        column.downcast_ref::<ColumnData<T>>()?.get(slot)
    }

    #[inline]
    pub(crate) fn get_ref_known_id<T: Component>(
        &mut self,
        slot: usize,
        id: ComponentId,
    ) -> Option<&mut T> {
        let column = self.component_columns.get_mut(id.index())?.get_mut()?;
        column.downcast_mut::<ColumnData<T>>()?.get_mut(slot)
    }

    #[inline]
    pub(crate) fn get_mut_known_id<T: Component>(
        &mut self,
        slot: usize,
        id: ComponentId,
    ) -> Option<&mut T> {
        let tracked = self.tracking.is_active()
            && self
                .component_registry
                .meta(id)
                .tracked
                .contains(crate::TrackMask::CHANGED);
        let value = self
            .component_columns
            .get_mut(id.index())?
            .get_mut()?
            .downcast_mut::<ColumnData<T>>()?
            .get_mut(slot)?;
        if tracked {
            self.tracking
                .mark_block(id, slot, crate::tracking::ChangeBand::Changed);
        }
        Some(value)
    }

    /// Inserts or replaces a component on a live entity whose `ComponentId` is
    /// already resolved, using exclusive `&mut World` storage access (no atomics
    /// or locks).
    #[inline]
    pub(crate) fn set_known_id<T: Component>(
        &mut self,
        entity: Entity,
        id: ComponentId,
        value: T,
    ) {
        self.debug_assert_query_idle();
        let slot = entity.local_index() as usize;
        if std::mem::size_of::<T>() == 0
            && self.component_registry.meta(id).storage == StorageKind::Tag
        {
            let missing_column = self
                .component_columns
                .get(id.index())
                .is_none_or(|column| column.get().is_none());
            let (changed, presence_shape) = self.write_tag_presence(id, slot, true);
            if missing_column || presence_shape {
                self.bump_structural_revision_mut(1);
            }
            if changed && self.hooks_active() {
                self.fire_hook(id, entity, HookKind::Add);
            }
            return;
        }

        let (replaced, presence_shape, created_column) = {
            let (column, created) = self.mut_column_with_created::<T>(id);
            let (replaced, shape) = column.set_returning_shape(slot, value);
            (replaced, shape, created)
        };
        let was_present = replaced.is_some();
        if !was_present {
            self.allocator_mut().set_present_component(slot, id.index());
        }
        if created_column || presence_shape {
            self.bump_structural_revision_mut(1);
        }
        self.mark_value_write(id, slot, was_present);
        drop(replaced);
        if self.hooks_active() {
            self.fire_hook(
                id,
                entity,
                if was_present {
                    HookKind::Replace
                } else {
                    HookKind::Add
                },
            );
        }
    }

    /// Removes a component or tag on a live entity whose `ComponentId` is
    /// already resolved, using exclusive `&mut World` storage access.
    #[inline]
    pub(crate) fn remove_known_id<T: Component>(
        &mut self,
        entity: Entity,
        id: ComponentId,
    ) -> bool {
        self.debug_assert_query_idle();
        let slot = entity.local_index() as usize;
        if std::mem::size_of::<T>() == 0
            && self.component_registry.meta(id).storage == StorageKind::Tag
        {
            let (changed, presence_shape) = self.write_tag_presence(id, slot, false);
            if changed && presence_shape {
                self.bump_structural_revision_mut(1);
            }
            if changed && self.hooks_active() {
                self.fire_hook(id, entity, HookKind::Remove);
            }
            return changed;
        }
        let Some(column) = self
            .component_columns
            .get_mut(id.index())
            .and_then(OnceLock::get_mut)
        else {
            return false;
        };
        let Some(data) = column.downcast_mut::<ColumnData<T>>() else {
            return false;
        };
        let (Some(removed), presence_shape) = data.take_returning_shape(slot) else {
            return false;
        };
        if presence_shape {
            self.bump_structural_revision_mut(1);
        }
        self.mark_change(id, slot, crate::tracking::ChangeBand::Deleted);
        drop(removed);
        if self.hooks_active() {
            self.fire_hook(id, entity, HookKind::Remove);
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn get<T: Component>(&self, entity: Entity) -> Option<&T> {
        if !self.is_alive(entity) {
            return None;
        }
        let id = self.declared_id::<T>("get")?;
        let column = self.component_columns.get(id.index())?.get()?;
        column
            .downcast_ref::<ColumnData<T>>()?
            .get(entity.local_index() as usize)
    }

    #[cfg(test)]
    pub(crate) fn get_mut<T: Component>(&mut self, entity: Entity) -> Option<&mut T> {
        if !self.is_alive(entity) {
            return None;
        }
        let id = self.declared_id::<T>("get_mut")?;
        let slot = entity.local_index() as usize;
        let tracked = self
            .component_registry
            .meta(id)
            .tracked
            .contains(crate::TrackMask::CHANGED);
        let value = {
            let column = self.component_columns.get_mut(id.index())?.get_mut()?;
            column
                .downcast_mut::<ColumnData<T>>()?
                .get_mut(slot)
        };
        if value.is_some() && tracked {
            self.tracking
                .mark(id, slot, crate::tracking::ChangeBand::Changed);
        }
        value
    }

    /// Returns a mutable reference to `T` without recording a change mark.
    ///
    /// This is the direct-access escape hatch for a tracked type; it behaves
    /// like [`World::get_mut`] for an untracked type.
    #[cfg(test)]
    pub(crate) fn get_mut_untracked<T: Component>(&mut self, entity: Entity) -> Option<&mut T> {
        if !self.is_alive(entity) {
            return None;
        }
        let id = self.declared_id::<T>("get_mut_untracked")?;
        let column = self.component_columns.get_mut(id.index())?.get_mut()?;
        column
            .downcast_mut::<ColumnData<T>>()?
            .get_mut(entity.local_index() as usize)
    }

    pub(crate) fn remove<T: Component>(&mut self, entity: Entity) -> Option<T> {
        self.debug_assert_query_idle();
        self.remove_internal(entity)
    }

    fn remove_internal<T: Component>(&mut self, entity: Entity) -> Option<T> {
        if !self.is_alive(entity) {
            return None;
        }
        let id = self.declared_id::<T>("remove")?;
        let slot = entity.local_index() as usize;
        if std::mem::size_of::<T>() == 0
            && self.component_registry.meta(id).storage == StorageKind::Tag
        {
            let (changed, presence_shape) = self.write_tag_presence(id, slot, false);
            if changed && presence_shape {
                self.bump_structural_revision_mut(1);
            }
            if changed && self.hooks_active() {
                self.fire_hook(id, entity, HookKind::Remove);
            }
            return None;
        }
        let (removed, presence_shape) = {
            let column = self.component_columns.get_mut(id.index())?.get_mut()?;
            let data = column.downcast_mut::<ColumnData<T>>()?;
            data.take_returning_shape(slot)
        };
        let removed_something = removed.is_some();
        if removed_something && presence_shape {
            self.bump_structural_revision_mut(1);
        }
        if removed_something {
            self.mark_change(id, slot, crate::tracking::ChangeBand::Deleted);
            if self.hooks_active() {
                self.fire_hook(id, entity, HookKind::Remove);
            }
        }
        removed
    }

    #[allow(dead_code)]
    pub(super) fn ref_column<T: Component>(&self) -> Option<&ColumnData<T>> {
        let id = self.declared_id::<T>("ref_column")?;
        let column = self.component_columns.get(id.index())?.get()?;
        column.downcast_ref::<ColumnData<T>>()
    }

    fn mut_column<T: Component>(&mut self, id: ComponentId) -> &mut ColumnData<T> {
        column_mut(&mut self.component_columns, id.index())
    }

    #[inline]
    fn mut_column_with_created<T: Component>(
        &mut self,
        id: ComponentId,
    ) -> (&mut ColumnData<T>, bool) {
        let index = id.index();
        if self.component_columns.len() <= index {
            self.component_columns.resize_with(index + 1, OnceLock::new);
        }
        let cell = &mut self.component_columns[index];
        let created = if cell.get_mut().is_none() {
            let _ = cell.set(ColumnEntry::new(ColumnData::<T>::new()));
            true
        } else {
            false
        };
        let column = cell.get_mut().unwrap();
        let data = column
            .downcast_mut::<ColumnData<T>>()
            .expect("column type mismatch for component id");
        (data, created)
    }
}

pub(super) fn column_mut<T: Component>(
    columns: &mut Vec<OnceLock<ColumnEntry>>,
    index: usize,
) -> &mut ColumnData<T> {
    if columns.len() <= index {
        columns.resize_with(index + 1, OnceLock::new);
    }
    columns[index].get_or_init(|| ColumnEntry::new(ColumnData::<T>::new()));
    let column = columns[index].get_mut().unwrap();
    column
        .downcast_mut::<ColumnData<T>>()
        .expect("column type mismatch for component id")
}

pub(super) fn tag_column_mut(
    columns: &mut Vec<OnceLock<ColumnEntry>>,
    index: usize,
) -> &mut TagColumn {
    if columns.len() <= index {
        columns.resize_with(index + 1, OnceLock::new);
    }
    columns[index].get_or_init(|| ColumnEntry::new(TagColumn::new()));
    let column = columns[index].get_mut().unwrap();
    column
        .downcast_mut::<TagColumn>()
        .expect("column type mismatch for tag component id")
}

#[allow(dead_code)]
pub(super) fn ensure_column_at<T: Component>(
    columns: &mut Vec<OnceLock<ColumnEntry>>,
    index: usize,
) {
    if columns.len() <= index {
        columns.resize_with(index + 1, OnceLock::new);
    }
    columns[index].get_or_init(|| ColumnEntry::new(ColumnData::<T>::new()));
}

#[allow(dead_code)]
pub(super) fn downcast_mut<T: Component>(
    column: &mut OnceLock<ColumnEntry>,
) -> &mut ColumnData<T> {
    column.get_mut()
        .expect("column must exist")
        .downcast_mut::<ColumnData<T>>()
        .expect("column type mismatch for component id")
}

#[cfg(test)]
mod tests {
    use super::super::World;
    use crate::Component;

    #[derive(Debug, PartialEq)]
    struct Position(f32);

    #[derive(Debug, PartialEq)]
    struct Velocity(f32);

    impl Component for Position {}
    impl Component for Velocity {}

    fn world() -> World {
        World::builder().types::<(Position, Velocity)>().build()
    }

    #[test]
    fn add_get_and_replace() {
        let mut w = world();
        let e = w.spawn_id(());
        assert_eq!(w.set(e, Position(1.0)), None);
        assert_eq!(w.get::<Position>(e).map(|p| p.0), Some(1.0));
        assert_eq!(w.set(e, Position(2.5)), Some(Position(1.0)));
        assert_eq!(w.get::<Position>(e).map(|p| p.0), Some(2.5));
    }

    #[cfg(all(test, debug_assertions))]
    #[test]
    fn set_probes_the_registry_once_for_a_known_type() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(1.0));

        w.component_registry.reset_probe_count();
        assert_eq!(w.set(e, Position(2.0)), Some(Position(1.0)));
        assert_eq!(w.component_registry.probe_count(), 1);
    }

    #[test]
    fn get_mut_writes_through() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Velocity(1.0));
        w.get_mut::<Velocity>(e).unwrap().0 = 9.0;
        assert_eq!(w.get::<Velocity>(e).map(|v| v.0), Some(9.0));
    }

    #[test]
    fn remove_takes_the_value_out() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(3.0));
        assert_eq!(w.remove::<Position>(e), Some(Position(3.0)));
        assert!(w.get::<Position>(e).is_none());
    }

    #[test]
    fn dead_entity_has_no_components_and_reuse_does_not_leak() {
        let mut w = world();
        let a = w.spawn_id(());
        w.set(a, Position(7.0));
        assert!(w.get::<Position>(a).is_some());

        assert!(w.despawn(a));
        assert!(w.get::<Position>(a).is_none());

        let b = w.spawn_id(());
        assert_eq!(b.local_index(), a.local_index());
        assert!(w.get::<Position>(b).is_none(), "slot reuse must not leak components");
    }

    #[test]
    fn types_have_independent_columns() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(1.0));
        assert!(w.get::<Velocity>(e).is_none());
        w.set(e, Velocity(2.0));
        assert_eq!(w.get::<Position>(e).map(|p| p.0), Some(1.0));
        assert_eq!(w.get::<Velocity>(e).map(|v| v.0), Some(2.0));
    }

    #[test]
    fn has_reports_components_on_live_entities_only() {
        let mut w = world();
        let e = w.spawn_id(());
        assert!(!w.has::<Position>(e));

        w.set(e, Position(1.0));
        assert!(w.has::<Position>(e));
        assert!(!w.has::<Velocity>(e));

        let other = world();
        assert!(!other.has::<Position>(e));

        w.remove::<Position>(e);
        assert!(!w.has::<Position>(e));

        w.set(e, Position(2.0));
        w.despawn(e);
        assert!(!w.has::<Position>(e));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic]
    fn add_rejects_a_foreign_world_handle() {
        let mut a = world();
        let mut b = world();
        let e = a.spawn_id(());
        b.set(e, Position(1.0));
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn add_returns_none_for_a_foreign_world_handle_in_release() {
        let mut a = world();
        let mut b = world();
        let e = a.spawn_id(());
        assert!(b.set(e, Position(1.0)).is_none());
    }
}
