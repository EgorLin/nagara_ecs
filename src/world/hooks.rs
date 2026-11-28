use std::cell::Cell;

use crate::{Bundle, Component, ComponentId, Entity};

use super::World;

/// A component lifecycle hook: a plain function pointer with no captured state.
pub type ComponentHook = fn(&mut HookContext<'_>);

/// Synchronous access to the entity that caused a lifecycle event.
///
/// The context retains the original identity even if the entity is despawned
/// and its slot reused during the hook. It cannot open a different identity.
///
/// ```compile_fail,E0061
/// # use nagara_ecs::{Component, Entity, HookContext};
/// # struct Value;
/// # impl Component for Value {}
/// fn invalid(context: &mut HookContext<'_>, neighbor: Entity) {
///     context.set(neighbor, Value);
/// }
/// ```
pub struct HookContext<'a> {
    world: &'a mut World,
    entity: Entity,
}

impl HookContext<'_> {
    /// Returns the full identity of the event target, including on despawn.
    pub fn id(&self) -> Entity {
        self.entity
    }

    /// Reports whether the event target is still alive.
    pub fn is_alive(&self) -> bool {
        self.world.is_alive_exclusive(self.entity)
    }

    /// Reports whether the live target has the component or tag.
    pub fn has<T: Component>(&self) -> bool {
        self.world.has::<T>(self.entity)
    }

    /// Returns a reference to `T` on the live target, or `None` if absent.
    pub fn get<T: Component>(&self) -> Option<&T> {
        if !self.is_alive() {
            return None;
        }
        let id = self.world.component_registry.id::<T>()?;
        self.world
            .read_known_id::<T>(self.entity.local_index() as usize, id)
    }

    /// Reads the target's current component. Panics if absent or not a payload.
    pub fn read<T: Component>(&self) -> &T {
        self.get::<T>().expect("hook target payload is missing")
    }

    /// Sets a component or tag on the live target and runs any nested hook.
    /// Panics if the target is no longer alive.
    pub fn set<T: Component>(&mut self, value: T) {
        self.world.set(self.entity, value);
    }

    /// Deletes a component or tag from the live target, reporting prior presence.
    pub fn delete<T: Component>(&mut self) -> bool {
        if !self.is_alive() {
            return false;
        }
        let Some(id) = self.world.component_registry.id::<T>() else {
            return false;
        };
        self.world.remove_known_id::<T>(self.entity, id)
    }

    /// Despawns the event target without granting access to any other entity.
    pub fn despawn(&mut self) -> bool {
        self.world.despawn(self.entity)
    }

    /// Spawns a new entity and returns only its identity, not its components.
    pub fn spawn_id<B: Bundle>(&mut self, bundle: B) -> Entity {
        self.world.spawn_id(bundle)
    }

    #[cfg(test)]
    pub(super) fn has_write_mark<T: Component>(&self, band: crate::tracking::ChangeBand) -> bool {
        let id = self.world.component_registry.id::<T>().unwrap();
        self.world.tracking.is_marked(
            id,
            self.entity.local_index() as usize,
            self.world.change_tick(),
            band,
        )
    }
}

/// The lifecycle hooks registered for one component type.
///
/// A hook is a plain function pointer. Registering a set with
/// [`World::register_hooks`] replaces the whole set for that type.
#[derive(Debug, Clone, Copy, Default)]
pub struct ComponentHooks {
    on_add: Option<ComponentHook>,
    on_replace: Option<ComponentHook>,
    on_remove: Option<ComponentHook>,
}

impl ComponentHooks {
    /// Creates an empty hook set.
    pub const fn new() -> Self {
        ComponentHooks {
            on_add: None,
            on_replace: None,
            on_remove: None,
        }
    }

    /// Sets the hook run when the component is first added.
    pub const fn on_add(mut self, hook: ComponentHook) -> Self {
        self.on_add = Some(hook);
        self
    }

    /// Sets the hook run when an entity's `set` or [`World::set_batch`] replaces
    /// an existing value.
    pub const fn on_replace(mut self, hook: ComponentHook) -> Self {
        self.on_replace = Some(hook);
        self
    }

    /// Sets the hook run when the component is removed or its slot is cleared.
    pub const fn on_remove(mut self, hook: ComponentHook) -> Self {
        self.on_remove = Some(hook);
        self
    }

    pub(crate) fn is_empty(self) -> bool {
        self.on_add.is_none() && self.on_replace.is_none() && self.on_remove.is_none()
    }

    fn hook(self, kind: HookKind) -> Option<ComponentHook> {
        match kind {
            HookKind::Add => self.on_add,
            HookKind::Replace => self.on_replace,
            HookKind::Remove => self.on_remove,
        }
    }
}

/// The lifecycle event that caused a hook to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookKind {
    Add,
    Replace,
    Remove,
}

/// A hook captured while a query owns the world or while a spawn is mid-write.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HookEvent {
    pub(crate) hook: ComponentHook,
    pub(crate) entity: Entity,
}

/// Debug recursion limit for hooks that mutate the world again.
#[cfg(any(debug_assertions, test))]
pub(crate) const MAX_HOOK_DEPTH: usize = 8;

thread_local! {
    static HOOK_DEPTH: Cell<usize> = const { Cell::new(0) };
}

#[cfg(any(debug_assertions, test))]
fn current_hook_depth() -> usize {
    HOOK_DEPTH.with(Cell::get)
}

impl World {
    /// Registers lifecycle hooks for `T`, replacing any previous registration.
    ///
    /// Hooks are `fn` pointers only: no closures and no captured state.
    /// A sealed builder world accepts only a type declared at build time.
    ///
    /// # Panics
    ///
    /// Panics when `T` was not declared at build in a sealed world.
    pub fn register_hooks<T: Component>(&mut self, hooks: ComponentHooks) -> ComponentId {
        self.debug_assert_query_idle();
        let id = if self.sealed {
            if let Some(id) = self.component_registry.id::<T>() {
                id
            } else {
                panic!(
                    "register_hooks: component type {} was not declared at build",
                    std::any::type_name::<T>()
                );
            }
        } else {
            self.register_component_id::<T>()
        };
        self.install_hooks(id, hooks);
        id
    }

    pub(crate) fn install_hooks(&mut self, id: ComponentId, hooks: ComponentHooks) {
        let index = id.index();
        if self.component_hooks.len() <= index {
            self.component_hooks.resize(index + 1, None);
        }
        let had_hooks = self.component_hooks[index].is_some_and(|hooks| !hooks.is_empty());
        let has_hooks = !hooks.is_empty();
        self.component_hooks[index] = has_hooks.then_some(hooks);
        match (had_hooks, has_hooks) {
            (false, true) => self.hook_count += 1,
            (true, false) => self.hook_count -= 1,
            _ => {}
        }
    }

    /// Returns the registered hook for `id`, if any.
    pub(crate) fn hook(&self, id: ComponentId, kind: HookKind) -> Option<ComponentHook> {
        self.component_hooks
            .get(id.index())?
            .as_ref()?
            .hook(kind)
    }

    pub(crate) fn hooks_active(&self) -> bool {
        self.hook_count > 0
    }

    /// Emits one hook event, deferring it when a spawn is mid-write.
    pub(crate) fn emit_hook(&mut self, hook: ComponentHook, entity: Entity) {
        if self.collect_spawn_hooks {
            self.pending_spawn_hooks.push(HookEvent { hook, entity });
        } else {
            self.run_hook(hook, entity);
        }
    }

    pub(crate) fn fire_hook(&mut self, id: ComponentId, entity: Entity, kind: HookKind) {
        if let Some(hook) = self.hook(id, kind) {
            self.emit_hook(hook, entity);
        }
    }

    /// Runs hooks queued while a query held the world, in operation order.
    #[allow(dead_code)]
    pub(crate) fn flush_hook_events(&mut self) {
        while let Some(event) = self.hook_events.pop_front() {
            self.run_hook(event.hook, event.entity);
        }
    }

    /// Runs spawn hooks collected while a bundle was mid-write.
    ///
    /// Events are sorted by slot so a fused batch fires per entity in the same
    /// order as the per-entity spawn path.
    pub(crate) fn flush_spawn_hooks(&mut self) {
        self.collect_spawn_hooks = false;
        if self.pending_spawn_hooks.is_empty() {
            return;
        }
        let mut events = std::mem::take(&mut self.pending_spawn_hooks);
        events.sort_by_key(|event| event.entity.local_index());
        for event in events {
            self.run_hook(event.hook, event.entity);
        }
    }

    fn run_hook(&mut self, hook: ComponentHook, entity: Entity) {
        HOOK_DEPTH.with(|depth| depth.set(depth.get() + 1));
        let _guard = HookDepthGuard;
        #[cfg(debug_assertions)]
        {
            assert!(
                current_hook_depth() <= MAX_HOOK_DEPTH,
                "component hook recursion depth exceeded {MAX_HOOK_DEPTH}"
            );
        }
        (hook)(&mut HookContext {
            world: self,
            entity,
        });
    }
}

/// Restores the thread's hook depth if a hook panics; the panic propagates.
struct HookDepthGuard;

impl Drop for HookDepthGuard {
    fn drop(&mut self) {
        HOOK_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;
    use crate::Component;

    #[derive(Debug)]
    struct Hooked;
    impl Component for Hooked {}

    #[derive(Debug)]
    struct Plain;
    impl Component for Plain {}

    fn noop(_ctx: &mut HookContext<'_>) {}

    fn world() -> World {
        World::builder().types::<(Hooked, Plain)>().build()
    }

    #[test]
    fn builder_sets_each_kind() {
        let hooks = ComponentHooks::new()
            .on_add(noop)
            .on_replace(noop)
            .on_remove(noop);
        assert!(!hooks.is_empty());
        assert!(hooks.hook(HookKind::Add).is_some());
        assert!(hooks.hook(HookKind::Replace).is_some());
        assert!(hooks.hook(HookKind::Remove).is_some());
        assert!(ComponentHooks::new().is_empty());
    }

    #[test]
    fn registration_replaces_the_whole_set() {
        let mut world = world();
        let id = world.register_hooks::<Hooked>(ComponentHooks::new().on_add(noop));
        assert!(world.hook(id, HookKind::Add).is_some());

        world.register_hooks::<Hooked>(ComponentHooks::new().on_remove(noop));
        assert!(world.hook(id, HookKind::Add).is_none());
        assert!(world.hook(id, HookKind::Remove).is_some());
        assert_eq!(world.hook_count, 1);

        let empty = world.register_hooks::<Hooked>(ComponentHooks::new());
        assert_eq!(empty, id);
        assert!(!world.hooks_active());
        assert_eq!(world.hook_count, 0);
    }

    #[test]
    fn unhooked_mutations_leave_hook_state_empty() {
        let mut world = world();
        let entity = world.spawn_id((Plain,));
        world.set(entity, Plain);
        world.set_batch([(entity, Plain)]);
        world.remove::<Plain>(entity);
        world.despawn(entity);

        assert!(!world.hooks_active());
        assert!(world.hook_events.is_empty());
        assert!(world.pending_spawn_hooks.is_empty());
        assert_eq!(current_hook_depth(), 0);
    }

    #[test]
    fn panicking_hook_restores_the_depth_guard() {
        fn boom(_ctx: &mut HookContext<'_>) {
            panic!("hook boom");
        }

        let mut world = world();
        world.register_hooks::<Hooked>(ComponentHooks::new().on_add(boom));
        let entity = world.spawn_id(());

        let result = catch_unwind(AssertUnwindSafe(|| world.set(entity, Hooked)));
        assert!(result.is_err());
        assert_eq!(current_hook_depth(), 0);
    }
}
