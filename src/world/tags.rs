use crate::registry::StorageKind;
use crate::{ComponentId, Entity, Tag};

use super::hooks::HookKind;
use super::World;

impl World {
    /// Registers a zero-sized tag for this world.
    ///
    /// # Panics
    ///
    /// Panics when `size_of::<T>() != 0`, when a sealed world does not declare
    /// `T` as a tag, or when `T` was declared as a component.
    pub(crate) fn register_tag<T: Tag>(&mut self) -> ComponentId {
        self.debug_assert_query_idle();
        if self.sealed {
            if let Some(id) = self.component_registry.id::<T>() {
                assert_eq!(
                    self.component_registry.meta(id).storage,
                    StorageKind::Tag,
                    "register_tag: type {} was declared as a component at build, not a tag",
                    std::any::type_name::<T>()
                );
                return id;
            }
            panic!(
                "register_tag: tag type {} was not declared at build",
                std::any::type_name::<T>()
            );
        }
        let id = self.component_registry.register_tag::<T>();
        let count = self.component_registry.len();
        self.allocator_mut().ensure_present_mask_capacity(count);
        id
    }

    /// Adds a tag to a live entity.
    ///
    /// Returns `true` when the tag was absent and became present, matching a
    /// presence-bit add. The value-less tag has no data to replace.
    ///
    /// # Panics
    ///
    /// Debug builds panic when the entity is dead or foreign, or when `T` was
    /// not registered with [`World::register_tag`]. Release builds skip the
    /// change and return `false`.
    pub(crate) fn set_tag<T: Tag>(&mut self, entity: Entity) -> bool {
        self.debug_assert_query_idle();
        if !self.debug_assert_tag_target(entity, "set_tag") {
            return false;
        }
        let Some(id) = self.registered_tag_id::<T>("set_tag") else {
            return false;
        };
        let (changed, shape_changed) =
            self.write_tag_presence(id, entity.local_index() as usize, true);
        if shape_changed {
            self.bump_structural_revision_mut(1);
        }
        if changed {
            self.fire_hook(id, entity, HookKind::Add);
        }
        changed
    }

    /// Removes a tag from a live entity.
    ///
    /// Returns `true` when the tag was present and became absent. Removing an
    /// absent tag is a no-op.
    ///
    /// # Panics
    ///
    /// Debug builds panic when the entity is dead or foreign, or when `T` was
    /// not registered with [`World::register_tag`]. Release builds skip the
    /// change and return `false`.
    pub(crate) fn delete_tag<T: Tag>(&mut self, entity: Entity) -> bool {
        self.debug_assert_query_idle();
        if !self.debug_assert_tag_target(entity, "delete_tag") {
            return false;
        }
        let Some(id) = self.registered_tag_id::<T>("delete_tag") else {
            return false;
        };
        let (changed, shape_changed) =
            self.write_tag_presence(id, entity.local_index() as usize, false);
        if changed && shape_changed {
            self.bump_structural_revision_mut(1);
        }
        if changed {
            self.fire_hook(id, entity, HookKind::Remove);
        }
        changed
    }

    /// Toggles a tag: adds it when absent, removes it when present.
    ///
    /// Returns `true` when the tag was added and `false` when it was removed.
    ///
    /// # Panics
    ///
    /// Debug builds panic when the entity is dead or foreign, or when `T` was
    /// not registered with [`World::register_tag`]. Release builds skip the
    /// change and return `false`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn toggle_tag<T: Tag>(&mut self, entity: Entity) -> bool {
        if self.has::<T>(entity) {
            self.delete_tag::<T>(entity);
            false
        } else {
            self.set_tag::<T>(entity)
        }
    }

    /// Conditionally sets (`present == true`) or removes a tag.
    ///
    /// # Panics
    ///
    /// Debug builds panic when the entity is dead or foreign, or when `T` was
    /// not registered with [`World::register_tag`]. Release builds skip the
    /// change.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply_tag<T: Tag>(&mut self, entity: Entity, present: bool) {
        if present {
            self.set_tag::<T>(entity);
        } else {
            self.delete_tag::<T>(entity);
        }
    }

    fn debug_assert_tag_target(&self, entity: Entity, operation: &str) -> bool {
        if entity.world_id() != self.world_id {
            debug_assert!(false, "{operation}: entity belongs to another world");
            return false;
        }
        if !self.is_alive(entity) {
            debug_assert!(false, "{operation}: entity is not alive");
            return false;
        }
        true
    }

    fn registered_tag_id<T: Tag>(&self, _operation: &str) -> Option<ComponentId> {
        let Some(id) = self.component_registry.id::<T>() else {
            #[cfg(debug_assertions)]
            panic!(
                "{_operation}: tag type {} is not registered; call World::register_tag first",
                std::any::type_name::<T>()
            );
            #[cfg(not(debug_assertions))]
            return None;
        };
        if self.component_registry.meta(id).storage != StorageKind::Tag {
            #[cfg(debug_assertions)]
            panic!(
                "{_operation}: type {} is registered as a component, not a tag",
                std::any::type_name::<T>()
            );
            #[cfg(not(debug_assertions))]
            return None;
        }
        Some(id)
    }
}
