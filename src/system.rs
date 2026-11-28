mod context;

pub use context::{StepInput, SystemContext};

use crate::World;

/// A runnable unit of work with lifecycle hooks and step access to a [`World`].
pub trait System: Send + Sync + 'static {
    /// Runs once before the first step.
    fn init(&mut self, _world: &mut World) {}

    /// Runs when the system becomes enabled.
    fn on_enable(&mut self, _ctx: &mut SystemContext<'_>) {}

    /// Runs once per step while the system is enabled.
    fn update(&mut self, ctx: &mut SystemContext<'_>);

    /// Runs when the system becomes disabled.
    fn on_disable(&mut self, _ctx: &mut SystemContext<'_>) {}

    /// Runs once at teardown.
    fn dispose(&mut self, _world: &mut World) {}
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{StepInput, System, SystemContext};
    use crate::{Component, Entity, World};

    fn state(world: &World) -> (u64, u64, u64, usize) {
        (
            world.tick().get(),
            world.instance_id(),
            world.structural_revision(),
            world.len(),
        )
    }

    struct CountingSystem {
        updates: usize,
    }

    impl System for CountingSystem {
        fn update(&mut self, _ctx: &mut SystemContext<'_>) {
            self.updates += 1;
        }
    }

    #[test]
    fn default_hooks_are_noops_and_update_mutates_state() {
        let mut world = world();
        let mut system = CountingSystem { updates: 0 };
        let before = state(&world);
        let step = StepInput::new(Duration::from_millis(4));

        system.init(&mut world);
        assert_eq!(state(&world), before);

        system.on_enable(&mut SystemContext::new(&mut world, step));
        assert_eq!(state(&world), before);

        system.update(&mut SystemContext::new(&mut world, step));
        assert_eq!(system.updates, 1);
        assert_eq!(state(&world), before);

        system.on_disable(&mut SystemContext::new(&mut world, step));
        assert_eq!(state(&world), before);

        system.dispose(&mut world);
        assert_eq!(state(&world), before);
    }

    #[test]
    fn context_exposes_world_delta_and_tick() {
        let mut world = world();
        let world_id = world.id();
        let tick = world.begin_step();
        let delta = Duration::from_millis(16);
        let ctx = SystemContext::new(&mut world, StepInput::new(delta));

        assert_eq!(ctx.delta(), delta);
        assert_eq!(ctx.delta_secs_f32(), delta.as_secs_f32());
        assert_eq!(ctx.tick(), tick);
        assert_eq!(ctx.world().tick(), tick);
        assert_eq!(ctx.world().id(), world_id);
    }

    #[derive(Debug, PartialEq)]
    struct Health(u32);

    impl Component for Health {}

    fn world() -> World {
        World::builder().types::<Health>().build()
    }

    struct SpawnSystem {
        spawned: Option<Entity>,
    }

    impl System for SpawnSystem {
        fn update(&mut self, ctx: &mut SystemContext<'_>) {
            let world = ctx.world_mut();
            let entity = world.spawn_id(());
            world.set(entity, Health(10));
            self.spawned = Some(entity);
        }
    }

    #[test]
    fn system_update_mutates_world_through_context() {
        let mut world = world();
        let mut system = SpawnSystem { spawned: None };
        let step = StepInput::new(Duration::from_millis(1));

        system.update(&mut SystemContext::new(&mut world, step));

        let entity = system.spawned.expect("update spawns one entity");
        assert!(world.is_alive(entity));
        assert_eq!(world.get::<Health>(entity).as_deref(), Some(&Health(10)));
        assert_eq!(world.len(), 1);
    }

    #[test]
    fn step_input_default_is_zero_and_carries_delta() {
        let delta = Duration::from_millis(33);

        assert_eq!(StepInput::default().delta, Duration::ZERO);
        assert_eq!(StepInput::new(delta).delta, delta);
    }
}
