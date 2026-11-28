# Entity

## Generational Identity (`Entity`)

`Entity` is an 8-byte `Copy` handle packing:
- 8-bit `WorldId`
- 24-bit `local_index` (up to 16,777,216 slots per world)
- 32-bit `generation` (incremented on despawn; slots reaching `u32::MAX` are retired)

```rust
let e: Entity = world.spawn_id((Position(0.0, 0.0),));
assert!(world.is_alive(e));

let bits: u64 = e.to_bits();
let decoded = Entity::from_bits(bits);
assert_eq!(e, decoded);
```

Because `Entity` carries both `WorldId` and `generation`, storing it in components or maps is safe: stale or foreign handles are rejected by `world.is_alive(e)`, `world.entity(e)`, `world.entity_mut(e)`, and `world.despawn(e)`.

## Spawning & Despawning

```rust
// Returns EntityMut<'_> for immediate chaining
let mut em = world.spawn((Position(1.0, 2.0),));
em.set(Velocity(3.0, 4.0));
let id = em.id();

// Returns Entity directly (panics on index exhaustion)
let id2 = world.spawn_id((Position(5.0, 6.0),));

// Fallible spawn
let id3 = world.try_spawn_id((Position(7.0, 8.0),))?;

// Despawn by ID
assert!(world.despawn(id2));
assert!(!world.is_alive(id2));
```

## Entity-Centric Access (`EntityRef` / `EntityMut`)

Scalar `World::get`/`World::set` methods are intentionally absent so component access stays entity-centric:

```rust
// Read-only
if let Some(er) = world.entity(id) {
    assert!(er.has::<Position>());
    let pos = er.read::<Position>(); // or er.get::<Position>() -> Option<&Position>
}

// Mutable
if let Some(mut em) = world.entity_mut(id) {
    em.write::<Position>().0 += 1.0;       // marks Changed if tracked
    em.write_untracked::<Position>().1 += 1.0; // skips Changed mark
    em.set(Velocity(0.0, 0.0));            // insert or replace
    em.add::<Velocity>();                  // insert Default if absent, return &mut
    em.delete::<Velocity>();               // remove, returns bool
    em.despawn();                          // despawn this entity
}
```

## ID-Based Batch Operations

```rust
// Spawn N entities (returns Vec<Entity> in input order)
let ids = world.spawn_batch((0..100).map(|i| (Position(i as f32, 0.0),)));

// Set or delete a component on an explicit ID list
let prev = world.set_batch(ids.iter().map(|&id| (id, Velocity(1.0, 0.0))));
let removed = world.delete_batch::<Velocity>(ids.iter().copied());

// Despawn explicit IDs
let count = world.despawn_batch(ids);
```

For filter-driven batch operations without collecting IDs manually, see [Query Batch Operations](query.md#filter-driven-batch-operations).

## Birth-Fenced Structural Traversal (`Entities`)

`query::<F>().entities(&mut world)` yields `EntityMut<'w>` for every matching entity while allowing immediate structural edits (spawning, despawning, adding/deleting components) inside the loop:

```rust
for mut entity in query::<With<Position>>().entities(&mut world) {
    if entity.read::<Position>().0 < 0.0 {
        entity.despawn();
        entity.spawn((Position(0.0, 0.0),)); // birth-fenced: not visited in this pass
    }
}
```
