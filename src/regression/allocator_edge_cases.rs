//! Adversarial allocator, placement, accounting, and batch coverage.
//!
//! Covers chunks/segments, segment lifecycle, cluster/type placement,
//! accounting, exhaustion without mutation, and batch == per-entity equivalence.

use nagara_ecs::{
    ClusterId, Component, Entity, EntityIndexExhausted, EntityType, EntityTypeId, World,
    WorldConfig,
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

struct OtherTypeId7;
impl EntityType for OtherTypeId7 {
    const ID: u8 = 7;
}

struct ProbeTypeId7;
impl EntityType for ProbeTypeId7 {
    const ID: u8 = 7;
}

fn world_with(capacity: usize) -> World {
    world_with_clusters(capacity, 1)
}

fn world_with_clusters(capacity: usize, base_clusters: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters,
        })
        .types::<(Position, Velocity, Health)>()
        .build()
}

fn world() -> World {
    world_with(4096)
}

fn assert_conserved(world: &World) {
    assert_eq!(
        world.len() + world.free_slot_count() + world.retired_slot_count(),
        world.assigned_slot_count(),
        "live + free + retired must equal assigned"
    );
    assert_eq!(
        world.assigned_slot_count() + world.unassigned_slot_count(),
        world.capacity()
    );
    assert_eq!(world.capacity(), world.allocated_chunk_count() * 4096);
    assert!(world.assigned_slot_count() <= world.capacity());
}

/// A freed segment belongs to its own cluster: another cluster may not consume
/// the slots even when it needs a fresh segment of its own.
#[test]
fn freed_segment_is_not_handed_to_another_cluster() {
    let mut world = world_with(8192);
    let cluster_b = world.register_cluster();

    // Cluster 0 gets chunk 0.
    let a: Vec<_> = (0..256).map(|_| world.spawn_id(())).collect();
    // Cluster 1 gets chunk 1 and fills its first segment.
    for _ in 0..256 {
        world.spawn_id_in_type(cluster_b, EntityTypeId::DEFAULT, ());
    }
    assert_eq!(world.assigned_slot_count(), 512);

    // Free cluster 0's whole segment; it goes on cluster 0's free list.
    for entity in a {
        assert!(world.despawn(entity));
    }
    assert_eq!(world.free_slot_count(), 256);

    // Cluster 1's 257th spawn needs a second segment; it must come from its
    // own chunk, not cluster 0's free segment.
    let placed = world.spawn_id_in_type(cluster_b, EntityTypeId::DEFAULT, ());
    assert_eq!(
        placed.local_index(),
        4096 + 256,
        "cluster 1 consumed a segment freed by cluster 0"
    );
    assert_eq!(world.assigned_slot_count(), 768);
    assert_conserved(&world);
}

/// The default cluster/type and a registered type share a cluster but never a
/// live segment, and the local index order follows first assignment.
#[test]
fn default_and_registered_types_stay_in_distinct_segments() {
    let mut world = world_with(8192);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let mut handles = Vec::new();
    for _ in 0..300 {
        handles.push(world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(1.0),)));
        handles.push(world.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ()));
        handles.push(world.spawn_id_in_type(ClusterId::DEFAULT, enemy, (Health(2.0),)));
    }

    // 300 * 3 = 900 live slots; players use segments 0/1, default then occupies
    // the next free segment(s), and enemies follow. No slot is shared.
    let mut locals: Vec<u32> = handles.iter().map(|e| e.local_index()).collect();
    locals.sort_unstable();
    locals.dedup();
    assert_eq!(locals.len(), 900);
    assert_eq!(world.len(), 900);
    // Each of the three types needs two 256-slot segments.
    assert_eq!(world.assigned_slot_count(), 1536);
    assert_conserved(&world);
}

/// `set_batch` on a dead handle panics like `set`; no partial repair.
#[test]
#[should_panic(expected = "set: entity is not alive")]
fn set_batch_panics_on_a_dead_entity_like_set() {
    let mut world = world();
    let dead = world.spawn_id(());
    assert!(world.despawn(dead));
    world.set_batch([(dead, Position(1.0))]);
}

/// `remove_batch` on dead/stale/foreign handles yields `None` in input order.
#[test]
fn remove_batch_on_dead_and_foreign_handles_yields_none() {
    let mut world = world();
    let dead = world.spawn_id(());
    world.set(dead, Position(1.0));
    assert!(world.despawn(dead));

    let empty = world.spawn_id(());
    let mut foreign_world = world_with(4096);
    let foreign = foreign_world.spawn_id(());

    let removed = world.delete_batch::<Position>([dead, empty, foreign]);
    assert_eq!(removed, vec![None, None, None]);
}

/// Batch spawn must equal the per-entity sequence even when it runs out of
/// index space: both stop at the same prefix and leave the same state.
#[test]
fn spawn_batch_exhaustion_matches_per_entity_prefix() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let mut batched = world_with(4096);
    let mut single = world_with(4096);

    let batch_result = catch_unwind(AssertUnwindSafe(|| {
        batched.spawn_batch((0..4097).map(|i| (Position(i as f32),)))
    }));
    assert!(batch_result.is_err(), "spawning 4097 entities must panic");

    let single_result = catch_unwind(AssertUnwindSafe(|| {
        (0..4097)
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
    assert_conserved(&batched);

    // The surviving entities report the same values in both worlds.
    for local in 0..4096u32 {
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

/// Batch despawn over a mixture of live, duplicate, stale, and foreign handles
/// despawns each live handle once and reports the true count.
#[test]
fn despawn_batch_counts_unique_live_handles_only() {
    let mut world = world_with(4096);
    let entities = world.spawn_batch((0..300).map(|i| (Position(i as f32),)));

    assert!(world.despawn(entities[5]));
    assert!(world.despawn(entities[299]));

    let mut foreign_world = world_with(4096);
    let foreign = foreign_world.spawn_id(());

    let count = world.despawn_batch([
        entities[0],
        entities[0],
        entities[1],
        entities[5],
        entities[299],
        foreign,
    ]);
    assert_eq!(count, 2);
    assert_eq!(world.len(), 300 - 2 - 2);
    assert_conserved(&world);
}

/// Page allocation is lazy and never shrinks: despawn/reuse must not mint or
/// return pages, and chunk count never shrinks.
#[test]
fn page_and_chunk_counts_are_monotonic_across_despawn_and_reuse() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..300).map(|i| world.spawn_id((Position(i as f32),))).collect();
    assert_eq!(world.allocated_page_count(), 2);
    assert_eq!(world.allocated_chunk_count(), 1);

    for &entity in &entities {
        assert!(world.despawn(entity));
    }
    assert_eq!(world.allocated_page_count(), 2, "pages stay allocated");
    assert_eq!(world.allocated_chunk_count(), 1, "chunks stay allocated");

    for i in 0..300 {
        world.spawn_id((Position(i as f32),));
    }
    assert_eq!(world.allocated_page_count(), 2);
    assert_eq!(world.allocated_chunk_count(), 1);
    assert_conserved(&world);
}

/// Two types that share a chunk still isolate components across reuse.
#[test]
fn reassignment_does_not_leak_components_between_types() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let players: Vec<_> = (0..256)
        .map(|i| world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(i as f32), Velocity(1.0))))
        .collect();
    for &player in &players {
        assert!(world.despawn(player));
    }

    let enemies: Vec<_> = (0..256)
        .map(|i| world.spawn_id_in_type(ClusterId::DEFAULT, enemy, (Health(i as f32),)))
        .collect();
    for (i, &enemy) in enemies.iter().enumerate() {
        assert_eq!(enemy.local_index(), i as u32);
        assert_eq!(world.get::<Health>(enemy).map(|h| h.0), Some(i as f32));
        assert_eq!(world.get::<Position>(enemy), None);
        assert_eq!(world.get::<Velocity>(enemy), None);
    }
    assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&world).count(), 0);
    assert_eq!(world.assigned_slot_count(), 256);
    assert_conserved(&world);
}

/// A failed `try_spawn_in` on exhaustion must not register the entity type,
/// leaving world state unchanged.
#[test]
fn failed_try_spawn_in_does_not_register_its_entity_type() {
    let mut world = world_with(4096);
    for _ in 0..4096 {
        world.spawn_id(());
    }
    assert_eq!(
        world.try_spawn_id_in::<ProbeTypeId7, ()>(ClusterId::DEFAULT, ()),
        Err(EntityIndexExhausted)
    );

    // If the failed spawn registered `ProbeTypeId7` (id 7), this second type
    // with id 7 is rejected as a duplicate. A non-mutating failure lets it
    // register normally.
    world.register_entity_type::<OtherTypeId7>();
}

/// A failed `try_spawn_in_type` does not change any entity/segment accounting.
#[test]
fn failed_try_spawn_in_type_preserves_accounting() {
    let mut world = world_with(4096);
    for _ in 0..4096 {
        world.spawn_id(());
    }
    let before = (
        world.len(),
        world.capacity(),
        world.assigned_slot_count(),
        world.retired_slot_count(),
        world.free_slot_count(),
        world.unassigned_slot_count(),
        world.allocated_chunk_count(),
        world.allocated_page_count(),
    );
    assert_eq!(
        world.try_spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, (Position(1.0),)),
        Err(EntityIndexExhausted)
    );
    assert_eq!(
        (
            world.len(),
            world.capacity(),
            world.assigned_slot_count(),
            world.retired_slot_count(),
            world.free_slot_count(),
            world.unassigned_slot_count(),
            world.allocated_chunk_count(),
            world.allocated_page_count(),
        ),
        before
    );
    assert_conserved(&world);
}

/// When the last slot of a segment is freed, the segment must not be selected
/// again for its old type until it is reassigned; a spawn of that type must go
/// to a different segment and leave the freed segment available.
#[test]
fn freeing_a_segment_does_not_let_the_old_type_reuse_it_in_place() {
    let mut world = world_with(8192);
    let player = world.register_entity_type::<Player>();

    // Segment 0 for Player, segment 1 for Player.
    let players: Vec<_> = (0..300)
        .map(|_| world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(1.0),)))
        .collect();
    assert_eq!(world.assigned_slot_count(), 512);
    let _second_segment_first = players[256];

    // Empty segment 0 only.
    for &player in &players[..256] {
        assert!(world.despawn(player));
    }
    assert_eq!(world.len(), 44);
    // Segment 0 is entirely free (256) and segment 1 has 212 free slots.
    assert_eq!(world.free_slot_count(), 468);

    // Player still has live entities in segment 1, so the next player spawn must
    // fill segment 1's free slots, not consume segment 0.
    let next = world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(2.0),));
    assert_eq!(next.local_index(), 300);
    assert_conserved(&world);
}

/// Query iteration follows local index order across segments, types, and a
/// batch despawn, with no double visit.
#[test]
fn query_order_is_deterministic_across_types_and_segments() {
    let mut world = world_with(8192);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let mut expected = Vec::new();
    for i in 0..300usize {
        let e = world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(i as f32), Velocity(1.0)));
        expected.push((e.local_index(), i as f32));
        let e = world.spawn_id_in_type(ClusterId::DEFAULT, enemy, (Position(i as f32 + 0.5), Velocity(2.0)));
        expected.push((e.local_index(), i as f32 + 0.5));
    }
    expected.sort_by_key(|(local, _)| *local);

    let seen: Vec<(u32, f32)> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&world)
        .map(|(e, p, _)| (e.local_index(), p.0))
        .collect();
    assert_eq!(seen, expected);

    let mut visited = Vec::new();
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut world).for_each(|(e, p, v)| {
        visited.push(e.local_index());
        p.0 += v.0;
    });
    let expected_locals: Vec<u32> = expected.iter().map(|(local, _)| *local).collect();
    assert_eq!(visited, expected_locals);

    // Re-run: identical order, and no duplicate visit.
    let seen_again: Vec<u32> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&world)
        .map(|(e, _, _)| e.local_index())
        .collect();
    assert_eq!(seen_again, expected_locals);
    assert_conserved(&world);
}

/// A type never borrows the free slots of another type's live segment; a new
/// type gets its own segment.
#[test]
fn a_type_does_not_share_a_partially_free_segment_with_another_type() {
    let mut world = world_with(8192);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let players: Vec<_> = (0..256)
        .map(|_| world.spawn_id_in_type(ClusterId::DEFAULT, player, ()))
        .collect();
    // Leave only players[0] alive in segment 0: 255 free slots there.
    for &player in &players[1..] {
        assert!(world.despawn(player));
    }
    assert_eq!(world.free_slot_count(), 255);

    let enemy_entity = world.spawn_id_in_type(ClusterId::DEFAULT, enemy, ());
    assert_eq!(
        enemy_entity.local_index(),
        256,
        "enemy borrowed a free slot from the player segment"
    );
    let next_player = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());
    assert_eq!(next_player.local_index(), 1, "player must fill its own segment");
    assert_conserved(&world);
}

/// Handles for the old type die when their segment is reassigned.
#[test]
fn handles_from_the_previous_type_are_stale_after_reassignment() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let players: Vec<_> = (0..256)
        .map(|_| world.spawn_id_in_type(ClusterId::DEFAULT, player, ()))
        .collect();
    for &player in &players {
        assert!(world.despawn(player));
    }
    let enemies: Vec<_> = (0..256)
        .map(|_| world.spawn_id_in_type(ClusterId::DEFAULT, enemy, ()))
        .collect();

    for (old, new) in players.iter().zip(&enemies) {
        assert_eq!(old.local_index(), new.local_index());
        assert_ne!(old.generation(), new.generation());
        assert!(!world.is_alive(*old));
        assert_eq!(world.resolve(*old), None);
        assert!(!world.despawn(*old));
        assert!(world.is_alive(*new));
    }
    assert_eq!(world.len(), 256);
    assert_conserved(&world);
}

/// Randomized structural ops across two clusters and two types match a
/// brute-force model: len, liveness, conservation, and query contents.
#[test]
fn randomized_multi_cluster_placement_matches_a_model() {
    #[derive(Clone, Copy, Debug)]
    enum Kind {
        Player,
        Enemy,
    }

    let mut world = world_with(8192);
    let cluster_b = world.register_cluster();
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    // Model: (entity, kind, position value)
    let mut model: Vec<(Entity, Kind, Option<f32>)> = Vec::new();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut seen_locals = std::collections::HashSet::new();

    for step in 0..800usize {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let r = state;

        match r % 8 {
            0 | 1 | 2 => {
                let local = (r >> 8) as usize % (256 * 6);
                let cluster = if local % 2 == 0 { ClusterId::DEFAULT } else { cluster_b };
                let kind = if local % 3 == 0 { Kind::Enemy } else { Kind::Player };
                let value = (r % 97) as f32;
                let entity = match kind {
                    Kind::Player => {
                        world.spawn_id_in_type(cluster, player, (Position(value), Velocity(1.0)))
                    }
                    Kind::Enemy => {
                        world.spawn_id_in_type(cluster, enemy, (Position(value), Velocity(2.0)))
                    }
                };
                assert!(world.is_alive(entity));
                assert!(
                    seen_locals.insert(entity.local_index()),
                    "a live local index was handed out twice at step {step}"
                );
                model.push((entity, kind, Some(value)));
            }
            3 => {
                if !model.is_empty() {
                    let i = ((r >> 16) as usize) % model.len();
                    let (entity, _, _) = model.swap_remove(i);
                    assert!(world.despawn(entity), "model-live entity must destroy");
                    assert!(!world.is_alive(entity));
                    seen_locals.remove(&entity.local_index());
                }
            }
            4 => {
                if !model.is_empty() {
                    let i = ((r >> 24) as usize) % model.len();
                    let (entity, kind, value) = model[i];
                    let _ = kind;
                    let next = (r % 89) as f32;
                    let previous = world.set(entity, Position(next)).map(|p| p.0);
                    assert_eq!(previous, value);
                    model[i].2 = Some(next);
                }
            }
            5 => {
                if !model.is_empty() {
                    let i = ((r >> 32) as usize) % model.len();
                    let (entity, _, value) = model[i];
                    let removed = world.remove::<Position>(entity).map(|p| p.0);
                    assert_eq!(removed, value);
                    model[i].2 = None;
                }
            }
            6 => {
                // Despawn a batch that mixes live and stale handles.
                if model.len() >= 2 {
                    let i = ((r >> 40) as usize) % (model.len() - 1);
                    let (a, _, _) = model[i];
                    let (b, _, _) = model[i + 1];
                    let stale = Entity::new(world.id(), a.local_index(), a.generation() + 1);
                    let n = world.despawn_batch([a, a, b, stale]);
                    assert_eq!(n, 2);
                    let mut removed = vec![a, b];
                    removed.sort_by_key(|e| e.local_index());
                    model.retain(|(e, _, _)| !removed.contains(e));
                    seen_locals.remove(&a.local_index());
                    seen_locals.remove(&b.local_index());
                }
            }
            _ => {
                // A foreign/stale remove must be a no-op.
                let stale = Entity::new(world.id(), 999, 0);
                assert_eq!(world.remove::<Position>(stale), None);
            }
        }

        assert_eq!(world.len(), model.len(), "len drifted at step {step}");
        assert_eq!(seen_locals.len(), model.len(), "local index collision at step {step}");
        assert_conserved(&world);

        for (entity, _, _) in &model {
            assert!(world.is_alive(*entity), "live model entity died at step {step}");
        }

        let mut expected: Vec<(u32, f32)> = model
            .iter()
            .filter_map(|(e, _, value)| value.map(|v| (e.local_index(), v)))
            .collect();
        expected.sort_by_key(|(local, _)| *local);

        let actual: Vec<(u32, f32)> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&world)
            .map(|(e, p, _)| (e.local_index(), p.0))
            .collect();
        assert_eq!(actual, expected, "query mismatch at step {step}");

        let mut mutated: Vec<u32> = Vec::new();
        nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut world).for_each(|(e, _p, _v)| {
            mutated.push(e.local_index());
        });
        let expected_locals: Vec<u32> = expected.iter().map(|(local, _)| *local).collect();
        assert_eq!(mutated, expected_locals, "mutable tuple order at step {step}");
    }
}

/// A chunk consumed by one cluster is unavailable to another; failure leaves
/// accounting unchanged.
#[test]
fn multi_cluster_chunk_budget_is_global_and_exhaustion_is_clean() {
    let mut world = world_with(4096);
    let cluster_b = world.register_cluster();

    for _ in 0..4096 {
        world.spawn_id_in_type(cluster_b, EntityTypeId::DEFAULT, ());
    }
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 4096);

    let before = (
        world.len(),
        world.capacity(),
        world.assigned_slot_count(),
        world.free_slot_count(),
        world.unassigned_slot_count(),
    );
    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));
    assert_eq!(
        world.try_spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ()),
        Err(EntityIndexExhausted)
    );
    assert_eq!(
        (
            world.len(),
            world.capacity(),
            world.assigned_slot_count(),
            world.free_slot_count(),
            world.unassigned_slot_count(),
        ),
        before
    );
    assert_conserved(&world);
}

/// Chunks stay lazy when `base_clusters` reserves ids; a newly registered
/// cluster allocates its own chunk on first use.
#[test]
fn register_cluster_after_base_clusters_allocates_its_own_chunk() {
    let mut world = world_with_clusters(8192, 2);
    assert_eq!(world.capacity(), 0);

    let in_cluster_one = world.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
    assert_eq!(in_cluster_one.local_index(), 0);

    // Ids below `base_clusters` are reserved, so registration continues past
    // them; the handle returned here is the only one this API can express.
    let next = world.register_cluster();
    assert_ne!(next, ClusterId::DEFAULT);
    let placed = world.spawn_id_in_type(next, EntityTypeId::DEFAULT, ());
    assert_eq!(placed.local_index(), 4096);
    assert_eq!(world.capacity(), 8192);
    assert_conserved(&world);
}

struct LastType;
impl EntityType for LastType {
    const ID: u8 = 255;
}

/// Entity-type id 255 is a valid user id and gets its own segment.
#[test]
fn entity_type_id_255_is_valid_and_distinct() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let last = world.register_entity_type::<LastType>();
    assert_ne!(player, last);

    let a = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());
    let b = world.spawn_id_in_type(ClusterId::DEFAULT, last, ());
    assert_eq!(a.local_index(), 0);
    assert_eq!(b.local_index(), 256);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_conserved(&world);
}

/// Repeatedly emptying and reassigning the same segment between two types must
/// keep generations monotonic, values cleared, and accounting stable.
#[test]
fn repeated_segment_reassignment_between_types_is_stable() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    for cycle in 0..50u32 {
        let players = cycle % 2 == 0;
        let entity_type = if players { player } else { enemy };
        let entities: Vec<_> = (0..256)
            .map(|i| {
                let value = i as f32 + cycle as f32;
                if players {
                    world.spawn_id_in_type(ClusterId::DEFAULT, entity_type, (Position(value),))
                } else {
                    world.spawn_id_in_type(ClusterId::DEFAULT, entity_type, (Health(value),))
                }
            })
            .collect();

        for (i, &entity) in entities.iter().enumerate() {
            assert_eq!(entity.local_index(), i as u32);
            let value = i as f32 + cycle as f32;
            if players {
                assert_eq!(world.get::<Position>(entity).map(|p| p.0), Some(value));
                assert!(!world.has::<Health>(entity), "stale Health at cycle {cycle}");
            } else {
                assert_eq!(world.get::<Health>(entity).map(|h| h.0), Some(value));
                assert!(!world.has::<Position>(entity), "stale Position at cycle {cycle}");
            }
        }
        // The previous type's query is empty after the reassignment.
        if players {
            assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Health, &Health)>(&world).count(), 0);
        } else {
            assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Position, &Position)>(&world).count(), 0);
        }

        for &entity in &entities {
            assert!(world.despawn(entity));
        }
        assert_eq!(world.len(), 0);
        assert_eq!(world.assigned_slot_count(), 256);
        assert_eq!(world.free_slot_count(), 256);
        assert_eq!(world.retired_slot_count(), 0);
        assert_conserved(&world);
    }
}
