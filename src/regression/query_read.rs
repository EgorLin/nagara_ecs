//! Read-only query core through the public API.
//!
//! The oracle is built from live handles and `EntityRef::get`; the query must match
//! it in ascending local-index order for every shape.

use nagara_ecs::{Component, Entity, World, WorldConfig};

#[derive(Debug, Clone, Copy, PartialEq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct B(i32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct C(i32);
impl Component for C {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Unregistered(i32);
impl Component for Unregistered {}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(A, B, C)>()
        .build()
}

fn sorted_live(world: &World, tracked: &[Entity]) -> Vec<Entity> {
    let mut live: Vec<_> = tracked
        .iter()
        .copied()
        .filter(|entity| world.is_alive(*entity))
        .collect();
    live.sort_by_key(|entity| entity.local_index());
    live
}

fn oracle_a(world: &World, live: &[Entity]) -> Vec<(Entity, i32)> {
    live.iter()
        .copied()
        .filter_map(|entity| world.get::<A>(entity).map(|a| (entity, a.0)))
        .collect()
}

fn oracle_ab(world: &World, live: &[Entity]) -> Vec<(Entity, (i32, i32))> {
    live.iter()
        .copied()
        .filter_map(|entity| {
            Some((entity, (world.get::<A>(entity)?.0, world.get::<B>(entity)?.0)))
        })
        .collect()
}

fn oracle_abc(world: &World, live: &[Entity]) -> Vec<(Entity, (i32, i32, i32))> {
    live.iter()
        .copied()
        .filter_map(|entity| {
            Some((
                entity,
                (
                    world.get::<A>(entity)?.0,
                    world.get::<B>(entity)?.0,
                    world.get::<C>(entity)?.0,
                ),
            ))
        })
        .collect()
}

fn oracle_optional_a(world: &World, live: &[Entity]) -> Vec<(Entity, Option<i32>)> {
    live.iter()
        .copied()
        .map(|entity| (entity, world.get::<A>(entity).map(|a| a.0)))
        .collect()
}

fn assert_world_queries(world: &World, tracked: &[Entity]) {
    let live = sorted_live(world, tracked);
    let a_oracle = oracle_a(world, &live);
    let ab_oracle = oracle_ab(world, &live);
    let abc_oracle = oracle_abc(world, &live);
    let optional_oracle = oracle_optional_a(world, &live);

    let a_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();
    assert_eq!(a_entities, a_oracle, "&A with Entity");

    let a_values: Vec<_> = nagara_ecs::query::<()>().iter::<&A>(&world).map(|a| a.0).collect();
    assert_eq!(
        a_values,
        a_oracle.iter().map(|(_, value)| *value).collect::<Vec<_>>(),
        "&A values"
    );

    let mut q = nagara_ecs::query::<()>();
    let mut a_query = q.iter::<&A>(&world);
    let via_iter: Vec<_> = a_query.by_ref().map(|a| a.0).collect();
    assert_eq!(via_iter, a_values, "Iterator::by_ref");

    let ab_values: Vec<_> = nagara_ecs::query::<()>().iter::<(&A, &B)>(&world).map(|(a, b)| (a.0, b.0)).collect();
    assert_eq!(
        ab_values,
        ab_oracle
            .iter()
            .map(|(_, value)| *value)
            .collect::<Vec<_>>(),
        "(&A, &B) values"
    );

    let ab_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity, (a.0, b.0)))
        .collect();
    assert_eq!(ab_entities, ab_oracle, "(Entity, &A, &B)");

    let abc_values: Vec<_> = nagara_ecs::query::<()>().iter::<(&A, &B, &C)>(&world)
        .map(|(a, b, c)| (a.0, b.0, c.0))
        .collect();
    assert_eq!(
        abc_values,
        abc_oracle
            .iter()
            .map(|(_, value)| *value)
            .collect::<Vec<_>>(),
        "(&A, &B, &C) values"
    );

    let abc_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A, &B, &C)>(&world)
        .map(|(entity, a, b, c)| (entity, (a.0, b.0, c.0)))
        .collect();
    assert_eq!(abc_entities, abc_oracle, "(Entity, &A, &B, &C)");

    let optional_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity, a.map(|a| a.0)))
        .collect();
    assert_eq!(optional_entities, optional_oracle, "(Entity, Option<&A>)");

    let entities: Vec<_> = nagara_ecs::query::<()>().iter::<Entity>(&world).collect();
    assert_eq!(entities, live, "Entity-only query");
    assert_eq!(nagara_ecs::query::<()>().iter::<()>(&world).count(), live.len(), "unit query");

    let duplicate_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A, &A)>(&world)
        .map(|(entity, first, second)| (entity, (first.0, second.0)))
        .collect();
    let duplicate_oracle: Vec<_> = a_oracle
        .iter()
        .map(|(entity, value)| (*entity, (*value, *value)))
        .collect();
    assert_eq!(duplicate_entities, duplicate_oracle, "duplicate &A read");

    let one_tuple: Vec<_> = nagara_ecs::query::<()>().iter::<(&A,)>(&world).map(|(a,)| a.0).collect();
    assert_eq!(
        one_tuple,
        a_oracle.iter().map(|(_, value)| *value).collect::<Vec<_>>(),
        "one-element tuple"
    );

    let duplicate_values: Vec<_> = nagara_ecs::query::<()>().iter::<(&A, &A)>(&world)
        .map(|(first, second)| (first.0, second.0))
        .collect();
    assert_eq!(
        duplicate_values,
        a_oracle
            .iter()
            .map(|(_, value)| (*value, *value))
            .collect::<Vec<_>>(),
        "duplicate &A tuple"
    );
}

#[test]
fn dense_sparse_and_modular_worlds_match_the_oracle() {
    let mut world = world_with(8192);
    let mut tracked = Vec::new();
    for index in 0..1024 {
        let entity = world.spawn_id(());
        world.set(entity, A(index));
        world.set(entity, B(index * 2));
        world.set(entity, C(index * 3));
        tracked.push(entity);
    }
    assert_world_queries(&world, &tracked);

    let mut world = world_with(8192);
    let mut tracked = Vec::new();
    for index in 0..1024 {
        let entity = world.spawn_id(());
        if index % 2 == 0 {
            world.set(entity, A(index));
        }
        if index % 10 == 0 {
            world.set(entity, B(index * 2));
        }
        if index % 100 == 0 {
            world.set(entity, C(index * 3));
        }
        tracked.push(entity);
    }
    assert_world_queries(&world, &tracked);

    let mut world = world_with(8192);
    let mut tracked = Vec::new();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for index in 0..2048 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let entity = world.spawn_id(());
        if state & 3 != 0 {
            world.set(entity, A(index));
        }
        if state & 15 < 6 {
            world.set(entity, B(index * 2));
        }
        if state & 63 == 0 {
            world.set(entity, C(index * 3));
        }
        tracked.push(entity);
    }
    assert_world_queries(&world, &tracked);
}

#[test]
fn boundary_slots_and_chunk_crossings_match_the_oracle() {
    let mut world = world_with(8192);
    let tracked: Vec<_> = (0..8192).map(|_| world.spawn_id(())).collect();
    let boundaries = [0usize, 63, 64, 255, 256, 4095, 4096, 8191];

    for (value, &slot) in boundaries.iter().enumerate() {
        let entity = tracked[slot];
        world.set(entity, A(value as i32));
        if slot % 2 == 0 {
            world.set(entity, B(value as i32 * 2));
        }
        if slot == 256 || slot == 4095 {
            world.set(entity, C(value as i32 * 3));
        }
    }

    assert_world_queries(&world, &tracked);

    let a_entities: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    let expected: Vec<_> = boundaries
        .iter()
        .copied()
        .zip(0..)
        .map(|(slot, value)| (slot as u32, value))
        .collect();
    assert_eq!(a_entities, expected);
}

#[test]
fn chunks_without_required_components_are_skipped() {
    let mut world = world_with(8192);
    let tracked: Vec<_> = (0..8192).map(|_| world.spawn_id(())).collect();
    for slot in (4096..8192).step_by(2) {
        world.set(tracked[slot], A(slot as i32));
    }

    let expected: Vec<_> = (4096..8192)
        .step_by(2)
        .map(|slot| (tracked[slot], slot as i32))
        .collect();

    let actual: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();
    assert_eq!(actual, expected);

    for &entity in &tracked[..4096] {
        assert!(world.despawn(entity));
    }

    let actual: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(nagara_ecs::query::<()>().iter::<Entity>(&world).count(), 4096);
}

#[test]
fn empty_and_single_entity_worlds_match_the_oracle() {
    let mut world = world_with(4096);
    assert_world_queries(&world, &[]);

    let entity = world.spawn_id(());
    assert_world_queries(&world, &[entity]);

    world.set(entity, A(7));
    assert_world_queries(&world, &[entity]);

    world.set(entity, B(8));
    world.set(entity, C(9));
    assert_world_queries(&world, &[entity]);
}

#[test]
fn despawn_and_slot_reuse_match_the_oracle() {
    let mut world = world_with(4096);
    let mut tracked = Vec::new();
    for index in 0..512 {
        let entity = world.spawn_id(());
        if index % 2 == 0 {
            world.set(entity, A(index));
        }
        if index % 5 == 0 {
            world.set(entity, B(index));
        }
        tracked.push(entity);
    }

    let to_despawn: Vec<_> = tracked
        .iter()
        .enumerate()
        .filter(|(index, _)| index % 3 == 0)
        .map(|(_, entity)| *entity)
        .collect();
    assert_eq!(world.despawn_batch(to_despawn), 171);
    assert_world_queries(&world, &tracked);

    for index in 0..256 {
        let entity = world.spawn_id(());
        if index % 2 == 1 {
            world.set(entity, A(index));
        }
        if index % 7 == 0 {
            world.set(entity, B(index));
        }
        tracked.push(entity);
    }
    assert_world_queries(&world, &tracked);

    for entity in tracked {
        let _ = world.despawn(entity);
    }
    assert_world_queries(&world, &[]);
}

#[test]
fn unregistered_components_and_dead_slots_are_empty() {
    let mut world = world_with(4096);
    let tracked: Vec<_> = (0..128).map(|_| world.spawn_id(())).collect();
    for (index, &entity) in tracked.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
    }

    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 64);
    assert_eq!(nagara_ecs::query::<()>().iter::<&Unregistered>(&world).count(), 0);
    assert_eq!(nagara_ecs::query::<()>().iter::<(&A, &Unregistered)>(&world).count(), 0);

    let optional: Vec<_> = nagara_ecs::query::<()>().iter::<Option<&Unregistered>>(&world)
        .map(|value| value.is_some())
        .collect();
    assert_eq!(optional, vec![false; tracked.len()]);

    for &entity in &tracked {
        assert!(world.despawn(entity));
    }
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 0);
    assert_eq!(nagara_ecs::query::<()>().iter::<Entity>(&world).count(), 0);
    assert_eq!(nagara_ecs::query::<()>().iter::<()>(&world).count(), 0);
}

#[test]
fn duplicate_reads_and_query2_shim_match() {
    let mut world = world_with(4096);
    let mut tracked = Vec::new();
    for index in 0..256 {
        let entity = world.spawn_id(());
        if index % 2 == 0 {
            world.set(entity, A(index));
        }
        if index % 3 == 0 {
            world.set(entity, B(index));
        }
        tracked.push(entity);
    }

    let live = sorted_live(&world, &tracked);
    let a_oracle = oracle_a(&world, &live);
    let ab_oracle = oracle_ab(&world, &live);

    let duplicate: Vec<_> = nagara_ecs::query::<()>().iter::<(&A, &A)>(&world)
        .map(|(first, second)| (first.0, second.0))
        .collect();
    assert_eq!(
        duplicate,
        a_oracle
            .iter()
            .map(|(_, value)| (*value, *value))
            .collect::<Vec<_>>()
    );

    let repeated: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A, &A)>(&world)
        .map(|(entity, first, second)| (entity, (first.0, second.0)))
        .collect();
    assert_eq!(
        repeated,
        a_oracle
            .iter()
            .map(|(entity, value)| (*entity, (*value, *value)))
            .collect::<Vec<_>>()
    );

    let joined: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity, (a.0, b.0)))
        .collect();
    assert_eq!(joined, ab_oracle);

    let sixteen = nagara_ecs::query::<()>().iter::<(
            &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A, &A,
        )>(&world)
        .count();
    assert_eq!(sixteen, a_oracle.len(), "16-element tuple");
}
