//! Query<F> plan-cache coverage through the public API.

use nagara_ecs::{
    Component, Entity, Query, QueryFilter, With, Without, World, WorldConfig, query,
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
struct Late(i32);
impl Component for Late {}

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
        .types::<(A, B, C, Late, Position, Player, Dead)>()
        .build()
}

fn spawn_ordered(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count).map(|_| world.spawn_id(())).collect()
}

fn state_a<F: QueryFilter + 'static>(
    state: &mut Query<F>,
    world: &World,
) -> Vec<(u32, i32)> {
    state
        .iter::<(Entity, &A)>(world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect()
}

#[test]
fn query_state_iter_matches_query_and_filters() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 256);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
        if index % 3 == 0 {
            world.set(entity, B(index as i32));
        }
        if index % 5 == 0 {
            world.set(entity, C(index as i32));
        }
        if index % 2 == 0 {
            world.set(entity, Player);
        }
        if index % 5 == 0 {
            world.set(entity, Dead);
        }
    }

    let mut all = query::<()>();
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut all, &world), expected);

    let mut players = query::<With<Player>>();
    let expected: Vec<_> = query::<With<Player>>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut players, &world), expected);

    let mut alive = query::<Without<Dead>>();
    let expected: Vec<_> = query::<Without<Dead>>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut alive, &world), expected);

    let mut optional = query::<()>();
    let actual: Vec<_> = optional
        .iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    assert_eq!(actual, expected);

    let mut read_only = query::<()>();
    let actual: Vec<i32> = read_only.iter::<&A>(&world).map(|a| a.0).collect();
    let expected: Vec<i32> = query::<()>().iter::<&A>(&world).map(|a| a.0).collect();
    assert_eq!(actual, expected);
}

#[test]
fn query_state_iter_mut_matches_query_mut() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
        if index % 3 == 0 {
            world.set(entity, B(index as i32 * 10));
        }
    }

    let mut state = query::<()>();
    let before: Vec<_> = state
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity.local_index(), a.0, b.0))
        .collect();
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity.local_index(), a.0, b.0))
        .collect();
    assert_eq!(before, expected);

    for (_, a, b) in state.iter_mut::<(Entity, &mut A, &mut B)>(&mut world) {
        a.0 += b.0;
        b.0 += 1;
    }

    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 && index % 3 == 0 {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 * 11));
            assert_eq!(world.get::<B>(entity).map(|b| b.0), Some(index as i32 * 10 + 1));
        }
    }
}

#[test]
fn query_state_option_and_filters_work_mutably() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            world.set(entity, A(index as i32));
        }
        world.set(entity, Position(index as i32));
        if index % 2 == 0 {
            world.set(entity, Player);
        }
        if index % 5 == 0 {
            world.set(entity, Dead);
        }
    }

    let mut optional = query::<()>();
    for (_, a) in optional.iter_mut::<(Entity, Option<&mut A>)>(&mut world) {
        if let Some(a) = a {
            a.0 += 100;
        }
    }
    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + 100));
        } else {
            assert!(world.get::<A>(entity).is_none());
        }
    }

    let mut players = query::<With<Player>>();
    for position in players.iter_mut::<&mut Position>(&mut world) {
        position.0 += 10;
    }
    let mut alive = query::<Without<Dead>>();
    for position in alive.iter_mut::<&mut Position>(&mut world) {
        position.0 += 100;
    }

    for (index, &entity) in entities.iter().enumerate() {
        let mut expected = index as i32;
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
fn structural_changes_are_seen_after_auto_rebuild() {
    let mut world = world_with(4096);
    let mut state = query::<()>();
    assert!(state.iter::<(Entity, &A)>(&world).next().is_none());

    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
    }
    let expected: Vec<_> = (0..128)
        .filter(|index| index % 2 == 0)
        .map(|index| (index as u32, index as i32))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);

    world.set(entities[1], A(111));
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);

    world.remove::<A>(entities[0]);
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);

    world.despawn(entities[2]);
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);

    let batch = world.spawn_batch((0..16).map(|index| (A(1000 + index),)));
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);
    world.despawn_batch(batch);
    let expected: Vec<_> = query::<()>()
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(state_a(&mut state, &world), expected);

    let revision = world.structural_revision();
    world.get_mut::<A>(entities[4]).unwrap().0 += 1;
    assert_eq!(world.structural_revision(), revision);
    assert_eq!(
        state_a(&mut state, &world),
        query::<()>()
            .iter::<(Entity, &A)>(&world)
            .map(|(entity, a)| (entity.local_index(), a.0))
            .collect::<Vec<_>>()
    );
}

#[test]
fn late_component_presence_is_picked_up() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 64);
    let mut state = query::<()>();
    assert!(state.iter::<(Entity, &Late)>(&world).next().is_none());

    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, Late(index as i32));
    }

    let actual: Vec<_> = state
        .iter::<(Entity, &Late)>(&world)
        .map(|(entity, late)| (entity.local_index(), late.0))
        .collect();
    let expected: Vec<_> = (0..64).map(|index| (index as u32, index as i32)).collect();
    assert_eq!(actual, expected);
}

#[test]
fn update_prewarms_without_bumping_revision() {
    let mut world = world_with(4096);
    let mut state = query::<()>();
    let entities = spawn_ordered(&mut world, 64);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
    }

    let revision = world.structural_revision();
    state.update(&world);
    assert_eq!(world.structural_revision(), revision);
    assert_eq!(
        state_a(&mut state, &world),
        (0..64).map(|index| (index as u32, index as i32)).collect::<Vec<_>>()
    );
}

#[test]
fn structural_revision_tracks_shape_changes_only() {
    let mut world = world_with(4096);
    assert_eq!(world.structural_revision(), 0);

    // First entity in a fresh chunk: new chunk/segment and alive 0 -> non-zero.
    let entity = world.spawn_id(());
    assert_eq!(world.structural_revision(), 1);

    // First component in the chunk: new id/column and not_empty 0 -> non-zero.
    world.set(entity, A(1));
    assert_eq!(world.structural_revision(), 2);

    // Value write and replacement set do not change the matching shape.
    world.get_mut::<A>(entity).unwrap().0 = 2;
    assert_eq!(world.structural_revision(), 2);
    world.set(entity, A(3));
    assert_eq!(world.structural_revision(), 2);

    // Removing the only A in a non-full block is not a shape change.
    world.remove::<A>(entity);
    assert_eq!(world.structural_revision(), 2);

    // Emptying a chunk/segment is not a shape change.
    world.despawn(entity);
    assert_eq!(world.structural_revision(), 2);
}

#[test]
#[should_panic(expected = "different World")]
fn state_rejects_a_different_world() {
    let owner = world_with(4096);
    let other = world_with(4096);
    let mut state = query::<()>();
    state.update(&owner);
    let _ = state.iter::<Entity>(&other);
}
