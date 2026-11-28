# World

A `World` is an independent simulation container configured and sealed at build time through `WorldBuilder`.

## Creating a World

All component and tag types are declared up front via `WorldBuilder::types` and `WorldBuilder::tags`:

```rust
use nagara_ecs::{Component, Tag, World, WorldConfig};

struct Position(f32, f32);
impl Component for Position {}

struct Velocity(f32, f32);
impl Component for Velocity {}

enum Frozen {}
impl Component for Frozen {}
impl Tag for Frozen {}

let mut world = World::builder()
    .config(WorldConfig {
        entity_capacity: 16_384, // multiple of 4096, min 4096
        base_clusters: 1,        // >= 1
    })
    .types::<(Position, Velocity)>()
    .tags::<Frozen>()
    .build();
```

- `WorldConfig::default()` sets `entity_capacity: 4096` and `base_clusters: 1`.
- `build()` panics if all `MAX_WORLDS` (`256`) live world IDs are exhausted or if a type is declared twice.
- Use `try_build() -> Result<World, WorldIdExhausted>` for fallible world creation.
- Query declared type IDs at runtime with `world.component_id::<T>() -> Option<ComponentId>`.

## Simulation Steps

Advance the simulation tick and commit change-tracking windows with `begin_step` and `end_step`:

```rust
let tick = world.begin_step();
// ... spawn, mutate, run queries ...
world.end_step();
```

`Schedule::run` calls `begin_step()` and `end_step()` automatically around each step.

## Counters and Diagnostics

- `world.len()` — number of live entities.
- `world.is_empty()` — whether no live entities exist.
- `world.capacity()` — allocated index-space capacity (`allocated_chunks * 4096`).
- `world.stats() -> WorldStats` — snapshot of `assigned_slots`, `retired_slots`, `free_slots`, `unassigned_slots`, `allocated_pages`, and `allocated_chunks`.
- `world.id() -> WorldId` — compact 8-bit world identifier; `world.instance_id() -> u64` — unique monotonically increasing instance ID.
- `world.structural_revision() -> u64` — monotonic structural version used to keep prepared `Query<F>` plans synchronized.
