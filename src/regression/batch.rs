//! Batch structural operations against the per-entity oracle.
//!
//! Batch operations must produce the same handles, values, and accounting as
//! the same sequence of single-entity calls.

use nagara_ecs::{
    Bundle, BundleTarget, ClusterId, Component, Entity, EntityType, EntityTypeId, World, WorldConfig,
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Velocity(f32);
impl Component for Velocity {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Health(f32);
impl Component for Health {}

struct Player;
impl EntityType for Player {
    const ID: u8 = 1;
}

struct Enemy;
impl EntityType for Enemy {
    const ID: u8 = 2;
}

struct CustomBundle(f32);
impl Bundle for CustomBundle {
    fn spawn_into(self, target: &mut BundleTarget<'_>) {
        target.set(Position(self.0));
    }
}

fn world() -> World {
    World::builder()
        .types::<(Position, Velocity, Health)>()
        .build()
}

fn world_with(config: WorldConfig) -> World {
    World::builder()
        .config(config)
        .types::<(Position, Velocity, Health)>()
        .build()
}

fn local_handles(entities: &[Entity]) -> Vec<(u32, u32)> {
    entities
        .iter()
        .map(|entity| (entity.local_index(), entity.generation()))
        .collect()
}

fn assert_accounting_matches(left: &World, right: &World) {
    assert_eq!(left.len(), right.len());
    assert_eq!(left.capacity(), right.capacity());
    assert_eq!(left.assigned_slot_count(), right.assigned_slot_count());
    assert_eq!(left.retired_slot_count(), right.retired_slot_count());
    assert_eq!(left.free_slot_count(), right.free_slot_count());
    assert_eq!(left.unassigned_slot_count(), right.unassigned_slot_count());
    assert_eq!(left.allocated_chunk_count(), right.allocated_chunk_count());
}

#[test]
fn spawn_batch_matches_per_entity() {
    let mut batched = world();
    let mut single = world();

    let batch_entities = batched.spawn_batch(
        (0..1000).map(|index| (Position(index as f32), Velocity(index as f32 * 0.5))),
    );
    let single_entities: Vec<_> = (0..1000)
        .map(|index| single.spawn_id((Position(index as f32), Velocity(index as f32 * 0.5))))
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    assert_accounting_matches(&batched, &single);

    for (batched_entity, single_entity) in batch_entities.iter().zip(&single_entities) {
        assert_eq!(
            batched.get::<Position>(*batched_entity),
            single.get::<Position>(*single_entity)
        );
        assert_eq!(
            batched.get::<Velocity>(*batched_entity),
            single.get::<Velocity>(*single_entity)
        );
    }
}

#[test]
fn spawn_batch_across_block_segment_and_chunk_boundaries_matches_per_entity() {
    let config = WorldConfig {
        entity_capacity: 8192,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);

    // 4200 straddles 65 full blocks, 16 full segments, and the first chunk.
    let count = 4200usize;
    let batch_entities =
        batched.spawn_batch((0..count).map(|index| (Position(index as f32), Velocity(-(index as f32)))));
    let single_entities: Vec<_> = (0..count)
        .map(|index| single.spawn_id((Position(index as f32), Velocity(-(index as f32)))))
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    assert_accounting_matches(&batched, &single);
    assert_eq!(batched.allocated_page_count(), single.allocated_page_count());

    for (index, (batched_entity, single_entity)) in
        batch_entities.iter().zip(&single_entities).enumerate()
    {
        assert_eq!(
            batched.get::<Position>(*batched_entity),
            single.get::<Position>(*single_entity),
            "position drifted at {index}"
        );
        assert_eq!(
            batched.get::<Velocity>(*batched_entity),
            single.get::<Velocity>(*single_entity),
            "velocity drifted at {index}"
        );
    }
}

#[test]
fn spawn_batch_fused_and_duplicate_component_bundles_match_per_entity() {
    let mut batched = world();
    let mut single = world();

    let batch_fused = batched.spawn_batch((0..300).map(|i| (Position(i as f32), Velocity(-(i as f32)))));
    let single_fused: Vec<_> = (0..300)
        .map(|i| single.spawn_id((Position(i as f32), Velocity(-(i as f32)))))
        .collect();
    assert_eq!(local_handles(&batch_fused), local_handles(&single_fused));
    for (batched_entity, single_entity) in batch_fused.iter().zip(&single_fused) {
        assert_eq!(
            batched.get::<Position>(*batched_entity),
            single.get::<Position>(*single_entity)
        );
        assert_eq!(
            batched.get::<Velocity>(*batched_entity),
            single.get::<Velocity>(*single_entity)
        );
    }

    let mut batched_dup = world();
    let mut single_dup = world();
    let batch_dup = batched_dup.spawn_batch((0..128).map(|i| (Position(i as f32), Position((i + 1) as f32))));
    let single_dup_entities: Vec<_> = (0..128)
        .map(|i| single_dup.spawn_id((Position(i as f32), Position((i + 1) as f32))))
        .collect();
    assert_eq!(local_handles(&batch_dup), local_handles(&single_dup_entities));
    for (batched_entity, single_entity) in batch_dup.iter().zip(&single_dup_entities) {
        // The second write wins, exactly as repeated `set` calls do.
        assert_eq!(
            batched_dup.get::<Position>(*batched_entity),
            single_dup.get::<Position>(*single_entity)
        );
    }
}

#[test]
fn spawn_batch_external_bundle_uses_the_per_entity_fallback() {
    let mut batched = world();
    let mut single = world();

    let batch_entities =
        batched.spawn_batch((0..128).map(|i| CustomBundle(1000.0 + i as f32)));
    let single_entities: Vec<_> = (0..128)
        .map(|i| single.spawn_id(CustomBundle(1000.0 + i as f32)))
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    for (batched_entity, single_entity) in batch_entities.iter().zip(&single_entities) {
        assert_eq!(
            batched.get::<Position>(*batched_entity),
            single.get::<Position>(*single_entity)
        );
    }
}

#[test]
fn set_batch_duplicate_entities_match_per_entity() {
    let mut batched = world();
    let mut single = world();
    let batched_entity = batched.spawn_id(());
    let single_entity = single.spawn_id(());

    let batch_previous = batched.set_batch([
        (batched_entity, Position(1.0)),
        (batched_entity, Position(2.0)),
        (batched_entity, Position(3.0)),
    ]);
    let single_previous = [
        single.set(single_entity, Position(1.0)),
        single.set(single_entity, Position(2.0)),
        single.set(single_entity, Position(3.0)),
    ];

    assert_eq!(batch_previous, single_previous);
    assert_eq!(batch_previous, vec![None, Some(Position(1.0)), Some(Position(2.0))]);
    assert_eq!(
        batched.get::<Position>(batched_entity),
        single.get::<Position>(single_entity)
    );
    assert_eq!(batched.get::<Position>(batched_entity).as_deref().as_deref(), Some(&Position(3.0)));
}

#[test]
fn spawn_batch_in_type_across_chunk_boundary_matches_per_entity() {
    let config = WorldConfig {
        entity_capacity: 8192,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);
    let batched_type = batched.register_entity_type::<Player>();
    let single_type = single.register_entity_type::<Player>();

    let batch_entities = batched.spawn_batch_in_type(
        ClusterId::DEFAULT,
        batched_type,
        (0..4200).map(|i| (Health(i as f32),)),
    );
    let single_entities: Vec<_> = (0..4200)
        .map(|i| single.spawn_id_in_type(ClusterId::DEFAULT, single_type, (Health(i as f32),)))
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    assert_accounting_matches(&batched, &single);
    assert_eq!(batched.allocated_page_count(), single.allocated_page_count());
}

#[test]
fn spawn_batch_exhaustion_across_chunks_matches_per_entity_prefix() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let config = WorldConfig {
        entity_capacity: 8192,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);

    let batch_result = catch_unwind(AssertUnwindSafe(|| {
        batched.spawn_batch((0..8193).map(|i| (Position(i as f32),)))
    }));
    assert!(batch_result.is_err(), "spawning past capacity must panic");

    let single_result = catch_unwind(AssertUnwindSafe(|| {
        (0..8193)
            .map(|i| single.spawn_id((Position(i as f32),)))
            .collect::<Vec<_>>()
    }));
    assert!(single_result.is_err());

    assert_eq!(batched.len(), single.len());
    assert_eq!(batched.capacity(), single.capacity());
    assert_eq!(batched.assigned_slot_count(), single.assigned_slot_count());
    assert_eq!(batched.free_slot_count(), single.free_slot_count());
    assert_eq!(batched.retired_slot_count(), single.retired_slot_count());
    assert_eq!(batched.allocated_page_count(), single.allocated_page_count());
    assert_accounting_matches(&batched, &single);

    for local in 0..8192u32 {
        let batch_handle = Entity::new(batched.id(), local, 0);
        let single_handle = Entity::new(single.id(), local, 0);
        assert!(batched.is_alive(batch_handle), "local {local} missing");
        assert_eq!(
            batched.get::<Position>(batch_handle),
            single.get::<Position>(single_handle),
            "local {local} value drifted"
        );
    }
}

#[test]
fn set_batch_applies_prior_sets_before_a_dead_entity_panic() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let mut batched = world();
    let mut single = world();
    let batched_live = batched.spawn_id(());
    let single_live = single.spawn_id(());
    let batched_dead = batched.spawn_id(());
    let single_dead = single.spawn_id(());
    assert!(batched.despawn(batched_dead));
    assert!(single.despawn(single_dead));

    let batch_result = catch_unwind(AssertUnwindSafe(|| {
        batched.set_batch([
            (batched_live, Position(1.0)),
            (batched_dead, Position(2.0)),
        ])
    }));
    let single_result = catch_unwind(AssertUnwindSafe(|| {
        single.set(single_live, Position(1.0));
        single.set(single_dead, Position(2.0));
    }));
    assert!(batch_result.is_err());
    assert!(single_result.is_err());
    assert_eq!(
        batched.get::<Position>(batched_live),
        single.get::<Position>(single_live)
    );
    assert_eq!(batched.get::<Position>(batched_live).as_deref().as_deref(), Some(&Position(1.0)));
}

#[test]
fn spawn_batch_partial_run_matches_per_entity_prefix() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let config = WorldConfig {
        entity_capacity: 4096,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);

    let batched_seed = batched.spawn_batch((0..4096).map(|i| (Position(i as f32),)));
    let single_seed: Vec<_> = (0..4096)
        .map(|i| single.spawn_id((Position(i as f32),)))
        .collect();
    // Free a sparse set of slots so the next run cannot satisfy a full chunk.
    for index in (0..4096).step_by(41).take(100) {
        assert!(batched.despawn(batched_seed[index]));
        assert!(single.despawn(single_seed[index]));
    }

    let batch_result = catch_unwind(AssertUnwindSafe(|| {
        batched.spawn_batch((0..200).map(|i| (Position(10_000.0 + i as f32),)))
    }));
    let single_result = catch_unwind(AssertUnwindSafe(|| {
        (0..200)
            .map(|i| single.spawn_id((Position(10_000.0 + i as f32),)))
            .collect::<Vec<_>>()
    }));
    assert!(batch_result.is_err());
    assert!(single_result.is_err());

    assert_accounting_matches(&batched, &single);
    assert_eq!(batched.allocated_page_count(), single.allocated_page_count());

    let batched_values: Vec<(u32, f32)> = nagara_ecs::query::<()>().iter::<(Entity, &Position)>(&batched)
        .map(|(entity, position)| (entity.local_index(), position.0))
        .collect();
    let single_values: Vec<(u32, f32)> = nagara_ecs::query::<()>().iter::<(Entity, &Position)>(&single)
        .map(|(entity, position)| (entity.local_index(), position.0))
        .collect();
    assert_eq!(batched_values, single_values);
}

#[test]
fn spawn_batch_in_type_matches_per_entity_and_keeps_types_separate() {
    let config = WorldConfig {
        entity_capacity: 8192,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);

    let batch_cluster = batched.register_cluster();
    let single_cluster = single.register_cluster();
    let batch_player = batched.register_entity_type::<Player>();
    let single_player = single.register_entity_type::<Player>();
    let batch_enemy = batched.register_entity_type::<Enemy>();
    let single_enemy = single.register_entity_type::<Enemy>();

    let batch_players = batched.spawn_batch_in_type(
        batch_cluster,
        batch_player,
        (0..300).map(|index| (Position(index as f32),)),
    );
    let single_players: Vec<_> = (0..300)
        .map(|index| single.spawn_id_in_type(single_cluster, single_player, (Position(index as f32),)))
        .collect();

    let batch_enemies = batched.spawn_batch_in_type(
        batch_cluster,
        batch_enemy,
        (0..300).map(|index| (Health(index as f32),)),
    );
    let single_enemies: Vec<_> = (0..300)
        .map(|index| single.spawn_id_in_type(single_cluster, single_enemy, (Health(index as f32),)))
        .collect();

    assert_eq!(local_handles(&batch_players), local_handles(&single_players));
    assert_eq!(local_handles(&batch_enemies), local_handles(&single_enemies));
    assert_accounting_matches(&batched, &single);

    assert_eq!(batch_players[0].local_index(), 0);
    assert_eq!(batch_players[299].local_index(), 299);
    assert_eq!(batch_enemies[0].local_index(), 512);
    assert_eq!(batch_enemies[299].local_index(), 512 + 299);
}

#[test]
fn spawn_batch_in_registers_the_typed_entity() {
    let mut batched = world();
    let mut single = world();

    let batch_entities =
        batched.spawn_batch_in::<Player, _>(ClusterId::DEFAULT, (0..4).map(|_| ()));
    let single_entities: Vec<_> = (0..4)
        .map(|_| single.spawn_id_in::<Player, ()>(ClusterId::DEFAULT, ()))
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    assert_accounting_matches(&batched, &single);
}

#[test]
fn set_remove_and_despawn_batch_match_per_entity() {
    let mut batched = world();
    let mut single = world();

    let batch_entities = batched.spawn_batch((0..500).map(|_| ()));
    let single_entities = single.spawn_batch((0..500).map(|_| ()));

    let batch_inserted = batched.set_batch(
        batch_entities
            .iter()
            .enumerate()
            .map(|(index, &entity)| (entity, Position(index as f32))),
    );
    let single_inserted: Vec<_> = single_entities
        .iter()
        .enumerate()
        .map(|(index, &entity)| single.set(entity, Position(index as f32)))
        .collect();
    assert_eq!(batch_inserted, single_inserted);
    assert!(batch_inserted.iter().all(Option::is_none));

    let replacements = (0..500).map(|index| (index * 2) as f32);
    let batch_replaced = batched.set_batch(
        batch_entities
            .iter()
            .zip(replacements.clone())
            .map(|(&entity, value)| (entity, Position(value))),
    );
    let single_replaced: Vec<_> = single_entities
        .iter()
        .zip(replacements)
        .map(|(&entity, value)| single.set(entity, Position(value)))
        .collect();
    assert_eq!(batch_replaced, single_replaced);

    let remove_indices = [0usize, 1, 7, 64, 255, 499, 499];
    let batch_removed = batched.delete_batch::<Position>(
        remove_indices.iter().map(|&index| batch_entities[index]),
    );
    let single_removed: Vec<_> = remove_indices
        .iter()
        .map(|&index| single.remove::<Position>(single_entities[index]))
        .collect();
    assert_eq!(batch_removed, single_removed);

    let mut foreign_world = world();
    let foreign = foreign_world.spawn_id(());
    let batch_despawned = batched.despawn_batch([
        batch_entities[0],
        batch_entities[0],
        batch_entities[10],
        foreign,
    ]);
    let single_despawned = single.despawn_batch([
        single_entities[0],
        single_entities[0],
        single_entities[10],
        foreign,
    ]);
    assert_eq!(batch_despawned, 2);
    assert_eq!(batch_despawned, single_despawned);
    assert_accounting_matches(&batched, &single);

    for (batched_entity, single_entity) in batch_entities.iter().zip(&single_entities) {
        assert_eq!(
            batched.get::<Position>(*batched_entity),
            single.get::<Position>(*single_entity)
        );
    }
}

#[test]
fn despawn_batch_clears_slots_before_reuse() {
    let mut world = world();
    let entities = world.spawn_batch((0..256).map(|index| (Position(index as f32),)));
    assert!(world.get::<Position>(entities[255]).is_some());

    assert_eq!(world.despawn_batch(entities.iter().copied()), 256);
    assert_eq!(world.len(), 0);
    assert_eq!(world.free_slot_count(), 256);

    let reused = world.spawn_id(());
    assert_eq!(reused.local_index(), entities[0].local_index());
    assert_eq!(reused.generation(), entities[0].generation() + 1);
    assert_eq!(world.get::<Position>(reused), None);
}

#[test]
fn batch_placement_matches_per_entity_on_entity_types() {
    let config = WorldConfig {
        entity_capacity: 4096,
        base_clusters: 1,
    };
    let mut batched = world_with(config);
    let mut single = world_with(config);

    let batch_player = batched.register_entity_type::<Player>();
    let single_player = single.register_entity_type::<Player>();

    let batch_entities = batched.spawn_batch_in_type(
        ClusterId::DEFAULT,
        batch_player,
        (0..5).map(|index| (Position(index as f32),)),
    );
    let single_entities: Vec<_> = (0..5)
        .map(|index| {
            single.spawn_id_in_type(ClusterId::DEFAULT, single_player, (Position(index as f32),))
        })
        .collect();

    assert_eq!(local_handles(&batch_entities), local_handles(&single_entities));
    assert_eq!(batch_entities[0].local_index(), 0);
    assert_eq!(batch_entities[4].local_index(), 4);
    assert_eq!(batched.assigned_slot_count(), 256);
    assert_eq!(single.assigned_slot_count(), 256);
}

#[test]
fn default_entity_type_handle_is_the_default_spawn() {
    let mut world = world();
    let empty = world.spawn_id(());
    let explicit = world.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
    let spawned = world.spawn_id(());

    assert_eq!(empty.local_index(), 0);
    assert_eq!(explicit.local_index(), 1);
    assert_eq!(spawned.local_index(), 2);
}
