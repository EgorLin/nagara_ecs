//! Entity allocator and accounting through the public API.
//!
//! Covers 4096-slot chunks, 256-slot segments, segment-local free search,
//! index space and slot counts, and index exhaustion.
//!
//! The retired-slot exhaustion case needs a private generation write, so it
//! lives beside the allocator invariant in `world::entities::tests`.

use nagara_ecs::{Component, Entity, EntityIndexExhausted, World, WorldConfig};

#[derive(Debug)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug)]
struct Velocity(f32);
impl Component for Velocity {}

fn world_with_config(config: WorldConfig) -> World {
    World::builder()
        .config(config)
        .types::<(Position, Velocity)>()
        .build()
}

fn world_with(capacity: usize) -> World {
    world_with_config(WorldConfig {
        entity_capacity: capacity,
        base_clusters: 1,
    })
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

#[test]
fn config_defaults_match_the_documented_contract() {
    let config = WorldConfig::default();
    assert_eq!(config.entity_capacity, 4096);
    assert_eq!(config.base_clusters, 1);

    let world = world();
    assert_eq!(world.capacity(), 0, "chunks are allocated lazily");
    assert_eq!(world.allocated_chunk_count(), 0);
}

#[test]
#[should_panic(expected = "at least 4096")]
fn builder_config_rejects_a_capacity_below_one_chunk() {
    world_with_config(WorldConfig {
        entity_capacity: 4095,
        base_clusters: 1,
    });
}

#[test]
#[should_panic(expected = "multiple of 4096")]
fn builder_config_rejects_a_capacity_that_is_not_chunk_aligned() {
    world_with_config(WorldConfig {
        entity_capacity: 4097,
        base_clusters: 1,
    });
}

#[test]
#[should_panic(expected = "exceeds the 24-bit index space")]
fn builder_config_rejects_capacity_above_the_index_space() {
    world_with_config(WorldConfig {
        entity_capacity: (1 << 24) + 4096,
        base_clusters: 1,
    });
}

#[test]
#[should_panic(expected = "at least 1")]
fn builder_config_rejects_zero_base_clusters() {
    world_with_config(WorldConfig {
        entity_capacity: 4096,
        base_clusters: 0,
    });
}

#[test]
fn first_spawn_allocates_a_chunk_and_assigns_one_segment() {
    let mut world = world();
    assert_eq!(world.capacity(), 0);
    assert_eq!(world.assigned_slot_count(), 0);

    let entity = world.spawn_id(());

    assert_eq!(world.len(), 1);
    assert_eq!(world.allocated_chunk_count(), 1);
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 256);
    assert_eq!(world.unassigned_slot_count(), 3840);
    assert_eq!(world.retired_slot_count(), 0);
    assert_eq!(world.free_slot_count(), 255);
    assert_eq!(world.allocated_page_count(), 0);

    world.set(entity, Position(1.0));
    assert_eq!(world.get::<Position>(entity).map(|p| p.0), Some(1.0));
    assert_eq!(world.allocated_page_count(), 1);

    assert_eq!(entity.local_index(), 0);
    assert_conserved(&world);
}

#[test]
fn one_chunk_holds_4096_slots() {
    let mut world = world();
    let entities: Vec<_> = (0..4096).map(|_| world.spawn_id(())).collect();

    assert_eq!(world.len(), 4096);
    assert_eq!(world.allocated_chunk_count(), 1);
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 4096);
    assert_eq!(world.unassigned_slot_count(), 0);
    assert_eq!(world.free_slot_count(), 0);
    assert_eq!(world.retired_slot_count(), 0);
    assert_eq!(entities[0].local_index(), 0);
    assert_eq!(entities[4095].local_index(), 4095);
    assert_conserved(&world);
}

#[test]
fn a_second_chunk_is_allocated_when_the_first_is_assigned() {
    let mut world = world_with(8192);

    for _ in 0..4096 {
        world.spawn_id(());
    }
    assert_eq!(world.allocated_chunk_count(), 1);
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 4096);
    assert_eq!(world.unassigned_slot_count(), 0);

    let crossing = world.spawn_id(());
    assert_eq!(crossing.local_index(), 4096);
    assert_eq!(world.allocated_chunk_count(), 2);
    assert_eq!(world.capacity(), 8192);
    assert_eq!(world.assigned_slot_count(), 4352);
    assert_eq!(world.unassigned_slot_count(), 8192 - 4352);
    assert_conserved(&world);
}

#[test]
fn try_spawn_empty_matches_spawn_empty_on_a_fresh_world() {
    let mut try_world = world();
    let mut spawn_world = world();

    let via_try = try_world.try_spawn_id(()).expect("a fresh world has capacity");
    let via_spawn = spawn_world.spawn_id(());

    assert_eq!(via_try.world_id(), try_world.id());
    assert_eq!(via_try.local_index(), via_spawn.local_index());
    assert_eq!(via_try.generation(), via_spawn.generation());
    assert!(try_world.is_alive(via_try));
    assert_eq!(try_world.len(), spawn_world.len());
    assert_eq!(try_world.capacity(), spawn_world.capacity());
    assert_eq!(try_world.assigned_slot_count(), spawn_world.assigned_slot_count());
    assert_eq!(try_world.free_slot_count(), spawn_world.free_slot_count());
    assert_conserved(&try_world);

    assert!(try_world.despawn(via_try));
    let reused = try_world.try_spawn_id(()).expect("a freed slot is reusable");
    assert_eq!(reused.local_index(), via_try.local_index());
    assert_eq!(reused.generation(), via_try.generation() + 1);
}

#[test]
fn try_spawn_empty_fails_at_capacity_and_preserves_accounting() {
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
        world.allocated_chunk_count(),
    );

    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));
    assert_eq!(
        (
            world.len(),
            world.capacity(),
            world.assigned_slot_count(),
            world.retired_slot_count(),
            world.free_slot_count(),
            world.allocated_chunk_count(),
        ),
        before,
        "a failed try_spawn_empty must not change allocator state"
    );
    assert_eq!(world.len(), 4096);
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 4096);
    assert_eq!(world.free_slot_count(), 0);
    assert_conserved(&world);
}

#[test]
fn failed_try_spawn_empty_allocates_no_chunk_and_assigns_no_segment() {
    let mut world = world_with(4096);
    for _ in 0..4096 {
        world.spawn_id(());
    }

    let chunks_before = world.allocated_chunk_count();
    let segments_before = world.assigned_slot_count() / 256;
    let capacity_before = world.capacity();
    let len_before = world.len();

    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));

    assert_eq!(world.allocated_chunk_count(), chunks_before);
    assert_eq!(world.assigned_slot_count() / 256, segments_before);
    assert_eq!(world.capacity(), capacity_before);
    assert_eq!(world.len(), len_before);
}

#[test]
#[should_panic(expected = "entity index space exhausted")]
fn spawn_empty_panics_at_the_configured_capacity() {
    let mut world = world_with(4096);
    for _ in 0..4096 {
        world.spawn_id(());
    }
    world.spawn_id(());
}

#[test]
fn counters_conserve_across_spawn_despawn_and_recycle() {
    let mut world = world();
    assert_conserved(&world);

    let a = world.spawn_id(());
    let _b = world.spawn_id(());
    assert_conserved(&world);

    for _ in 0..254 {
        world.spawn_id(());
    }
    assert_eq!(world.len(), 256);
    assert_eq!(world.assigned_slot_count(), 256);
    assert_eq!(world.free_slot_count(), 0);
    assert_conserved(&world);

    let crosses_segment = world.spawn_id(());
    assert_eq!(world.len(), 257);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_eq!(world.unassigned_slot_count(), 4096 - 512);
    assert_eq!(world.free_slot_count(), 512 - 257);
    assert_eq!(crosses_segment.local_index(), 256);
    assert_conserved(&world);

    assert!(world.despawn(a));
    assert_eq!(world.len(), 256);
    assert_eq!(world.retired_slot_count(), 0);
    assert_conserved(&world);

    let recycled = world.spawn_id(());
    assert_eq!(recycled.local_index(), a.local_index());
    assert_eq!(recycled.generation(), a.generation() + 1);
    assert!(!world.is_alive(a));
    assert!(world.is_alive(recycled));
    assert_eq!(world.len(), 257);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_conserved(&world);
}

#[test]
fn queries_visit_slots_across_chunk_boundaries() {
    let mut world = world_with(8192);

    let first = world.spawn_id(());
    for _ in 0..4095 {
        world.spawn_id(());
    }
    let crossing = world.spawn_id(());
    assert_eq!(crossing.local_index(), 4096);

    world.set(first, Position(1.0));
    world.set(first, Velocity(10.0));
    world.set(crossing, Position(2.0));
    world.set(crossing, Velocity(20.0));

    let seen: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&world)
        .map(|(entity, position, velocity)| (entity, position.0, velocity.0))
        .collect();
    assert_eq!(
        seen,
        vec![(first, 1.0, 10.0), (crossing, 2.0, 20.0)],
        "tuple queries must walk chunks in ascending local-index order"
    );

    let mut visited = Vec::new();
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut world).for_each(|(entity, position, velocity)| {
        visited.push(entity);
        position.0 += velocity.0;
    });
    assert_eq!(visited, vec![first, crossing]);
    assert_eq!(world.get::<Position>(crossing).map(|p| p.0), Some(22.0));
}

#[test]
fn generation_is_preserved_when_a_segment_is_reused() {
    let mut world = world();
    let first: Vec<_> = (0..512).map(|_| world.spawn_id(())).collect();
    assert_eq!(world.assigned_slot_count(), 512);
    assert_eq!(world.retired_slot_count(), 0);

    let segment_zero = &first[..256];
    for &entity in segment_zero {
        assert!(world.despawn(entity));
    }
    assert_eq!(world.len(), 256);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_conserved(&world);

    let reused: Vec<_> = (0..256).map(|_| world.spawn_id(())).collect();
    for (index, entity) in reused.iter().enumerate() {
        let old = segment_zero[index];
        assert_eq!(entity.local_index(), old.local_index());
        assert_eq!(entity.generation(), old.generation() + 1);
        assert!(!world.is_alive(old));
        assert!(world.is_alive(*entity));
    }

    assert_eq!(world.len(), 512);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_eq!(world.free_slot_count(), 0);
    assert_eq!(world.retired_slot_count(), 0);
    assert_conserved(&world);
}
