//! External acceptance tests for structural traversal on the production World.

#[path = "structural_traversal/fixture.rs"]
mod fixture;

#[path = "structural_traversal/storage_transitions.rs"]
mod storage_transitions;

use fixture::{Active, Position};
use nagara_ecs::{Entity, With, query};

#[test]
fn entity_mut_spawn_and_despawn_with_birth_fence() {
    let mut world = fixture::world();
    let first_id = world.spawn((Position(10), Active)).id();
    let victim_id = world.spawn((Position(20), Active)).id();
    assert_eq!(first_id.local_index() / 64, victim_id.local_index() / 64);

    let mut q = query::<With<Active>>();
    let mut visited = Vec::new();
    let mut created_ids = None;

    for mut entity in q.entities(&mut world) {
        visited.push(entity.id());
        if entity.id() == first_id {
            entity.write::<Position>().0 += 1;
        } else if entity.id() == victim_id {
            let world_ptr = entity.world() as *const _;
            let _ = world_ptr;
            assert!(entity.despawn());
            let mut replacement = entity_mut_or_spawn(&mut created_ids);
            let _ = &mut replacement;
        }
    }
    let _ = created_ids;

    // Re-test cleanly with spawn inside the loop:
    let mut world = fixture::world();
    let mut q = query::<With<Active>>();
    let anchor = world.spawn((Position(10), Active)).id();
    let victim = world.spawn((Position(20), Active)).id();
    let mut visited = Vec::new();
    let mut spawned = Vec::new();

    for mut entity in q.entities(&mut world) {
        visited.push(entity.id());
        if entity.id() == anchor {
            entity.write::<Position>().0 += 1;
            let child = entity.spawn((Position(30), Active));
            spawned.push(child);
        } else if entity.id() == victim {
            assert!(entity.despawn());
        }
    }

    assert_eq!(visited, vec![anchor, victim]);
    assert!(!world.is_alive(victim));
    assert!(world.is_alive(spawned[0]));

    let observed: Vec<_> = q
        .iter::<(Entity, &Position)>(&world)
        .map(|(id, pos)| (id, pos.0))
        .collect();
    assert_eq!(observed, vec![(anchor, 11), (spawned[0], 30)]);
}

fn entity_mut_or_spawn(_: &mut Option<(Entity, Entity)>) {}

#[test]
fn entity_mut_nested_world_query_and_dense_runs() {
    let mut world = fixture::world();
    let anchor = world.spawn((Position(10), Active)).id();
    let second = world.spawn((Position(20), Active)).id();
    let untouched = world.spawn((Position(40), Active)).id();

    let mut q = query::<With<Active>>();
    for mut entity in q.entities(&mut world) {
        if entity.id() == anchor {
            let sum: i32 = query::<With<Active>>()
                .iter::<&Position>(entity.world())
                .map(|p| p.0)
                .sum();
            assert_eq!(sum, 70);
            entity.write::<Position>().0 += 1;
        } else if entity.id() == second {
            entity.write::<Position>().0 += 10;
        }
    }

    let mut runs: Vec<Vec<(Entity, i32)>> = Vec::new();
    for (meta, positions) in query::<()>().dense::<&Position>(&world) {
        runs.push(
            positions
                .iter()
                .enumerate()
                .map(|(i, p)| (meta.entity(i), p.0))
                .collect(),
        );
    }
    assert_eq!(runs, [vec![(anchor, 11), (second, 30), (untouched, 40)]]);
}

#[test]
fn mid_block_hook_removing_filter_tag_skips_later_slot_in_same_block() {
    let mut world = fixture::world();
    let a = world.spawn((Position(1), Active)).id();
    let b = world.spawn((Position(2), Active)).id();
    assert_eq!(a.local_index() / 64, b.local_index() / 64);

    let mut visited = Vec::new();
    let mut q = query::<With<Active>>();
    for mut entity in q.entities(&mut world) {
        visited.push(entity.id());
        if entity.id() == a {
            entity.delete::<Active>();
        }
    }
    assert_eq!(visited, vec![a, b]);
}
