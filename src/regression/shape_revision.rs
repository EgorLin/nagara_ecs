//! Shape-transition `structural_revision` policy.

use nagara_ecs::{
    Component, Entity, EntityIndexExhausted, Without, World, WorldConfig,
};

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
struct D(i32);
impl Component for D {}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(A, B, C, D)>()
        .build()
}

fn rev(world: &World) -> u64 {
    world.structural_revision()
}

#[test]
fn spawn_into_a_non_empty_chunk_does_not_bump() {
    let mut world = world_with(4096);
    let _first = world.spawn_id(());
    let before = rev(&world);
    let _second = world.spawn_id(());
    assert_eq!(rev(&world) - before, 0);
}

#[test]
fn first_entity_and_first_component_bump_once() {
    let mut world = world_with(4096);
    let entity = world.spawn_id(());
    assert_eq!(rev(&world), 1);

    let before = rev(&world);
    world.set(entity, A(1));
    assert_eq!(rev(&world) - before, 1);
}

#[test]
fn new_segment_and_new_chunk_bump_once() {
    let mut world = world_with(8192);
    for _ in 0..256 {
        world.spawn_id(());
    }
    let before = rev(&world);
    let _crossing = world.spawn_id(());
    assert_eq!(rev(&world) - before, 1);

    let mut chunked = world_with(8192);
    for _ in 0..4096 {
        chunked.spawn_id(());
    }
    let before = rev(&chunked);
    let _new_chunk = chunked.spawn_id(());
    assert_eq!(rev(&chunked) - before, 1);
}

#[test]
fn replacement_set_and_value_write_do_not_bump() {
    let mut world = world_with(4096);
    let entity = world.spawn_id(());
    world.set(entity, A(1));
    let before = rev(&world);

    world.set(entity, A(2));
    assert_eq!(rev(&world) - before, 0);
    world.get_mut::<A>(entity).unwrap().0 = 3;
    assert_eq!(rev(&world) - before, 0);
}

#[test]
fn fresh_set_and_replace_across_block_and_page_boundaries() {
    let mut world = world_with(8192);
    let entities: Vec<_> = (0..=256).map(|_| world.spawn_id(())).collect();
    // Create the column in block 0 so later writes are not masked by the
    // new-column bump.
    world.set(entities[0], A(0));

    // 63 stays in block 0; 64 and 255 open blocks 1 and 3; 256 opens block 4
    // in the next segment, which is also a new page.
    for (slot, value, bumped) in [(63, 1, 0), (64, 2, 1), (255, 3, 1), (256, 4, 1)] {
        let before = rev(&world);
        assert_eq!(world.set(entities[slot], A(value)), None);
        assert_eq!(rev(&world) - before, bumped, "slot {slot}");
    }

    for (slot, old) in [(63, 1), (64, 2), (255, 3), (256, 4)] {
        let before = rev(&world);
        assert_eq!(world.set(entities[slot], A(old + 10)), Some(A(old)));
        assert_eq!(rev(&world) - before, 0, "slot {slot} replace must not bump");
        assert_eq!(world.get::<A>(entities[slot]).as_deref().as_deref(), Some(&A(old + 10)));
    }
}

#[test]
fn four_component_bundle_spawn_bumps_per_shape_transition() {
    let mut world = world_with(4096);
    let before = rev(&world);
    let _entity = world.spawn_id((A(1), B(2), C(3), D(4)));
    // One spawn transition (new chunk/segment and first alive block) plus one
    // first-presence transition for each new component column.
    assert_eq!(rev(&world) - before, 5);

    // The same bundle in the same non-empty block changes no shape.
    let before = rev(&world);
    let _second = world.spawn_id((A(5), B(6), C(7), D(8)));
    assert_eq!(rev(&world) - before, 0);
}

#[test]
fn batch_operations_bump_per_shape_transition() {
    let mut spawn_world = world_with(4096);
    let before = rev(&spawn_world);
    let _ = spawn_world.spawn_batch(vec![(A(1),); 64]);
    // First spawn allocates the chunk/segment; the first A creates the column
    // and its first non-empty block. The other 63 spawns stay in that segment
    // and block.
    assert_eq!(rev(&spawn_world) - before, 2);

    let mut set_world = world_with(4096);
    let first = set_world.spawn_id(());
    let second = set_world.spawn_id(());
    let before = rev(&set_world);
    let _ = set_world.set_batch(vec![(first, A(1)), (second, A(2))]);
    // The first set creates the column and the block's first presence; the
    // second set writes into the already non-empty block.
    assert_eq!(rev(&set_world) - before, 1);

    let mut despawn_world = world_with(4096);
    let entities: Vec<_> = (0..32).map(|_| despawn_world.spawn_id(())).collect();
    for &entity in &entities {
        despawn_world.set(entity, A(1));
    }
    let before = rev(&despawn_world);
    assert_eq!(despawn_world.despawn_batch(entities), 32);
    // The block was not full and stays non-empty until the last removal, which
    // is not a shape change.
    assert_eq!(rev(&despawn_world) - before, 0);

    let mut remove_world = world_with(4096);
    let entities: Vec<_> = (0..32).map(|_| remove_world.spawn_id(())).collect();
    for &entity in &entities {
        remove_world.set(entity, A(1));
    }
    let before = rev(&remove_world);
    let _ = remove_world.delete_batch::<A>(entities);
    assert_eq!(rev(&remove_world) - before, 0);
}

#[test]
fn batch_revision_matches_per_entity_across_segments_and_chunks() {
    let mut batched = world_with(8192);
    let mut single = world_with(8192);

    let batched_before = rev(&batched);
    let single_before = rev(&single);
    let batched_entities = batched.spawn_batch((0..4200).map(|i| (A(i), B(i))));
    let single_entities: Vec<_> = (0..4200).map(|i| single.spawn_id((A(i), B(i)))).collect();
    // 17 entity transitions (16 segments plus the second chunk) and one first
    // block opening per component block: 17 + 2 * 66.
    assert_eq!(rev(&batched) - batched_before, 149);
    assert_eq!(rev(&batched) - batched_before, rev(&single) - single_before);

    let batched_before = rev(&batched);
    let single_before = rev(&single);
    let _ = batched.set_batch(
        batched_entities
            .iter()
            .map(|&entity| (entity, C(7))),
    );
    for &entity in &single_entities {
        single.set(entity, C(7));
    }
    // One new column whose first block opens in each of the 66 covered blocks.
    assert_eq!(rev(&batched) - batched_before, 66);
    assert_eq!(rev(&batched) - batched_before, rev(&single) - single_before);
}

#[test]
fn despawn_without_a_shape_change_does_not_bump() {
    let mut world = world_with(4096);
    let first = world.spawn_id(());
    let _second = world.spawn_id(());
    let before = rev(&world);
    assert!(world.despawn(first));
    assert_eq!(rev(&world) - before, 0);
}

#[test]
fn despawn_that_makes_a_component_full_to_not_full_bumps_once() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..64).map(|_| world.spawn_id(())).collect();
    for &entity in &entities {
        world.set(entity, A(1));
    }
    let before = rev(&world);
    assert!(world.despawn(entities[0]));
    assert_eq!(rev(&world) - before, 1);
}

#[test]
fn despawn_bumps_per_component_shape_transition() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..64).map(|_| world.spawn_id(())).collect();
    for &entity in &entities {
        world.set(entity, A(1));
        world.set(entity, B(2));
    }
    let before = rev(&world);
    assert!(world.despawn(entities[0]));
    // Both component blocks go full -> not full: one bump per column.
    assert_eq!(rev(&world) - before, 2);
}

#[test]
fn exhausted_try_spawn_does_not_bump() {
    let mut world = world_with(4096);
    for _ in 0..4096 {
        world.spawn_id(());
    }
    let before = rev(&world);
    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));
    assert_eq!(rev(&world) - before, 0);
}

#[test]
fn query_state_sees_a_new_entity_in_a_matching_chunk_without_rebuild() {
    let mut world = world_with(4096);
    let first = world.spawn_id(());
    world.set(first, A(1));
    let mut state = nagara_ecs::query::<()>();
    assert_eq!(state.iter::<(Entity, &A)>(&world).count(), 1);

    let before = rev(&world);
    let second = world.spawn_id(());
    world.set(second, A(2));
    assert_eq!(rev(&world) - before, 0);

    let seen: Vec<_> = state
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(
        seen,
        vec![(first.local_index(), 1), (second.local_index(), 2)]
    );
}

#[test]
fn query_state_rebuilds_when_the_first_component_appears() {
    let mut world = world_with(4096);
    let entity = world.spawn_id(());
    let mut state = nagara_ecs::query::<()>();
    assert_eq!(state.iter::<(Entity, &A)>(&world).count(), 0);

    let before = rev(&world);
    world.set(entity, A(7));
    assert!(rev(&world) > before);

    let seen: Vec<_> = state
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(seen, vec![(entity.local_index(), 7)]);
}

#[test]
fn none_filter_state_rebuilds_after_full_to_not_full() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..64).map(|_| world.spawn_id(())).collect();
    for &entity in &entities {
        world.set(entity, A(1));
    }

    let mut state = nagara_ecs::query::<Without<A>>();
    assert_eq!(state.iter::<Entity>(&world).count(), 0);

    let before = rev(&world);
    world.remove::<A>(entities[0]);
    assert_eq!(rev(&world) - before, 1);

    let seen: Vec<_> = state
        .iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(seen, vec![entities[0].local_index()]);
}

#[test]
fn entity_state_sees_a_new_chunk_after_the_allocation_bump() {
    let mut world = world_with(8192);
    for _ in 0..4096 {
        world.spawn_id(());
    }
    let mut state = nagara_ecs::query::<()>();
    assert_eq!(state.iter::<Entity>(&world).count(), 4096);

    let before = rev(&world);
    let _new = world.spawn_id(());
    assert_eq!(rev(&world) - before, 1);
    assert_eq!(state.iter::<Entity>(&world).count(), 4097);
}
