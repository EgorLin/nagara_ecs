# Resources

Resources are singleton values stored per type on a `World`, independent of entities.

```rust
use nagara_ecs::{Resource, World};

#[derive(Default)]
struct DeltaTime(f32);
impl Resource for DeltaTime {}

let mut world = World::builder().build();

world.init_resource::<DeltaTime>(); // inserts Default if absent
world.insert_resource(DeltaTime(0.016)); // inserts or replaces, returning Option<DeltaTime>

if let Some(dt) = world.get_resource::<DeltaTime>() {
    let _ = dt.0;
}

if let Some(dt) = world.get_resource_mut::<DeltaTime>() {
    dt.0 = 0.033;
}

let removed: Option<DeltaTime> = world.remove_resource::<DeltaTime>();
```

`Resource` requires `'static + Send + Sync` and does not need to be declared on `WorldBuilder`.
