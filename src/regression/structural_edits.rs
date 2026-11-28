//! Structural edits after an explicit entity selection.
//!
//! A query owns the world only for iteration. Structural mutation is a later
//! exclusive-world operation over the ids the query captured, not a live
//! callback session.

use nagara_ecs::{With, Component, Entity, World, WorldConfig};

#[derive(Debug, Clone, Copy, PartialEq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct B(i32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct C(i32);
impl Component for C {}

fn world() -> World {
    World::builder().types::<(A, B, C)>().build()
}

fn spawn_a(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count)
        .map(|index| world.spawn_id((A(index as i32),)))
        .collect()
}

fn select_all(world: &World) -> Vec<Entity> {
    nagara_ecs::query::<()>().iter::<Entity>(&world).collect()
}

#[test]
fn set_after_a_selection_snapshot_does_not_change_the_captured_items() {
    let mut world = world();
    let b_id = world.register::<B>();
    assert_eq!(world.register::<B>(), b_id, "registration is idempotent");
    let entities = spawn_a(&mut world, 128);
    let mut ids = Vec::new();
    let mut captured_missing_b = Vec::new();

    for (entity, a, b) in nagara_ecs::query::<()>().iter_mut::<(Entity, &mut A, Option<&mut B>)>(&mut world) {
        captured_missing_b.push(b.is_none());
        a.0 += 1;
        ids.push(entity);
    }

    assert!(captured_missing_b.iter().all(|missing| *missing));
    assert_eq!(ids.len(), 128);
    for &entity in &ids[..64] {
        assert_eq!(world.set(entity, B(entity.local_index() as i32)), None);
    }

    for &entity in &ids[..64] {
        assert!(world.has::<B>(entity));
    }
    assert_eq!(nagara_ecs::query::<()>().iter::<&B>(&world).count(), 64);
    for (index, &entity) in entities.iter().enumerate() {
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + 1));
    }
}

#[test]
fn removal_after_a_selection_keeps_the_selection_stable() {
    let mut world = world();
    world.register::<B>();
    let entities: Vec<Entity> = (0..128i32)
        .map(|index| world.spawn_id((A(index), B(index))))
        .collect();
    let selected: Vec<Entity> = nagara_ecs::query::<With<B>>().iter::<Entity>(&world).collect();
    assert_eq!(selected.len(), 128);

    for (index, &entity) in selected.iter().enumerate() {
        if index < 64 {
            assert!(world.remove::<B>(entity).is_some());
        } else {
            world.get_mut::<A>(entity).expect("present").0 += 1;
        }
    }

    for &entity in &selected[..64] {
        assert!(!world.has::<B>(entity));
    }
    let later: Vec<Entity> = nagara_ecs::query::<With<B>>().iter::<Entity>(&world).collect();
    assert_eq!(later.len(), 64);
    assert!(later.iter().all(|entity| entities[64..].contains(entity)));
}

#[test]
fn despawn_after_a_selection_is_immediate_and_the_slot_is_reusable() {
    let mut world = world();
    let _entities = spawn_a(&mut world, 128);
    let selected = select_all(&world);
    assert_eq!(selected.len(), 128);
    let despawned: Vec<Entity> = selected[..64].to_vec();

    for (index, &entity) in selected.iter().enumerate() {
        if index < 64 {
            assert!(world.despawn(entity));
        } else {
            world.get_mut::<A>(entity).expect("present").0 += 1;
        }
    }

    for &entity in &despawned {
        assert!(!world.is_alive(entity), "despawn is immediate");
        assert!(world.resolve(entity).is_none());
    }
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 64);

    let reused = world.spawn_id(());
    assert!(
        !world.has::<A>(reused),
        "the reused slot must have been cleared"
    );
}

#[test]
fn spawn_after_the_selection_is_not_part_of_the_captured_ids() {
    let mut world = world();
    let _entities = spawn_a(&mut world, 64);
    let selected = select_all(&world);
    assert_eq!(selected.len(), 64);

    let spawned: Vec<Entity> = selected.iter().map(|_| world.spawn_id((A(1000),))).collect();

    assert_eq!(spawned.len(), 64);
    assert!(!spawned.iter().any(|entity| selected.contains(entity)));
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 128);
}

#[test]
fn spawned_entity_is_visible_to_the_next_query() {
    let mut world = world();
    world.register::<B>();
    let _entities = spawn_a(&mut world, 4);
    let _selected = select_all(&world);

    let spawned = world.spawn_id((A(42), B(7)));

    assert!(world.is_alive(spawned));
    assert_eq!(world.get::<A>(spawned).map(|a| a.0), Some(42));
    assert_eq!(world.get::<B>(spawned).map(|b| b.0), Some(7));
    assert!(
        nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
            .any(|(entity, _)| entity == spawned)
    );
}

#[test]
fn set_after_the_selection_does_not_add_a_second_visit() {
    let mut world = world();
    world.register::<C>();
    let entities = spawn_a(&mut world, 128);
    let selected = select_all(&world);
    assert_eq!(selected.len(), 128);

    for (index, &entity) in selected.iter().enumerate() {
        world.get_mut::<A>(entity).expect("present").0 += 1;
        world.set(entity, C(index as i32));
        assert_eq!(
            world.get::<C>(entity).map(|c| c.0),
            Some(index as i32),
            "an explicit set is immediately visible"
        );
        world.get_mut::<C>(entity).expect("present").0 += 100;
    }

    assert_eq!(nagara_ecs::query::<()>().iter::<&C>(&world).count(), 128);
    assert_eq!(
        nagara_ecs::query::<()>().iter::<&C>(&world).map(|c| c.0).sum::<i32>(),
        128 * 100 + 128 * 127 / 2
    );
    for (index, &entity) in entities.iter().enumerate() {
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + 1));
    }
}

#[test]
fn spawn_that_allocates_a_new_chunk_is_outside_the_selection() {
    let mut world = World::builder()
        .config(WorldConfig {
            entity_capacity: 8192,
            base_clusters: 1,
        })
        .types::<(A, B, C)>()
        .build();
    let _entities = spawn_a(&mut world, 4096);
    assert_eq!(world.allocated_chunk_count(), 1);
    let visited = select_all(&world);

    let spawned = world.spawn_id((A(10_000),));

    assert_eq!(
        world.allocated_chunk_count(),
        2,
        "the spawn must allocate a new chunk"
    );
    assert!(spawned.local_index() >= 4096);
    assert_eq!(visited.len(), 4096);
    assert!(!visited.contains(&spawned));
    assert_eq!(world.len(), 4097);
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 4097);
    assert!(
        nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
            .any(|(entity, _)| entity == spawned)
    );
}

#[test]
fn despawned_slots_are_reused_after_the_explicit_selection() {
    let mut world = world();
    let entities = spawn_a(&mut world, 256);
    let visited = select_all(&world);
    let despawned = entities[0];
    let capacity_before = world.capacity();

    assert!(world.despawn(despawned));
    let reused = world.spawn_id((A(-1),));

    assert_eq!(visited.len(), 256);
    assert!(!world.is_alive(despawned));
    assert_eq!(
        reused.local_index(),
        despawned.local_index(),
        "the free slot is reused deterministically"
    );
    assert_ne!(reused, despawned, "reuse carries a new generation");
    assert_eq!(world.len(), 256);
    assert_eq!(world.capacity(), capacity_before);

    let after: Vec<Entity> = nagara_ecs::query::<()>().iter::<Entity>(&world).collect();
    assert_eq!(after.len(), 256);
    assert!(!after.contains(&despawned));
    assert!(after.contains(&reused));
}

#[derive(Debug, PartialEq, Eq)]
struct VisibilityRun {
    yielded: Vec<(u32, u32)>,
    a_values: Vec<Option<i32>>,
    b_values: Vec<Option<i32>>,
    c_values: Vec<Option<i32>>,
    spawned: Option<(u32, u32, i32, Option<i32>)>,
    len: usize,
    capacity: usize,
}

fn run_visibility_fixture() -> VisibilityRun {
    let mut world = world();
    world.register::<C>();
    let entities: Vec<Entity> = (0..300i32)
        .map(|index| world.spawn_id((A(index), B(index))))
        .collect();
    for (index, &entity) in entities.iter().enumerate() {
        if index % 4 == 0 {
            world.remove::<B>(entity);
        }
    }

    let selected = select_all(&world);
    let mut yielded = Vec::new();
    let mut spawned = None;
    for &entity in &selected {
        let local_index = entity.local_index();
        yielded.push((local_index, entity.generation()));
        world.get_mut::<A>(entity).expect("present").0 += 10;
        if spawned.is_none() {
            spawned = Some(world.spawn_id((A(999), B(999))));
        }
        if local_index % 6 == 0 {
            world.set(entity, C(local_index as i32));
        }
        if local_index % 7 == 0 {
            let _ = world.remove::<B>(entity);
        }
        if local_index % 97 == 0 {
            assert!(world.despawn(entity));
        }
    }

    let spawned = spawned.expect("one spawn");
    let a_values = entities
        .iter()
        .map(|&entity| world.get::<A>(entity).map(|a| a.0))
        .collect();
    let b_values = entities
        .iter()
        .map(|&entity| world.get::<B>(entity).map(|b| b.0))
        .collect();
    let c_values = entities
        .iter()
        .map(|&entity| world.get::<C>(entity).map(|c| c.0))
        .collect();
    let spawned_values = Some((
        spawned.local_index(),
        spawned.generation(),
        world.get::<A>(spawned).expect("spawned entity has A").0,
        world.get::<B>(spawned).map(|b| b.0),
    ));

    VisibilityRun {
        yielded,
        a_values,
        b_values,
        c_values,
        spawned: spawned_values,
        len: world.len(),
        capacity: world.capacity(),
    }
}

#[test]
fn two_identical_runs_produce_identical_results() {
    let first = run_visibility_fixture();
    let second = run_visibility_fixture();

    assert_eq!(first, second);
}

#[test]
fn despawn_makes_the_handle_stale_and_the_component_inaccessible() {
    let mut world = world();
    let entities = spawn_a(&mut world, 128);
    let target = entities[64];

    assert!(world.despawn(target));
    assert!(!world.is_alive(target));
    assert!(world.get::<A>(target).is_none());
    assert!(world.resolve(target).is_none());
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 127);
    assert!(
        !nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
            .any(|(entity, _)| entity == target)
    );
}

#[test]
fn remove_after_the_selection_keeps_the_rest_of_the_selection() {
    let mut world = world();
    let _entities: Vec<Entity> = (0..128i32)
        .map(|index| world.spawn_id((A(index), B(index))))
        .collect();
    let visited: Vec<Entity> = nagara_ecs::query::<With<B>>().iter::<Entity>(&world).collect();

    for &entity in &visited {
        if entity.local_index() < 64 {
            assert!(world.remove::<B>(entity).is_some());
        }
    }

    assert_eq!(visited.len(), 128);
    assert_eq!(
        visited
            .iter()
            .filter(|entity| entity.local_index() < 64)
            .count(),
        64
    );
    let later: Vec<Entity> = nagara_ecs::query::<With<B>>().iter::<Entity>(&world).collect();
    assert_eq!(later.len(), 64);
    assert!(later.iter().all(|entity| entity.local_index() >= 64));
    assert_eq!(nagara_ecs::query::<()>().iter::<&A>(&world).count(), 128);
}
