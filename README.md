<p align="center">
  <img src="https://img.shields.io/badge/version-0.1.0-blue?style=for-the-badge" alt="Version 0.1.0">
  <img src="https://img.shields.io/badge/edition-2024-orange?style=for-the-badge" alt="Rust Edition 2024">
  <img src="https://img.shields.io/badge/dependencies-0-brightgreen?style=for-the-badge" alt="Zero Dependencies">
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-lightgrey?style=for-the-badge" alt="MIT OR Apache-2.0">
  <a href="https://github.com/EgorLin/nagara_ecs_bench"><img src="https://img.shields.io/badge/benchmarks-nagara__ecs__bench-purple?style=for-the-badge" alt="Benchmarks"></a>
</p>

# nagara_ecs — Rust Inverted Hierarchical Bitmap ECS

> Inspired by [StaticEcs](https://github.com/Felid-Force-Studios/StaticEcs) and its Inverted Hierarchical Bitmap (IBH) architecture.

- Zero external dependencies (`std` only, MSRV `1.85`)
- Fixed-slot immovable 256-entry component pages (no archetype migration, no sparse-set indirection)
- Hierarchical bitmaps: 4,096-slot chunks → 256-slot segments → 64-slot blocks (`u64`)
- Unified `Query<F>` with per-entity, contiguous dense-slice, and 64-slot block iteration
- Parallel queries (`par_iter*`, `par_dense*`, `par_blocks*`) with deterministic `.fold()` over a persistent `std` worker pool
- Batch operations (`spawn_batch`, `add_batch`, `set_batch`, `delete_batch`)
- Opt-in component and tag change tracking (`Added`, `Changed`, `Deleted`, `Unchanged`)
- Synchronous lifecycle hooks (`on_add`, `on_replace`, `on_remove`)
- Two-dimensional placement (`ClusterId × EntityType`)
- Deterministic DAG `Schedule` with `SystemSet`, `Feature`, and `run_if` conditions
- Birth-fenced zero-allocation structural traversal (`Query::entities`)
- Miri-verified unsafe boundaries (Stacked Borrows & Tree Borrows)

## Table of Contents

- [Installation](#installation)
- [Concept](#concept)
- [Why nagara_ecs & Benchmarks](#why-nagara_ecs--benchmarks)
- [Quick Start](#quick-start)
- [Features](docs/features.md)
  - [World](docs/features/world.md)
  - [Entity](docs/features/entity.md)
  - [Component & Hooks](docs/features/component.md)
  - [Tag](docs/features/tag.md)
  - [Query, Filters, Parallel & Batch Ops](docs/features/query.md)
  - [Change Tracking](docs/features/tracking.md)
  - [Placement (Clusters & Entity Types)](docs/features/placement.md)
  - [Resources](docs/features/resources.md)
  - [Schedule & Systems](docs/features/schedule.md)
- [Architecture](docs/architecture.md)
- [Performance](docs/performance.md)
- [Common Pitfalls](docs/pitfalls.md)
- [AI Agent Reference](docs/llms.txt)
- [Roadmap](#roadmap)
- [License](#license)

## Installation

Add `nagara_ecs` to your `Cargo.toml`:

```toml
[dependencies]
nagara_ecs = "0.1"
```

Or via `cargo add`:

```sh
cargo add nagara_ecs
```

## Concept

`nagara_ecs` uses an **Inverted Hierarchical Bitmap (IBH)** storage model:

- Instead of moving entities between archetypes when components are added or removed, or chasing sparse-set indirections, each component type owns its own 256-slot immovable pages (`Page<T>`) and hierarchical presence bitmaps (`BlockPresence`).
- Adding or removing a component flips a bit in `O(1)` without copying or relocating any other component on that entity.
- Entity index space is organized into **chunks (4,096 slots)** → **segments (256 slots)** → **blocks (64 slots)**. Queries intersect bitmaps at chunk level first (skipping 4,096 slots at once), then refine at 64-slot blocks.
- Contiguous occupied slot runs expose `&[T]` and `&mut [T]` slices directly via `Query::dense` / `Query::dense_mut` without crossing holes.

## Why nagara_ecs & Benchmarks

- **Zero-migration structural edits:** adding or removing components flips a presence bit in `O(1)` without moving or copying other components — excelling under heavy component churn (`add` / `remove` / `add+remove`).
- **Scales cleanly to wide schemas (`64–1,024+` component types):** hierarchical bitmap intersection avoids archetype fragmentation, maintaining top throughput across single-threaded, block/slice, and parallel queries as component variety grows.
- **Block-level change tracking (`Added`, `Changed`, `Deleted`):** skips untouched 64-slot blocks in `O(1)` (`~0.23 ns/entity` at 100k entities with 10% modified blocks).
- **Direct random access & compact dense footprint:** fixed 256-slot page indexing delivers fast random entity lookups (`~18.9 ns/entity` at 100k entities) and minimal live heap overhead on dense workloads.
- **Built-in zero-dependency parallelism:** persistent `std` worker pool with chunk-sharded mutable queries (`par_iter_mut`, `par_dense_mut`, `par_blocks_mut`), deterministic `.fold()`, and zero timed allocations.
- **Ergonomic entity-centric loops without command buffers:** `Query::entities` yields birth-fenced `EntityMut` handles for immediate `spawn`, `despawn`, component edits, and uninhabited `enum` tag updates inside a standard `for` loop.

Full reproducible cross-framework benchmarks, methodology, raw CSVs, and speed/memory leaderboards are published in [`nagara_ecs_bench`](https://github.com/EgorLin/nagara_ecs_bench).

## Quick Start

```rust
use std::time::Duration;

use nagara_ecs::{
    Component, Schedule, StepInput, System, SystemContext, Tag, With, Without, World, WorldConfig,
    query,
};

#[derive(Debug, Clone, Copy)]
struct Position { x: f32, y: f32 }
impl Component for Position {}

#[derive(Debug, Clone, Copy)]
struct Velocity { dx: f32, dy: f32 }
impl Component for Velocity {}

enum Frozen {}
impl Component for Frozen {}
impl Tag for Frozen {}

// Component-tuple iteration inside a System
struct MoveSystem;
impl System for MoveSystem {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        let dt = ctx.delta_secs_f32();
        for (pos, vel) in
            query::<Without<Frozen>>().iter_mut::<(&mut Position, &Velocity)>(ctx.world_mut())
        {
            pos.x += vel.dx * dt;
            pos.y += vel.dy * dt;
        }
    }
}

// Entity-centric `for` loop with immediate structural edits (no command buffer)
struct BoundarySystem;
impl System for BoundarySystem {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        for mut entity in
            query::<(With<Position>, Without<Frozen>)>().entities(ctx.world_mut())
        {
            let x = entity.read::<Position>().x;
            if x > 100.0 {
                entity.despawn();
            } else if x > 50.0 {
                entity.set_tag::<Frozen>();
            }
        }
    }
}

let mut world = World::builder()
    .config(WorldConfig { entity_capacity: 16_384, ..Default::default() })
    .types::<(Position, Velocity)>()
    .tags::<Frozen>()
    .build();

let mover = world
    .spawn((Position { x: 0.0, y: 0.0 }, Velocity { dx: 10.0, dy: 0.0 }))
    .id();
world.spawn((Position { x: 45.0, y: 0.0 }, Velocity { dx: 10.0, dy: 0.0 }));
world.spawn((Position { x: 95.0, y: 0.0 }, Velocity { dx: 10.0, dy: 0.0 }));

let mut schedule = Schedule::new();
let move_id = schedule.add_system(MoveSystem).id();
schedule.add_system(BoundarySystem).after(move_id);
schedule.initialize(&mut world).expect("valid schedule");

schedule.run(&mut world, StepInput::new(Duration::from_secs(1)));

assert_eq!(world.entity(mover).unwrap().read::<Position>().x, 10.0);
assert_eq!(query::<With<Frozen>>().count(&world), 1);
assert_eq!(world.len(), 2);

// Parallel mutable dense-slice reduction (deterministic fold)
let sum_x = query::<Without<Frozen>>()
    .par_dense_mut::<&mut Position>(&mut world)
    .fold(|| 0.0_f64, |acc, _meta, positions| {
        acc + positions.iter().map(|p| p.x as f64).sum::<f64>()
    }, |a, b| a + b);
assert_eq!(sum_x, 10.0);
```

## Examples

```sh
cargo run --example basic
cargo run --example parallel
cargo run --example hooks_tracking
cargo run --example schedule
```

## Roadmap (`0.2+`)

- Parallel `Schedule` execution over disjoint system accesses
- Cluster and `EntityType` query filters
- Entity relations / links
- Inline multi-components
- World snapshot serialization

## Safety & Verification

```sh
cargo test --all-targets
cargo test --doc
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
```

## License

Dual-licensed under either of:

- MIT License ([LICENSE-MIT](LICENSE-MIT))
- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
