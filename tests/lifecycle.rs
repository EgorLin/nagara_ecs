//! External lifecycle naming and identity contracts.

use nagara_ecs::{ClusterId, Component, Entity, EntityIndexExhausted, EntityType, World, WorldConfig};

#[derive(Debug, PartialEq)]
struct Value(u32);
impl Component for Value {}

struct Placed;
impl EntityType for Placed {
    const ID: u8 = 19;
}

#[test]
fn id_creation_and_despawn_reject_stale_ids() {
    let mut world = World::builder().types::<Value>().build();
    let first: Entity = world.spawn_id((Value(1),));
    let second = world.spawn((Value(2),)).id();
    assert_eq!(world.entity(first).unwrap().read::<Value>(), &Value(1));
    assert_eq!(world.entity(second).unwrap().read::<Value>(), &Value(2));
    assert!(world.despawn(first));
    assert!(!world.despawn(first));
    let reused: Entity = world.try_spawn_id(()).unwrap();
    assert_eq!(first.local_index(), reused.local_index());
    assert_ne!(first, reused);
    assert!(!world.despawn(first));
    assert!(world.is_alive(reused));
    let foreign = World::builder().types::<Value>().build().spawn_id(());
    assert!(!world.despawn(foreign));
    assert!(world.entity_mut(second).unwrap().despawn());
}

#[test]
fn placement_and_batches_keep_their_identity_and_input_order_contracts() {
    let mut world = World::builder().config(WorldConfig {
        entity_capacity: 8192, base_clusters: 1,
    }).types::<Value>().build();
    let cluster = world.register_cluster();
    let kind = world.register_entity_type::<Placed>();
    let ids = [
        world.spawn_id_in::<Placed, _>(cluster, (Value(1),)),
        world.try_spawn_id_in::<Placed, _>(cluster, (Value(2),)).unwrap(),
        world.spawn_id_in_type(cluster, kind, (Value(3),)),
        world.try_spawn_id_in_type(cluster, kind, (Value(4),)).unwrap(),
    ];
    let mut batch = world.spawn_batch([ (Value(5),), (Value(6),) ]);
    batch.extend(world.spawn_batch_in::<Placed, _>(cluster, [(Value(7),)]));
    batch.extend(world.spawn_batch_in_type(cluster, kind, [(Value(8),)]));
    for (index, id) in ids.into_iter().chain(batch.iter().copied()).enumerate() {
        assert_eq!(world.entity(id).unwrap().read::<Value>(), &Value(index as u32 + 1));
    }
    assert_eq!(world.despawn_batch([batch[0], batch[0], batch[1]]), 2);
    assert_eq!(world.despawn_batch(ids), 4);
    assert_eq!(world.despawn_batch(batch), 2);
    assert!(world.is_empty());
}

#[test]
fn fallible_creation_at_capacity_changes_no_world_state() {
    let mut world = World::builder().config(WorldConfig {
        entity_capacity: 4096, base_clusters: 1,
    }).build();
    let ids = world.spawn_batch((0..4096).map(|_| ()));
    let before = (world.len(), world.capacity(), world.structural_revision());
    assert_eq!(world.try_spawn_id(()), Err(EntityIndexExhausted));
    assert_eq!(world.try_spawn_id_in::<Placed, _>(ClusterId::DEFAULT, ()), Err(EntityIndexExhausted));
    assert_eq!((world.len(), world.capacity(), world.structural_revision()), before);
    assert!(ids.into_iter().all(|id| world.is_alive(id)));
}
