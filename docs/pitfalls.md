# Common Pitfalls

## 1. Default `WorldConfig` capacity is `4096`

`World::builder().build()` defaults to `entity_capacity: 4096`. Spawning more than 4,096 live entities without increasing `entity_capacity` panics with `EntityIndexExhausted`.

```rust
// WRONG for 10,000 entities:
let mut world = World::builder().types::<Position>().build();

// CORRECT:
let mut world = World::builder()
    .config(WorldConfig { entity_capacity: 16_384, ..Default::default() })
    .types::<Position>()
    .build();
```

## 2. Undeclared types in a sealed `World`

Every component and tag must be declared on `WorldBuilder::types` or `WorldBuilder::tags` before `.build()`.

```rust
// WRONG: Health was not declared on WorldBuilder
let mut world = World::builder().types::<Position>().build();
world.spawn((Health(100),)); // panics in debug / skipped in release

// CORRECT:
let mut world = World::builder().types::<(Position, Health)>().build();
```

## 3. Borrowing a `Tag` as query data

Tags are presence-only bitmaps and have no payload pages.

```rust
// WRONG:
for _ in query::<()>().iter::<&Frozen>(&world) {} // debug panic!

// CORRECT: use tags in filters
for e in query::<With<Frozen>>().iter::<Entity>(&world) {}
```

## 4. Reading a removed component inside `on_remove`

`ComponentHooks::on_remove` runs **after** the slot's component value has been dropped/cleared, so `ctx.get::<T>()` returns `None` inside `on_remove` for `T`.

## 5. Forgetting `begin_step()` / `end_step()` for change tracking

When driving `World` manually (without `Schedule::run`), `Added`/`Changed`/`Deleted` filters only observe writes after `world.begin_step()` ... `world.end_step()`.

## 6. `Query::despawn_batch` fallback triggers

`Query::despawn_batch` uses the 64-slot block-mask fast path only when **no** hooks, **no** change tracking, and **no** `Drop` components are registered on the world. Adding any `Drop` component or hook falls back to per-entity despawn (still 100% correct, just slower).

## 7. Process-global `MAX_WORLDS` (`256`)

At most 256 `World` instances can be alive simultaneously in one process (dropped worlds recycle their `WorldId`). Use `WorldBuilder::try_build()` when creating dynamic/short-lived worlds if exhaustion is possible.
