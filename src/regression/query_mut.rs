//! Mutable query coverage through the public API.

use nagara_ecs::{
    With, Component, Entity, Without, World, WorldConfig,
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
struct Position(i32);
impl Component for Position {}

struct Player;
impl Component for Player {}

struct Dead;
impl Component for Dead {}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(A, B, C, Position, Player, Dead)>()
        .build()
}

fn spawn_ordered(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count).map(|_| world.spawn_id(())).collect()
}

fn populate(world: &mut World, entities: &[Entity]) {
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
        if index % 5 == 0 {
            world.set(entity, C(index as i32));
        }
        if index % 3 == 0 {
            world.set(entity, B(index as i32 * 10));
        }
    }
}

#[test]
fn mut_queries_update_only_matching_entities() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);

    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
        if index % 5 == 0 {
            world.set(entity, C(index as i32));
        }
        if index % 3 == 0 {
            world.set(entity, B(index as i32 * 10));
        }
    }

    let mut visited = Vec::new();
    for (entity, a, b) in nagara_ecs::query::<()>().iter_mut::<(Entity, &mut A, &mut B)>(&mut world) {
        visited.push(entity.local_index());
        a.0 += b.0;
        b.0 += 1;
    }

    let expected: Vec<u32> = (0..128)
        .filter(|index| index % 2 == 0 && index % 3 == 0)
        .map(|index| index as u32)
        .collect();
    assert_eq!(visited, expected);

    for (index, &entity) in entities.iter().enumerate() {
        let has_a = index % 2 == 0;
        let has_b = index % 3 == 0;
        if has_a && has_b {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + index as i32 * 10));
            assert_eq!(world.get::<B>(entity).map(|b| b.0), Some(index as i32 * 10 + 1));
        } else if has_a {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32));
        } else if has_b {
            assert_eq!(world.get::<B>(entity).map(|b| b.0), Some(index as i32 * 10));
        }
    }
}

#[test]
fn mixed_read_write_and_write_write_are_order_independent() {
    let mut first = world_with(4096);
    let first_entities = spawn_ordered(&mut first, 128);
    populate(&mut first, &first_entities);

    let mut second = world_with(4096);
    let second_entities = spawn_ordered(&mut second, 128);
    populate(&mut second, &second_entities);

    for (a, b) in nagara_ecs::query::<()>().iter_mut::<(&mut A, &mut B)>(&mut first) {
        a.0 += 1;
        b.0 += 2;
    }
    for (b, a) in nagara_ecs::query::<()>().iter_mut::<(&mut B, &mut A)>(&mut second) {
        b.0 += 2;
        a.0 += 1;
    }

    for (index, &first_entity) in first_entities.iter().enumerate() {
        let second_entity = second_entities[index];
        assert_eq!(
            first.get::<A>(first_entity).map(|a| a.0),
            second.get::<A>(second_entity).map(|a| a.0)
        );
        assert_eq!(
            first.get::<B>(first_entity).map(|b| b.0),
            second.get::<B>(second_entity).map(|b| b.0)
        );
    }

    let mut read_side = world_with(4096);
    let read_entities = spawn_ordered(&mut read_side, 32);
    for (index, &entity) in read_entities.iter().enumerate() {
        read_side.set(entity, A(index as i32));
        read_side.set(entity, B(index as i32 * 2));
    }
    for (a, b) in nagara_ecs::query::<()>().iter_mut::<(&mut A, &B)>(&mut read_side) {
        a.0 += b.0;
    }
    for (index, &entity) in read_entities.iter().enumerate() {
        assert_eq!(read_side.get::<A>(entity).map(|a| a.0), Some(index as i32 * 3));
        assert_eq!(read_side.get::<B>(entity).map(|b| b.0), Some(index as i32 * 2));
    }
}

#[test]
fn option_mut_updates_present_values_only() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            world.set(entity, A(index as i32));
        }
    }

    let mut visited = Vec::new();
    for (entity, a) in nagara_ecs::query::<()>().iter_mut::<(Entity, Option<&mut A>)>(&mut world) {
        visited.push((entity.local_index(), a.is_some()));
        if let Some(a) = a {
            a.0 += 100;
        }
    }
    assert_eq!(visited, (0..128).map(|index| (index as u32, index % 3 == 0)).collect::<Vec<_>>());

    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + 100));
        } else {
            assert!(world.get::<A>(entity).is_none());
        }
    }
}

#[test]
fn filters_work_with_mutable_data() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);

    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, Position(index as i32));
        if index % 2 == 0 {
            world.set(entity, Player);
        }
        if index % 5 == 0 {
            world.set(entity, Dead);
        }
    }

    // Filter presence reads do not conflict with a write of the same component.
    for (position,) in nagara_ecs::query::<With<Position>>().iter_mut::<(&mut Position,)>(&mut world) {
        position.0 += 1;
    }

    for (position,) in nagara_ecs::query::<With<Player>>().iter_mut::<(&mut Position,)>(&mut world) {
        position.0 += 10;
    }

    for (position,) in nagara_ecs::query::<Without<Dead>>().iter_mut::<(&mut Position,)>(&mut world) {
        position.0 += 100;
    }

    for (index, &entity) in entities.iter().enumerate() {
        let mut expected = index as i32 + 1;
        if index % 2 == 0 {
            expected += 10;
        }
        if index % 5 != 0 {
            expected += 100;
        }
        assert_eq!(world.get::<Position>(entity).map(|p| p.0), Some(expected));
    }
}

#[test]
fn dead_slots_and_boundaries_are_skipped_in_ascending_order() {
    let mut world = world_with(8192);
    let entities = spawn_ordered(&mut world, 8192);
    let boundaries = [0usize, 63, 64, 255, 256, 4095, 4096, 8191];
    for &slot in &boundaries {
        world.set(entities[slot], A(slot as i32));
    }

    assert!(world.despawn(entities[64]));
    assert!(world.despawn(entities[255]));

    let mut visited = Vec::new();
    for (entity, a) in nagara_ecs::query::<()>().iter_mut::<(Entity, &mut A)>(&mut world) {
        visited.push(entity.local_index());
        a.0 += 1;
    }
    let expected: Vec<u32> = boundaries
        .iter()
        .copied()
        .filter(|slot| *slot != 64 && *slot != 255)
        .map(|slot| slot as u32)
        .collect();
    assert_eq!(visited, expected);

    for &slot in &boundaries {
        if slot == 64 || slot == 255 {
            assert!(!world.is_alive(entities[slot]));
        } else {
            assert_eq!(world.get::<A>(entities[slot]).map(|a| a.0), Some(slot as i32 + 1));
        }
    }
}

#[test]
fn shared_and_prepared_projected_reads_observe_exclusive_writes() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 32);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
    }

    let before: Vec<i32> = nagara_ecs::query::<()>().iter::<(&A,)>(&world).map(|(a,)| a.0).collect();
    assert_eq!(before, (0..32).collect::<Vec<_>>());

    let mut prepared = nagara_ecs::query::<()>();
    let optional_before: Vec<Option<i32>> = prepared
        .iter::<Option<&A>>(&world)
        .map(|a| a.map(|a| a.0))
        .collect();
    assert_eq!(
        optional_before,
        (0..32).map(Some).collect::<Vec<_>>()
    );

    for a in nagara_ecs::query::<()>().iter_mut::<&mut A>(&mut world) {
        a.0 += 1;
    }
    let after: Vec<i32> = nagara_ecs::query::<()>().iter::<(&A,)>(&world).map(|(a,)| a.0).collect();
    assert_eq!(after, (1..=32).collect::<Vec<_>>());
}

#[test]
fn mutable_tuple_query_changes_only_intersecting_components() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
        if index % 3 == 0 {
            world.set(entity, B(index as i32));
        }
    }

    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut A, &mut B)>(&mut world).for_each(|(_, a, b)| {
        a.0 += b.0;
        b.0 += 1;
    });

    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 && index % 3 == 0 {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 * 2));
            assert_eq!(world.get::<B>(entity).map(|b| b.0), Some(index as i32 + 1));
        }
    }
}

#[test]
#[should_panic(expected = "query access conflict")]
fn mutable_tuple_query_rejects_repeated_component() {
    let mut world = world_with(4096);
    let entity = world.spawn_id(());
    world.set(entity, A(1));
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut A, &mut A)>(&mut world).for_each(|(_, _, _)| {});
}

#[test]
fn duplicate_reads_and_distinct_writes_are_allowed() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 32);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
        world.set(entity, B(index as i32));
    }

    assert_eq!(nagara_ecs::query::<()>().iter_mut::<(&A, &A)>(&mut world).count(), 32);
    assert_eq!(nagara_ecs::query::<()>().iter_mut::<(&mut A, &mut B)>(&mut world).count(), 32);

    let mut world = world_with(4096);
    let entity = world.spawn_id(());
    world.set(entity, A(1));
    for a in nagara_ecs::query::<With<A>>().iter_mut::<&mut A>(&mut world) {
        a.0 += 1;
    }
    assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(2));
}

#[test]
#[should_panic(expected = "query access conflict")]
fn write_then_read_panics() {
    let mut world = world_with(4096);
    let _ = nagara_ecs::query::<()>().iter_mut::<(&mut A, &A)>(&mut world);
}

#[test]
#[should_panic(expected = "query access conflict")]
fn read_then_write_panics() {
    let mut world = world_with(4096);
    let _ = nagara_ecs::query::<()>().iter_mut::<(&A, &mut A)>(&mut world);
}

#[test]
#[should_panic(expected = "query access conflict")]
fn two_writes_panic() {
    let mut world = world_with(4096);
    let _ = nagara_ecs::query::<()>().iter_mut::<(&mut A, &mut A)>(&mut world);
}

#[test]
#[should_panic(expected = "query access conflict")]
fn two_optional_writes_panic() {
    let mut world = world_with(4096);
    let _ = nagara_ecs::query::<()>().iter_mut::<(Option<&mut A>, Option<&mut A>)>(&mut world);
}

#[test]
#[should_panic(expected = "query access conflict")]
fn optional_write_and_write_panic() {
    let mut world = world_with(4096);
    let _ = nagara_ecs::query::<()>().iter_mut::<(Option<&mut A>, &mut A)>(&mut world);
}
