use core::time::Duration;

use crate::{ChangeTick, ChangeWindow, Tick, World};

/// Per-step timing input supplied by the caller.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq)]
pub struct StepInput {
    /// Fixed-step delta.
    pub delta: Duration,
}

impl StepInput {
    /// Creates step input for a fixed-step delta.
    pub const fn new(delta: Duration) -> Self {
        StepInput { delta }
    }
}

/// World access and step timing passed to a [`crate::System`].
pub struct SystemContext<'w> {
    world: &'w mut World,
    delta: Duration,
    tick: Tick,
    last_change: ChangeTick,
    scoped: bool,
}

impl<'w> SystemContext<'w> {
    /// Builds a context for one system in one step, capturing the current tick.
    ///
    /// This context observes the ambient change window and does not own a
    /// change scope. `on_enable` and `on_disable` use it so that a lifecycle
    /// hook never advances a system's cursor; `init` receives only the world.
    #[allow(dead_code)]
    pub(crate) fn new(world: &'w mut World, step: StepInput) -> Self {
        let tick = world.tick();
        let last_change = world.change_window().from();
        SystemContext {
            world,
            delta: step.delta,
            tick,
            last_change,
            scoped: false,
        }
    }

    /// Builds a context that observes `(last, visible]` and restores the
    /// previous ambient scope on drop.
    ///
    /// The scope is popped by [`Drop`], so a panicking `update` still leaves
    /// the world with the scope stack it had before the system ran.
    pub(crate) fn new_scoped(
        world: &'w mut World,
        step: StepInput,
        last_change: ChangeTick,
        visible_change: ChangeTick,
    ) -> Self {
        let tick = world.tick();
        world.enter_change_scope(last_change, visible_change);
        SystemContext {
            world,
            delta: step.delta,
            tick,
            last_change,
            scoped: true,
        }
    }

    /// Read-only world access.
    pub fn world(&self) -> &World {
        self.world
    }

    /// Mutable world access.
    pub fn world_mut(&mut self) -> &mut World {
        self.world
    }

    /// Fixed-step delta.
    pub fn delta(&self) -> Duration {
        self.delta
    }

    /// Fixed-step delta in seconds.
    pub fn delta_secs_f32(&self) -> f32 {
        self.delta.as_secs_f32()
    }

    /// Simulation tick captured when the context was constructed.
    pub fn tick(&self) -> Tick {
        self.tick
    }

    /// The change window queries made through this context observe.
    ///
    /// A system's context is scoped to `(last_change_tick, visible_change_tick]`
    /// and clamped to the retained ring. A lifecycle context observes the
    /// ambient window.
    pub fn change_window(&self) -> ChangeWindow {
        self.world.change_window()
    }

    /// This system's last-consumed change tick.
    ///
    /// For a scoped context this is the cursor stored in the schedule slot; for
    /// a lifecycle context it is the start of the ambient window.
    pub fn last_change_tick(&self) -> ChangeTick {
        self.last_change
    }

    /// The last committed change tick visible in this context.
    pub fn visible_change_tick(&self) -> ChangeTick {
        self.world.visible_change_tick()
    }
}

impl Drop for SystemContext<'_> {
    fn drop(&mut self) {
        if self.scoped {
            self.world.leave_change_scope();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::time::Duration;

    use super::{StepInput, SystemContext};
    use crate::{ChangeTick, World};

    fn world() -> World {
        World::builder().build()
    }

    #[test]
    fn context_exposes_the_ambient_window_when_unscoped() {
        let mut world = world();
        world.begin_step();
        world.end_step();
        let ambient = world.change_window();
        let visible = world.visible_change_tick();
        let ctx = SystemContext::new(&mut world, StepInput::default());

        assert_eq!(ctx.last_change_tick(), ambient.from());
        assert_eq!(ctx.visible_change_tick(), visible);
        assert_eq!(ctx.change_window(), ambient);
        drop(ctx);
        assert_eq!(world.change_window(), ambient);
    }

    #[test]
    fn scoped_context_overrides_and_restores_the_window() {
        let mut world = world();
        for _ in 0..3 {
            world.begin_step();
            world.end_step();
        }
        let visible = world.visible_change_tick();
        let ambient = world.change_window();

        {
            let ctx = SystemContext::new_scoped(
                &mut world,
                StepInput::default(),
                ChangeTick::ZERO,
                visible,
            );
            assert_eq!(ctx.last_change_tick(), ChangeTick::ZERO);
            assert_eq!(ctx.visible_change_tick(), visible);
            assert_eq!(ctx.change_window().from(), ChangeTick::ZERO);
            assert_eq!(ctx.change_window().to(), visible);
        }

        assert_eq!(world.change_window(), ambient);
    }

    #[test]
    fn a_panicking_scoped_context_still_restores_the_window() {
        let mut world = world();
        for _ in 0..3 {
            world.begin_step();
            world.end_step();
        }
        let ambient = world.change_window();
        let visible = world.visible_change_tick();

        let result = catch_unwind(AssertUnwindSafe(|| {
            let _ctx = SystemContext::new_scoped(
                &mut world,
                StepInput::default(),
                ChangeTick::ZERO,
                visible,
            );
            panic!("system update failed");
        }));

        assert!(result.is_err());
        assert_eq!(world.change_window(), ambient);
    }

    #[test]
    fn context_keeps_world_delta_and_tick_access() {
        let mut world = world();
        let tick = world.begin_step();
        let delta = Duration::from_millis(16);
        let ctx = SystemContext::new(&mut world, StepInput::new(delta));

        assert_eq!(ctx.delta(), delta);
        assert_eq!(ctx.delta_secs_f32(), delta.as_secs_f32());
        assert_eq!(ctx.tick(), tick);
        assert_eq!(ctx.world().tick(), tick);
    }
}
