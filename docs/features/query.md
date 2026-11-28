# Query, Filters, Parallel & Batch Ops

Queries in `nagara_ecs` are driven by `Query<F>` (created via `query::<F>()` or `Query::<F>::new()`), caching resolved component IDs and tracking structural revisions automatically.

## Filters

Consider 4 entities:
```text
Entity 1: Position, Velocity      Tags: Enemy
Entity 2: Position                Tags: Player
Entity 3: Position, Velocity      Tags: Enemy, Frozen
Entity 4: Velocity                Tags: (none)
```

| Filter | Meaning | Matches above |
|---|---|---|
| `()` | All live entities | 1, 2, 3, 4 |
| `With<Position>` / `With<(Position, Velocity)>` | Has **all** listed components/tags | 1, 2, 3 / 1, 3 |
| `Without<Frozen>` / `Without<(Frozen, Player)>` | Has **none** of the listed types | 1, 2, 4 / 1, 4 |
| `Any<(Enemy, Player)>` | Has **at least one** listed type | 1, 2, 3 |
| `And<A, B>` / `(A, B)` | Both filters `A` and `B` match | — |
| `Or<A, B>` | Either filter `A` or `B` matches | — |
| `Nothing` | Matches nothing | (none) |
| `Added<T>` / `Changed<T>` / `Deleted<T>` | Change-tracking filters | See [Change Tracking](tracking.md) |

## Iteration Modes

### 1. Per-entity (`iter` / `iter_mut`)
```rust
for (entity, pos, vel) in query::<Without<Frozen>>()
    .iter_mut::<(Entity, &mut Position, &Velocity)>(&mut world)
{
    pos.0 += vel.0;
}
```
Supports `Entity`, `&T`, `&mut T`, `Option<&T>`, `Option<&mut T>`, `Unchanged<T>`, `Option<Unchanged<T>>`, and tuples.

### 2. Contiguous dense slices (`dense` / `dense_mut`)
```rust
for (meta, positions, velocities) in query::<()>()
    .dense_mut::<(&mut Position, &Velocity)>(&mut world)
{
    for (p, v) in positions.iter_mut().zip(velocities.iter()) {
        p.0 += v.0;
    }
    let _first_id = meta.entity(0);
}
```
Yields maximal contiguous occupied runs (`<= 64` slots, never crossing holes).

### 3. 64-slot blocks (`blocks` / `blocks_mut`)
```rust
for mut block in query::<()>().blocks_mut::<(&mut Position, &Velocity)>(&mut world) {
    block.for_each(|(p, v)| {
        p.0 += v.0;
    });
}
```
Exposes `chunk()`, `block()`, `base_slot()`, `mask()`, `len()`, `is_empty()`, `is_full()`, `runs()`, `for_each()`, and `iter()`.

### 4. Existence & fast count (`exists` / `count`)
```rust
let any_enemies = query::<With<Enemy>>().exists(&world);
let enemy_count = query::<With<Enemy>>().count(&world); // O(blocks) popcnt
```

### 5. Exclusive structural traversal (`entities`)
```rust
for mut entity in query::<With<Enemy>>().entities(&mut world) {
    if entity.read::<Health>().0 <= 0 {
        entity.despawn();
    }
}
```

## Parallel Queries (`par_iter*`, `par_dense*`, `par_blocks*`)

Every sequential query mode has a parallel counterpart (`par_iter`, `par_iter_mut`, `par_dense`, `par_dense_mut`, `par_blocks`, `par_blocks_mut`) backed by a persistent `std` worker pool:

```rust
let total = query::<()>()
    .par_dense_mut::<(&mut Position, &Velocity)>(&mut world)
    .threads(4)       // optional thread cap (default: min(available, 8))
    .min_chunks(2)    // optional sequential fallback threshold
    .fold(
        || 0.0_f64,
        |acc, _meta, (pos, vel)| {
            let mut sum = acc;
            for (p, v) in pos.iter_mut().zip(vel.iter()) {
                p.0 += v.0;
                sum += p.0 as f64;
            }
            sum
        },
        |a, b| a + b, // merged in ascending chunk/segment order
    );
```

`.for_each(...)` and `.for_each_batch(...)` are also available on all 6 parallel handles.

## Filter-Driven Batch Operations

Mutate or despawn every entity matching `F` at the start of the call (entities spawned by hooks during the batch are never picked up):

```rust
let mut q = query::<With<Dead>>();
let added   = q.add_batch::<Shield>(&mut world);       // inserts Default where absent
let updated = q.set_batch(&mut world, Health(100));    // clones value onto matches
let deleted = q.delete_batch::<Shield>(&mut world);    // removes T from matches
let removed = q.despawn_batch(&mut world);             // 64-slot block fast path when eligible
```

`despawn_batch` uses a 64-slot block-mask fast path when hooks, tracking, and `Drop` components are absent, falling back to per-entity despawn otherwise.
