# Placement (Clusters & Entity Types)

`nagara_ecs` supports two-dimensional memory placement via **clusters** (`ClusterId`) and **entity types** (`EntityType` / `EntityTypeId`), grouping related entities into dedicated 256-slot segments.

## Clusters

Every world starts with `ClusterId::DEFAULT` (`0`). You can register additional clusters (for example, one per map region or streaming zone) and spawn directly into them:

```rust
let zone_a = world.register_cluster();
let e = world.spawn_id_in::<DefaultType, _>(zone_a, (Position(1.0, 2.0),));
let ids = world.spawn_batch_in::<DefaultType, _>(zone_a, items);

for cid in world.cluster_ids() {
    // inspect registered ClusterId values
}
```

## Entity Types

Define a typed placement bucket with a unique `ID` in `1..=255` (`0` is reserved for `EntityTypeId::DEFAULT`):

```rust
use nagara_ecs::{ClusterId, EntityType};

struct Projectile;
impl EntityType for Projectile {
    const ID: u8 = 1;
}

let ty_id = world.register_entity_type::<Projectile>();
let p = world.spawn_id_in::<Projectile, _>(ClusterId::DEFAULT, (Position(0.0, 0.0),));

// Or use the runtime EntityTypeId directly:
let p2 = world.spawn_id_in_type(ClusterId::DEFAULT, ty_id, (Position(0.0, 0.0),));
let batch = world.spawn_batch_in_type(ClusterId::DEFAULT, ty_id, items);
```

Because segments are owned by `(ClusterId, EntityTypeId)`, entities spawned with the same `(cluster, entity_type)` occupy contiguous slots in the same 256-slot segments, keeping queries cache-local even in large worlds.
