# Schedule & Systems

`Schedule` builds and executes a deterministic system graph over a `World`.

## Systems, Sets & Features

```rust
use std::time::Duration;
use nagara_ecs::{
    Feature, Schedule, StepInput, System, SystemContext, SystemSet, World, query,
};

enum Physics {}
impl SystemSet for Physics {}

struct MoveSystem;
impl System for MoveSystem {
    fn init(&mut self, _world: &mut World) {}

    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        let dt = ctx.delta_secs_f32();
        for (p, v) in query::<()>().iter_mut::<(&mut Position, &Velocity)>(ctx.world_mut()) {
            p.0 += v.0 * dt;
        }
    }

    fn shutdown(&mut self, _world: &mut World) {}
}

struct PhysicsFeature;
impl Feature for PhysicsFeature {
    fn register(&mut self, schedule: &mut Schedule) {
        schedule.add_set::<Physics>();
        schedule.add_system(MoveSystem).in_set::<Physics>();
    }
}
```

## Ordering, Conditions & Execution

```rust
let mut schedule = Schedule::new();
schedule.add_feature(PhysicsFeature);

// Optional conditions and runtime toggles:
// .run_if(|world, tick| tick.get() % 2 == 0)
// .run_if_exists::<With<Enemy>>()
// .run_if_not::<With<Frozen>>()

schedule.initialize(&mut world)?;
schedule.run(&mut world, StepInput::new(Duration::from_millis(16)));
schedule.shutdown(&mut world);
```

- **Ordering vs Dependencies:** `after`/`before`/`set_after`/`set_before` order active systems without suppressing execution when an earlier system is disabled; `depends_on`/`set_depends_on` skip the dependent system when its prerequisite did not run.
- **Validation:** `initialize(&mut world)` topologically sorts systems and returns `Err(ScheduleError::...)` on unknown sets, overlapping relative sets, or cycles.
- **Runtime control:** `enable::<S>()`, `disable::<S>()`, `enable_set`, `disable_set`, `enable_system`, `disable_system`.
