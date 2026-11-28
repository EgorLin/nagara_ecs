//! Cluster and entity-type placement through the public API.
//!
//! Covers `ClusterId`/`EntityType` placement, empty segments returning for
//! reassignment, 4096-slot chunks, and 256-slot segments.

use nagara_ecs::{
    ClusterId, Component, EntityType, EntityTypeId, EntityIndexExhausted, World, WorldConfig,
};

#[derive(Debug, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug, PartialEq)]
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

fn world_with(capacity: usize) -> World {
    world_with_clusters(capacity, 1)
}

fn world_with_clusters(capacity: usize, base_clusters: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters,
        })
        .types::<(Position, Health)>()
        .build()
}

fn world() -> World {
    world_with(4096)
}

#[test]
fn cluster_zero_is_the_default_and_register_cluster_issues_new_ids() {
    let mut world = world_with(8192);

    let default_entity =
        world.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
    assert_eq!(default_entity.local_index(), 0);

    let cluster = world.register_cluster();
    assert_ne!(cluster, ClusterId::DEFAULT);

    let placed = world.spawn_id_in::<Player, ()>(cluster, ());
    assert_eq!(placed.local_index(), 4096);
    assert_eq!(world.capacity(), 8192);
    assert_eq!(world.assigned_slot_count(), 512);
}

#[test]
fn pre_registered_cluster_ids_are_listed_and_targetable_in_ascending_order() {
    // A first spawn in each cluster needs its own chunk, so three
    // targetable pre-registered clusters need three chunks.
    let mut world = world_with_clusters(12288, 3);

    let ids: Vec<_> = world.cluster_ids().collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], ClusterId::DEFAULT);
    for i in 0..ids.len() {
        for j in (i + 1)..ids.len() {
            assert_ne!(ids[i], ids[j], "cluster ids must be unique");
        }
    }

    for (chunk_index, &cluster) in ids.iter().enumerate() {
        let entity = world.spawn_id_in_type(cluster, EntityTypeId::DEFAULT, ());
        assert_eq!(entity.local_index() as usize, chunk_index * 4096);
    }

    assert_eq!(world.len(), 3);
    assert_eq!(world.allocated_chunk_count(), 3);
    assert_eq!(world.capacity(), 12288);
}

#[test]
fn register_cluster_appends_its_id_to_cluster_ids() {
    let mut world = world_with_clusters(8192, 3);
    let before: Vec<_> = world.cluster_ids().collect();
    let new = world.register_cluster();
    let after: Vec<_> = world.cluster_ids().collect();

    assert_eq!(before.len(), 3);
    assert_eq!(after.len(), 4);
    assert_eq!(after[..3], before[..]);
    assert_eq!(after[3], new, "a new cluster id is yielded last");
}

#[test]
fn base_clusters_one_lists_only_the_default_cluster() {
    let world = world_with(4096);
    let ids: Vec<_> = world.cluster_ids().collect();

    assert_eq!(ids, vec![ClusterId::DEFAULT]);
}

#[test]
fn entity_types_get_distinct_segments_within_a_cluster() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let first_player = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());
    let second_player = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());
    let enemy = world.spawn_id_in_type(ClusterId::DEFAULT, enemy, ());

    assert_eq!(first_player.local_index(), 0);
    assert_eq!(second_player.local_index(), 1);
    assert_eq!(enemy.local_index(), 256);
    assert_eq!(world.assigned_slot_count(), 512);
    assert_eq!(world.unassigned_slot_count(), 4096 - 512);
}

#[test]
fn spawn_in_registers_the_typed_entity() {
    let mut world = world();

    let first = world.spawn_id_in::<Player, ()>(ClusterId::DEFAULT, ());
    let player = world.register_entity_type::<Player>();
    let second = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());

    assert_eq!(first.local_index(), 0);
    assert_eq!(second.local_index(), 1);
}

#[test]
fn default_type_shares_the_default_segment() {
    let mut world = world();

    let empty = world.spawn_id(());
    let typed = world.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
    let spawned = world.spawn_id(());

    assert_eq!(empty.local_index(), 0);
    assert_eq!(typed.local_index(), 1);
    assert_eq!(spawned.local_index(), 2);
}

#[test]
fn an_empty_segment_is_reassigned_and_its_slots_are_cleared() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let players: Vec<_> = (0..256)
        .map(|index| {
            world.spawn_id_in_type(ClusterId::DEFAULT, player, (Position(index as f32),))
        })
        .collect();
    assert!(world.get::<Position>(players[255]).is_some());

    for &entity in &players {
        assert!(world.despawn(entity));
    }
    assert_eq!(world.len(), 0);
    assert_eq!(world.assigned_slot_count(), 256);
    assert_eq!(world.free_slot_count(), 256);

    let reused = world.spawn_id_in_type(ClusterId::DEFAULT, enemy, (Health(9.0),));
    assert_eq!(reused.local_index(), 0);
    assert_eq!(reused.generation(), players[0].generation() + 1);
    assert_eq!(world.get::<Position>(reused), None);
    assert_eq!(world.get::<Health>(reused).as_deref().as_deref(), Some(&Health(9.0)));
    assert!(!world.is_alive(players[0]));
    assert_eq!(world.assigned_slot_count(), 256);
    assert_eq!(world.free_slot_count(), 255);
}

#[test]
fn a_reassigned_segment_is_not_shared_with_its_old_type() {
    let mut world = world_with(4096);
    let player = world.register_entity_type::<Player>();
    let enemy = world.register_entity_type::<Enemy>();

    let players: Vec<_> = (0..256)
        .map(|_| world.spawn_id_in_type(ClusterId::DEFAULT, player, ()))
        .collect();
    for &entity in &players {
        assert!(world.despawn(entity));
    }

    let player = world.spawn_id_in_type(ClusterId::DEFAULT, player, ());
    let enemy = world.spawn_id_in_type(ClusterId::DEFAULT, enemy, ());

    assert_eq!(player.local_index(), 0);
    assert_eq!(enemy.local_index(), 256);
    assert_eq!(world.assigned_slot_count(), 512);
}

#[test]
fn a_second_cluster_can_allocate_the_next_chunk_and_then_exhausts() {
    let mut world = world_with(8192);
    let cluster = world.register_cluster();

    for _ in 0..4096 {
        world.spawn_id(());
    }
    assert_eq!(world.capacity(), 4096);
    assert_eq!(world.assigned_slot_count(), 4096);

    let placed = world
        .try_spawn_id_in_type(cluster, EntityTypeId::DEFAULT, ())
        .expect("a registered cluster can allocate the next chunk");
    assert_eq!(placed.local_index(), 4096);
    assert_eq!(world.capacity(), 8192);

    for _ in 0..4095 {
        world.spawn_id_in_type(cluster, EntityTypeId::DEFAULT, ());
    }
    assert_eq!(world.len(), 8192);
    assert_eq!(world.assigned_slot_count(), 8192);
    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));
    assert_eq!(
        world.try_spawn_id_in_type(cluster, EntityTypeId::DEFAULT, ()),
        Err(EntityIndexExhausted)
    );
}

#[test]
fn try_spawn_variants_fail_without_mutating_entity_state() {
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
        world.allocated_page_count(),
    );

    assert_eq!(world.try_spawn_id((Position(1.0),)), Err(EntityIndexExhausted));
    assert_eq!(
        world.try_spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, (Position(2.0),)),
        Err(EntityIndexExhausted)
    );
    assert_eq!(
        (
            world.len(),
            world.capacity(),
            world.assigned_slot_count(),
            world.retired_slot_count(),
            world.free_slot_count(),
            world.allocated_page_count(),
        ),
        before,
        "a failed try_spawn must not change entity or component state"
    );
}

#[test]
#[should_panic(expected = "duplicate entity type id 9")]
fn duplicate_entity_type_ids_are_rejected() {
    struct First;
    impl EntityType for First {
        const ID: u8 = 9;
    }

    struct Second;
    impl EntityType for Second {
        const ID: u8 = 9;
    }

    let mut world = world();
    world.register_entity_type::<First>();
    world.register_entity_type::<Second>();
}

#[test]
#[should_panic(expected = "entity type id 0 is reserved")]
fn entity_type_zero_is_reserved() {
    struct Untyped;
    impl EntityType for Untyped {
        const ID: u8 = 0;
    }

    let mut world = world();
    world.register_entity_type::<Untyped>();
}
