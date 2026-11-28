//! Direct mutation and rollback invariants on `World`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{Bundle, BundleTarget, Component, Entity, World};

#[derive(Debug, PartialEq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, PartialEq)]
struct B(i32);
impl Component for B {}

struct Marker;
impl Component for Marker {}

struct Tracked(Arc<AtomicUsize>);
impl Component for Tracked {}
impl Drop for Tracked {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct PanickingBundle(Arc<AtomicUsize>);
impl Drop for PanickingBundle {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
impl Bundle for PanickingBundle {
    fn spawn_into(self, target: &mut BundleTarget<'_>) {
        target.set(A(42));
        panic!("bundle payload panic");
    }
}

fn world() -> World {
    World::builder().types::<(A, B, Marker, Tracked)>().build()
}

#[test]
fn ordered_mutations_are_deterministic_and_immediately_visible() {
    fn run() -> Vec<(u32, u32, i32, i32)> {
        let mut world = world();
        for i in 0..16 {
            let entity = world.spawn_id((A(i), B(i + 1)));
            assert!(world.is_alive(entity));
            assert_eq!(world.set(entity, A(i + 10)), Some(A(i)));
            assert_eq!(world.remove::<B>(entity), Some(B(i + 1)));
            world.set(entity, B(i + 20));
        }
        nagara_ecs::query::<()>().iter::<(Entity, &A, &B)>(&world)
            .map(|(entity, a, b)| (entity.local_index(), entity.generation(), a.0, b.0))
            .collect()
    }
    let first = run();
    assert_eq!(first, run());
    assert_eq!(first.len(), 16);
    for (i, &(slot, _, a, b)) in first.iter().enumerate() {
        assert_eq!(slot, i as u32);
        assert_eq!(a, i as i32 + 10);
        assert_eq!(b, i as i32 + 20);
    }
}

#[test]
fn replace_remove_and_despawn_drop_each_owned_value_once() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();
    let entity = world.spawn_id((Tracked(drops.clone()),));
    drop(world.set(entity, Tracked(drops.clone())));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    drop(world.remove::<Tracked>(entity));
    assert!(world.remove::<Tracked>(entity).is_none());
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    world.set(entity, Tracked(drops.clone()));
    assert!(world.despawn(entity));
    assert!(!world.despawn(entity));
    assert!(world.remove::<Tracked>(entity).is_none());
    assert_eq!(drops.load(Ordering::SeqCst), 3);
    assert_eq!(world.len(), 0);
    assert_eq!(nagara_ecs::query::<()>().iter::<&Tracked>(&world).count(), 0);
    drop(world);
    assert_eq!(drops.load(Ordering::SeqCst), 3);
}

#[test]
fn captured_query_ids_support_ordered_direct_edits() {
    let mut world = world();
    let entities: Vec<_> = (0..8).map(|i| world.spawn_id((A(i),))).collect();
    let selected: Vec<_> = nagara_ecs::query::<()>().iter::<Entity>(&world).collect();
    for (i, entity) in selected.into_iter().enumerate() {
        if i % 2 == 0 {
            assert!(world.despawn(entity));
        } else {
            world.set(entity, B(i as i32));
        }
    }
    assert_eq!(world.len(), 4);
    for (i, entity) in entities.into_iter().enumerate() {
        assert_eq!(world.is_alive(entity), i % 2 == 1);
        assert_eq!(world.get::<B>(entity).as_deref(), (i % 2 == 1).then_some(&B(i as i32)));
    }
}

#[test]
fn empty_unit_and_repeated_component_bundles_preserve_values() {
    let mut world = world();
    world.spawn_id(());
    world.spawn_id(());
    let entity = world.spawn_id((A(1), A(2), B(3)));
    assert_eq!(world.len(), 3);
    assert_eq!(world.get::<A>(entity).as_deref().as_deref(), Some(&A(2)));
    assert_eq!(world.get::<B>(entity).as_deref().as_deref(), Some(&B(3)));
}

#[test]
fn repeated_destructor_components_drop_the_replaced_value_once() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();
    let entity = world.spawn_id((Tracked(drops.clone()), Tracked(drops.clone())));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(world.has::<Tracked>(entity));
    assert!(world.despawn(entity));
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn zero_sized_payloads_remain_distinct_from_entity_liveness() {
    let mut world = world();
    let entity = world.spawn_id((Marker,));
    assert!(world.set(entity, Marker).is_some());
    assert!(world.remove::<Marker>(entity).is_some());
    assert!(!world.has::<Marker>(entity));
    assert!(world.is_alive(entity));
    world.set(entity, Marker);
    assert!(world.has::<Marker>(entity));
}

#[test]
fn replacement_and_noops_do_not_change_structural_revision() {
    let mut world = world();
    let entity = world.spawn_id((A(1),));
    let dead = world.spawn_id(());
    world.despawn(dead);
    let before = world.structural_revision();
    world.set(entity, A(2));
    assert!(world.remove::<B>(entity).is_none());
    assert!(world.remove::<A>(dead).is_none());
    assert!(!world.despawn(dead));
    assert_eq!(world.structural_revision(), before);
    world.set(entity, B(3));
    assert!(world.structural_revision() > before);
    assert_eq!(world.remove::<B>(entity), Some(B(3)));
    let removed = world.structural_revision();
    assert!(world.remove::<B>(entity).is_none());
    assert_eq!(world.structural_revision(), removed);
}

#[test]
fn stale_remove_and_despawn_never_touch_the_reused_generation() {
    let mut world = world();
    let first = world.spawn_id((A(1),));
    assert!(world.despawn(first));
    let second = world.spawn_id((A(7),));
    assert_eq!(first.local_index(), second.local_index());
    assert_eq!(second.generation(), first.generation() + 1);
    assert!(!world.despawn(first));
    assert!(world.remove::<A>(first).is_none());
    assert!(world.is_alive(second));
    assert_eq!(world.get::<A>(second).as_deref().as_deref(), Some(&A(7)));
    assert_eq!(world.len(), 1);
}

#[test]
fn stale_set_is_rejected_without_overwriting_the_new_occupant() {
    let mut world = world();
    let first = world.spawn_id(());
    world.despawn(first);
    let second = world.spawn_id((A(7),));
    let before = world.structural_revision();
    assert!(catch_unwind(AssertUnwindSafe(|| world.set(first, A(2)))).is_err());
    assert_eq!(world.get::<A>(second).as_deref().as_deref(), Some(&A(7)));
    assert_eq!(world.structural_revision(), before);
}

#[test]
fn foreign_targets_cannot_modify_a_same_index_local_entity() {
    let mut world = world();
    let local = world.spawn_id((A(7),));
    let mut other = self::world();
    let foreign = other.spawn_id(());
    assert_eq!(local.local_index(), foreign.local_index());
    let before = world.structural_revision();
    let set = catch_unwind(AssertUnwindSafe(|| world.set(foreign, A(1))));
    let remove = catch_unwind(AssertUnwindSafe(|| world.remove::<A>(foreign)));
    let despawn = catch_unwind(AssertUnwindSafe(|| world.despawn(foreign)));
    assert_eq!(set.is_err(), cfg!(debug_assertions));
    assert!(remove.unwrap().is_none());
    assert!(!despawn.unwrap());
    assert_eq!(world.get::<A>(local).as_deref().as_deref(), Some(&A(7)));
    assert!(world.is_alive(local));
    assert!(other.is_alive(foreign));
    assert_eq!(world.structural_revision(), before);
    assert_eq!(world.len(), 1);
}

#[test]
fn a_panicking_custom_bundle_drops_once_and_keeps_partial_data_valid() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();
    assert!(catch_unwind(AssertUnwindSafe(|| {
        world.spawn_id(PanickingBundle(drops.clone()))
    })).is_err());
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(world.len(), 1);
    let entity = nagara_ecs::query::<()>().iter::<Entity>(&world).next().unwrap();
    assert_eq!(world.get::<A>(entity).as_deref().as_deref(), Some(&A(42)));
    assert!(world.despawn(entity));
    world.spawn_id((A(9), B(10)));
    assert_eq!(world.len(), 1);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}
