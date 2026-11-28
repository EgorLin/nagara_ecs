//! Change filters, `has_*` checks, and the ambient change window.

use nagara_ecs::{
    Added, With, And, Any, ChangeTick, ChangeWindow, Changed, Component, Deleted,
    Entity, Or, QueryFilter, Tag, TrackMask, Without, World,
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct B(i32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Unused(i32);
impl Component for Unused {}

struct Frozen;
impl Component for Frozen {}
impl Tag for Frozen {}

fn track_all(world: &mut World) {
    world.track::<A>(TrackMask::ADDED.union(TrackMask::CHANGED).union(TrackMask::DELETED));
}

fn track_added_changed(world: &mut World) {
    world.track::<A>(TrackMask::ADDED.union(TrackMask::CHANGED));
}

fn step(world: &mut World, f: impl FnOnce(&mut World)) {
    world.begin_step();
    f(world);
    world.end_step();
}

fn matches<F: QueryFilter + 'static>(world: &World) -> Vec<u32> {
    nagara_ecs::query::<F>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect()
}

fn one(entity: Entity) -> Vec<u32> {
    vec![entity.local_index()]
}

fn world() -> World {
    World::builder()
        .types::<(A, B)>()
        .tags::<Frozen>()
        .build()
}

#[test]
fn set_add_marks_added_and_changed_and_replace_marks_changed_only() {
    let mut world = world();
    track_all(&mut world);
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        assert_eq!(world.set(entity, A(1)), None);
    });

    assert_eq!(matches::<Added<A>>(&world), one(entity));
    assert_eq!(matches::<Changed<A>>(&world), one(entity));
    assert!(world.has_added::<A>(entity));
    assert!(world.has_changed::<A>(entity));
    assert!(!world.has_deleted::<A>(entity));

    step(&mut world, |world| {
        assert_eq!(world.set(entity, A(2)), Some(A(1)));
    });

    assert!(matches::<Added<A>>(&world).is_empty());
    assert_eq!(matches::<Changed<A>>(&world), one(entity));
    assert!(!world.has_added::<A>(entity));
    assert!(world.has_changed::<A>(entity));
}

#[test]
fn remove_marks_deleted_and_the_next_window_drops_it() {
    let mut world = world();
    track_all(&mut world);
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        world.set(entity, A(1));
    });
    step(&mut world, |world| {
        assert_eq!(world.remove::<A>(entity), Some(A(1)));
    });

    assert_eq!(matches::<Deleted<A>>(&world), one(entity));
    assert!(matches::<Added<A>>(&world).is_empty());
    assert!(matches::<Changed<A>>(&world).is_empty());
    assert!(world.has_deleted::<A>(entity));
    assert!(!world.has_added::<A>(entity));
    assert!(!world.has_changed::<A>(entity));
    assert_eq!(
        matches::<And<Deleted<A>, Without<A>>>(&world),
        one(entity)
    );

    step(&mut world, |_| {});

    assert!(matches::<Deleted<A>>(&world).is_empty());
    assert!(!world.has_deleted::<A>(entity));
}

#[test]
fn a_readded_component_can_still_match_deleted() {
    let mut world = world();
    track_all(&mut world);
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        world.set(entity, A(1));
    });
    step(&mut world, |world| {
        assert_eq!(world.remove::<A>(entity), Some(A(1)));
        assert_eq!(world.set(entity, A(2)), None);
    });

    assert_eq!(matches::<Deleted<A>>(&world), one(entity));
    assert_eq!(matches::<Added<A>>(&world), one(entity));
    assert!(world.has_deleted::<A>(entity));
    assert!(world.has_added::<A>(entity));
    assert_eq!(world.get::<A>(entity).as_deref().as_deref(), Some(&A(2)));
    assert!(
        matches::<And<Deleted<A>, Without<A>>>(&world).is_empty(),
        "Without<A> requires absence, so a re-added component is excluded"
    );
}

#[test]
fn spawn_bundle_and_batch_mark_each_item() {
    let mut world = world();
    track_added_changed(&mut world);
    let single = world.spawn_id(());
    let mut spawned = Vec::new();

    step(&mut world, |world| {
        world.spawn_id((A(1),));
        spawned = world.spawn_batch([(A(2),), (A(3),)]);
        world.set_batch([(single, A(4))]);
    });

    assert_eq!(matches::<Added<A>>(&world).len(), 4);
    assert_eq!(matches::<Changed<A>>(&world).len(), 4);
    assert!(matches::<Added<A>>(&world).contains(&single.local_index()));
    for entity in spawned {
        assert!(world.has_added::<A>(entity));
        assert!(world.has_changed::<A>(entity));
    }
}

#[test]
fn tag_presence_marks_added_and_deleted_without_changed() {
    let mut world = world();
    world.track_tag::<Frozen>(TrackMask::ADDED.union(TrackMask::DELETED));
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        assert!(world.set_tag::<Frozen>(entity));
    });
    assert_eq!(matches::<Added<Frozen>>(&world), one(entity));
    assert!(matches::<Deleted<Frozen>>(&world).is_empty());
    assert!(world.has_added::<Frozen>(entity));

    step(&mut world, |world| {
        assert!(world.delete_tag::<Frozen>(entity));
    });
    assert_eq!(matches::<Deleted<Frozen>>(&world), one(entity));
    assert!(matches::<Added<Frozen>>(&world).is_empty());
    assert!(world.has_deleted::<Frozen>(entity));
    assert!(!world.has_added::<Frozen>(entity));
}

#[test]
fn changed_filters_compose_with_all_none_any_and_or_and_tuples() {
    let mut world = world();
    track_added_changed(&mut world);
    let both = world.spawn_id(());
    let only_a = world.spawn_id(());
    let untouched = world.spawn_id(());

    step(&mut world, |world| {
        world.set(both, A(1));
        world.set(both, B(1));
        world.set(only_a, A(2));
    });

    assert_eq!(matches::<With<B>>(&world), one(both));
    assert_eq!(matches::<Changed<A>>(&world).len(), 2);
    assert_eq!(
        matches::<And<Changed<A>, With<B>>>(&world),
        one(both)
    );
    assert_eq!(
        matches::<Or<Added<A>, With<B>>>(&world).len(),
        2
    );
    assert_eq!(
        matches::<And<Changed<A>, Any<B>>>(&world),
        one(both)
    );
    assert_eq!(
        matches::<(Changed<A>, With<B>)>(&world),
        one(both)
    );
    assert_eq!(
        matches::<And<Changed<A>, Without<B>>>(&world),
        one(only_a)
    );
    assert!(!world.has_changed::<A>(untouched));
}

#[test]
fn change_filters_work_with_optional_reads_and_filter_only_queries() {
    let mut world = world();
    track_added_changed(&mut world);
    let first = world.spawn_id(());
    let second = world.spawn_id(());

    step(&mut world, |world| {
        world.set(first, A(1));
        world.set(second, B(2));
    });

    let optional: Vec<_> = nagara_ecs::query::<Changed<A>>().iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    assert_eq!(optional, vec![(first.local_index(), Some(1))]);

    let read: Vec<_> = nagara_ecs::query::<Changed<A>>().iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    assert_eq!(read, vec![(first.local_index(), 1)]);

    let filter_only = matches::<Changed<A>>(&world);
    assert_eq!(filter_only, one(first));
}

#[test]
fn changed_filters_compose_with_mutable_access() {
    let mut world = world();
    track_added_changed(&mut world);
    let changed = world.spawn_id(());
    let untouched = world.spawn_id(());
    world.set(untouched, A(10));

    step(&mut world, |world| {
        world.set(changed, A(1));
    });

    let mut visited = Vec::new();
    for (entity, a) in nagara_ecs::query::<Changed<A>>().iter_mut::<(Entity, &mut A)>(&mut world) {
        visited.push(entity.local_index());
        a.0 += 1;
    }
    assert_eq!(visited, one(changed));
    assert_eq!(world.get::<A>(changed).as_deref().as_deref(), Some(&A(2)));
    assert_eq!(world.get::<A>(untouched).as_deref().as_deref(), Some(&A(10)));
}

#[test]
fn direct_set_and_root_remove_mark_at_operation_time() {
    let mut world = world();
    track_all(&mut world);
    let entity = world.spawn_id(());

    world.begin_step();
    world.set(entity, A(1));
    assert!(!world.has_added::<A>(entity), "not visible until end_step");
    world.end_step();

    assert!(world.has_added::<A>(entity));
    assert!(world.has_changed::<A>(entity));

    world.begin_step();
    let selected: Vec<Entity> = nagara_ecs::query::<()>().iter::<(Entity,)>(&world).map(|(entity,)| entity).collect();
    for selected_entity in selected {
        if selected_entity == entity {
            assert_eq!(world.remove::<A>(selected_entity), Some(A(1)));
        }
    }
    world.end_step();
    assert!(world.has_deleted::<A>(entity));
    assert!(!world.has_added::<A>(entity));
}

#[test]
fn dead_and_foreign_entities_are_false_and_despawn_is_not_deleted() {
    let mut world = world();
    track_all(&mut world);
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        world.set(entity, A(1));
    });
    assert!(world.has_added::<A>(entity));

    step(&mut world, |world| {
        assert!(world.despawn(entity));
    });

    assert!(!world.is_alive(entity));
    assert!(!world.has_added::<A>(entity));
    assert!(!world.has_changed::<A>(entity));
    assert!(!world.has_deleted::<A>(entity));
    assert!(matches::<Added<A>>(&world).is_empty());
    assert!(matches::<Deleted<A>>(&world).is_empty());

    let mut other = self::world();
    let foreign = other.spawn_id(());
    assert!(!world.has_added::<A>(foreign));
    assert!(!world.has_changed::<A>(foreign));
    assert!(!world.has_deleted::<A>(foreign));
}

#[test]
fn zero_one_and_three_steps_bound_the_window() {
    let mut world = world();
    track_added_changed(&mut world);
    let pre_step = world.spawn_id((A(0),));
    assert!(
        matches::<Added<A>>(&world).is_empty(),
        "no step has committed yet"
    );
    assert!(!world.has_added::<A>(pre_step));

    let first = world.spawn_id(());
    let second = world.spawn_id(());

    step(&mut world, |world| {
        world.set(first, A(1));
    });
    assert_eq!(matches::<Added<A>>(&world), one(first));

    step(&mut world, |_| {});
    assert!(matches::<Added<A>>(&world).is_empty());

    step(&mut world, |world| {
        world.set(second, A(2));
    });
    assert_eq!(matches::<Added<A>>(&world), one(second));
    assert_eq!(matches::<Changed<A>>(&world), one(second));
    assert!(
        !world.has_changed::<A>(first),
        "the older step is outside the ambient window"
    );
}

#[test]
fn a_manual_step_query_sees_the_last_committed_step() {
    let mut world = world();
    track_added_changed(&mut world);
    let entity = world.spawn_id(());

    world.begin_step();
    world.set(entity, A(1));
    assert!(
        matches::<Added<A>>(&world).is_empty(),
        "the write tick is not visible inside its own step"
    );
    world.end_step();
    assert_eq!(matches::<Added<A>>(&world), one(entity));
    assert!(world.has_added::<A>(entity));
}

#[test]
fn query_state_rebuilds_when_the_visible_change_tick_moves() {
    let mut world = world();
    track_added_changed(&mut world);
    let entity = world.spawn_id(());

    step(&mut world, |world| {
        world.set(entity, A(1));
    });
    let structural = world.structural_revision();
    let mut state = nagara_ecs::query::<Changed<A>>();
    assert_eq!(state.iter::<(Entity, &A)>(&world).count(), 1);

    step(&mut world, |_| {});
    assert_eq!(world.structural_revision(), structural);
    assert_eq!(state.iter::<(Entity, &A)>(&world).count(), 0, "the window moved");

    step(&mut world, |world| {
        world.set(entity, A(2));
    });
    assert_eq!(world.structural_revision(), structural);
    assert_eq!(state.iter::<(Entity, &A)>(&world).count(), 1);
}

#[test]
fn change_window_clamps_and_reports_the_missed_ticks() {
    let mut world = world();
    track_added_changed(&mut world);
    for _ in 0..12 {
        step(&mut world, |_| {});
    }

    let visible = world.visible_change_tick();
    assert_eq!(visible.get(), 12);
    assert_eq!(world.change_window().from().get(), 11);
    assert_eq!(world.change_window().to(), visible);
    assert_eq!(world.change_gap(), 0);

    let window = ChangeWindow::new(ChangeTick::ZERO, visible);
    assert_eq!(window.to(), visible);
    assert_eq!(window.from().get(), 4);
    assert_eq!(window.missed(), 4);
    assert!(!window.is_empty());
}

#[test]
fn queries_are_deterministic_and_worlds_are_isolated() {
    let mut first = world();
    let mut second = world();
    track_added_changed(&mut first);
    track_added_changed(&mut second);
    let first_entity = first.spawn_id(());
    let second_entity = second.spawn_id(());

    step(&mut first, |world| {
        world.set(first_entity, A(1));
    });
    step(&mut second, |world| {
        world.set(second_entity, A(2));
    });

    let run_a = matches::<Added<A>>(&first);
    let run_b = matches::<Added<A>>(&first);
    assert_eq!(run_a, run_b);
    assert_eq!(run_a, one(first_entity));
    assert_eq!(matches::<Added<A>>(&second), one(second_entity));
    assert!(!first.has_added::<A>(second_entity));
    assert!(!second.has_added::<A>(first_entity));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "is invalid for a tag")]
fn changed_filter_on_a_tag_is_rejected() {
    let mut world = world();
    world.track_tag::<Frozen>(TrackMask::ADDED);
    let _ = nagara_ecs::query::<Changed<Frozen>>().iter::<Entity>(&world).count();
}

#[cfg(not(debug_assertions))]
#[test]
fn changed_filter_on_a_tag_is_empty_in_release() {
    let mut world = world();
    world.track_tag::<Frozen>(TrackMask::ADDED);
    assert_eq!(nagara_ecs::query::<Changed<Frozen>>().iter::<Entity>(&world).count(), 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "requires the type to be tracked")]
fn changed_filter_on_an_untracked_type_debug_asserts() {
    let mut world = world();
    world.register::<A>();
    let _ = nagara_ecs::query::<Changed<A>>().iter::<Entity>(&world).count();
}

#[cfg(not(debug_assertions))]
#[test]
fn changed_filter_on_an_untracked_type_is_empty_in_release() {
    let mut world = world();
    world.register::<A>();
    assert_eq!(nagara_ecs::query::<Changed<A>>().iter::<Entity>(&world).count(), 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "requires an opted-in tracked type")]
fn added_filter_on_an_unregistered_type_debug_asserts() {
    let world = world();
    let _ = nagara_ecs::query::<Added<Unused>>().iter::<Entity>(&world).count();
}

#[cfg(not(debug_assertions))]
#[test]
fn added_filter_on_an_unregistered_type_is_empty_in_release() {
    let world = world();
    assert_eq!(nagara_ecs::query::<Added<Unused>>().iter::<Entity>(&world).count(), 0);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "is invalid for a tag")]
fn has_changed_on_a_tag_is_rejected() {
    let mut world = world();
    world.track_tag::<Frozen>(TrackMask::ADDED);
    let entity = world.spawn_id(());
    let _ = world.has_changed::<Frozen>(entity);
}

#[cfg(not(debug_assertions))]
#[test]
fn has_changed_on_a_tag_is_false_in_release() {
    let mut world = world();
    world.track_tag::<Frozen>(TrackMask::ADDED);
    let entity = world.spawn_id(());
    assert!(!world.has_changed::<Frozen>(entity));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "requires the type to be tracked")]
fn has_added_on_an_untracked_type_debug_asserts() {
    let mut world = world();
    world.register::<A>();
    let entity = world.spawn_id(());
    let _ = world.has_added::<A>(entity);
}

#[cfg(not(debug_assertions))]
#[test]
fn has_added_on_an_untracked_type_is_false_in_release() {
    let mut world = world();
    world.register::<A>();
    let entity = world.spawn_id(());
    assert!(!world.has_added::<A>(entity));
}
