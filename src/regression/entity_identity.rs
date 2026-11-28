//! Adversarial entity identity and lifecycle coverage through the public API.
//!
//! Covers world-tagged IDs, live-world rejection, retire-on-wrap, `Send + Sync`
//! bounds, component metadata, cross-world checks, and entity lifecycle.

use nagara_ecs::{Component, Entity, Resource, World};

#[derive(Debug, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Debug, PartialEq)]
struct Velocity(f32);
impl Component for Velocity {}

#[derive(Debug, PartialEq)]
struct Mass(f32);
impl Component for Mass {}

#[derive(Debug, PartialEq, Default)]
struct Counter(u32);
impl Resource for Counter {}

fn world() -> World {
    World::builder()
        .types::<(Position, Velocity, Mass)>()
        .build()
}

#[test]
fn query2_after_slot_reuse_returns_only_the_new_entity_and_values() {
    let mut w = world();
    let old = w.spawn_id(());
    w.set(old, Position(1.0));
    w.set(old, Velocity(2.0));
    assert!(w.despawn(old));

    let new = w.spawn_id(());
    assert_eq!(new.local_index(), old.local_index());
    assert_ne!(new.generation(), old.generation());

    // The recycled slot must carry no data from the destroyed entity.
    assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&w).count(), 0);
    assert!(!w.has::<Position>(new));

    w.set(new, Position(10.0));
    w.set(new, Velocity(20.0));
    let seen: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&w)
        .map(|(e, p, v)| (e, p.0, v.0))
        .collect();
    assert_eq!(seen, vec![(new, 10.0, 20.0)]);
}

#[test]
fn for_each2_mut_after_slot_reuse_visits_only_the_new_components() {
    let mut w = world();
    let old = w.spawn_id(());
    w.set(old, Position(1.0));
    w.set(old, Velocity(2.0));
    assert!(w.despawn(old));

    let new = w.spawn_id(());
    assert_eq!(new.local_index(), old.local_index());

    let mut visited = Vec::new();
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w).for_each(|(e, p, v)| {
        visited.push(e);
        p.0 += v.0;
    });
    assert!(visited.is_empty(), "an empty recycled slot must not be visited");

    w.set(new, Position(10.0));
    w.set(new, Velocity(3.0));
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w).for_each(|(e, p, v)| {
        visited.push(e);
        p.0 += v.0;
        v.0 *= 2.0;
    });
    assert_eq!(visited, vec![new]);
    assert_eq!(w.get::<Position>(new).map(|p| p.0), Some(13.0));
    assert_eq!(w.get::<Velocity>(new).map(|v| v.0), Some(6.0));
}

#[test]
fn for_each2_mut_handles_non_adjacent_component_ids_in_both_orders() {
    let mut w = world();
    let e = w.spawn_id(());
    w.set(e, Position(1.0)); // id 0

    let other = w.spawn_id(());
    w.set(other, Velocity(2.0)); // id 1 sits between the non-adjacent 0 and 2

    w.set(e, Mass(10.0)); // id 2
    let mut visited = Vec::new();
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Mass)>(&mut w).for_each(|(entity, p, m)| {
        visited.push(entity);
        p.0 += m.0;
    });
    assert_eq!(visited, vec![e]);
    assert_eq!(w.get::<Position>(e).map(|p| p.0), Some(11.0));

    // Mutable tuple order need not match component declaration order.
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Mass, &mut Position)>(&mut w).for_each(|(entity, m, p)| {
        assert_eq!(entity, e);
        m.0 += p.0;
    });
    assert_eq!(w.get::<Mass>(e).map(|m| m.0), Some(21.0));
}

#[test]
fn stale_destroy_cannot_clear_the_reused_slots_components() {
    let mut w = world();
    let first = w.spawn_id(());
    w.set(first, Position(1.0));
    assert!(w.despawn(first));

    let second = w.spawn_id(());
    assert_eq!(second.local_index(), first.local_index());
    w.set(second, Position(2.0));
    w.set(second, Velocity(4.0));

    // A stale handle names the same slot but not the same generation.
    assert!(!w.despawn(first));
    assert!(w.is_alive(second));
    assert_eq!(w.get::<Position>(second).map(|p| p.0), Some(2.0));
    assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&w).count(), 1);
    let mut visited = Vec::new();
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w).for_each(|(e, p, v)| {
        visited.push(e);
        p.0 += v.0;
    });
    assert_eq!(visited, vec![second]);
    assert_eq!(w.get::<Position>(second).map(|p| p.0), Some(6.0));
}

#[test]
fn has_tracks_remove_destroy_and_reuse() {
    let mut w = world();
    let e = w.spawn_id(());
    assert!(!w.has::<Position>(e));

    w.set(e, Position(1.0));
    assert!(w.has::<Position>(e));

    assert_eq!(w.remove::<Position>(e), Some(Position(1.0)));
    assert!(!w.has::<Position>(e));

    w.set(e, Position(2.0));
    assert!(w.despawn(e));
    assert!(!w.has::<Position>(e));

    let reused = w.spawn_id(());
    assert_eq!(reused.local_index(), e.local_index());
    assert!(!w.has::<Position>(reused));
    assert!(!w.has::<Position>(e), "the stale handle stays rejected");
}

#[test]
fn foreign_world_handles_are_rejected_and_do_not_leak_into_queries() {
    let mut owner = world();
    let mut other = world();

    let foreign = owner.spawn_id(());
    owner.set(foreign, Position(1.0));
    owner.set(foreign, Velocity(2.0));

    assert!(!other.is_alive(foreign));
    assert_eq!(other.resolve(foreign), None);
    assert!(other.get::<Position>(foreign).is_none());
    assert!(other.get_mut::<Position>(foreign).is_none());
    assert!(!other.has::<Position>(foreign));
    assert!(other.remove::<Position>(foreign).is_none());
    assert!(!other.despawn(foreign));
    assert_eq!(nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&other).count(), 0);
    let mut visited = 0;
    nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut other).for_each(|(_, _, _)| visited += 1);
    assert_eq!(visited, 0);

    // The same local index + generation in a live world is still a distinct handle.
    let local = other.spawn_id(());
    assert_eq!(local.local_index(), foreign.local_index());
    assert_eq!(local.generation(), foreign.generation());
    assert_ne!(local.world_id(), foreign.world_id());
    assert_ne!(local, foreign);

    other.set(local, Position(9.0));
    other.set(local, Velocity(3.0));
    let seen: Vec<_> = nagara_ecs::query::<()>().iter::<(Entity, &Position, &Velocity)>(&other)
        .map(|(e, p, v)| (e, p.0, v.0))
        .collect();
    assert_eq!(seen, vec![(local, 9.0, 3.0)]);

    // The owner is untouched by every rejected operation.
    assert!(owner.is_alive(foreign));
    assert_eq!(owner.get::<Position>(foreign).map(|p| p.0), Some(1.0));
}

#[test]
fn resources_are_per_world_and_survive_entity_churn() {
    let mut a = world();
    let mut b = world();

    a.insert_resource(Counter(1));
    assert!(b.get_resource::<Counter>().is_none());
    assert_eq!(a.get_resource::<Counter>(), Some(&Counter(1)));

    b.insert_resource(Counter(2));
    assert_eq!(a.get_resource::<Counter>(), Some(&Counter(1)));
    assert_eq!(b.get_resource::<Counter>(), Some(&Counter(2)));

    let e = a.spawn_id(());
    assert!(a.despawn(e));
    assert_eq!(a.get_resource::<Counter>(), Some(&Counter(1)));

    assert_eq!(b.remove_resource::<Counter>(), Some(Counter(2)));
    assert!(b.get_resource::<Counter>().is_none());
    assert_eq!(a.get_resource::<Counter>(), Some(&Counter(1)));
}

#[test]
fn worlds_created_concurrently_get_distinct_ids_and_isolated_storage() {
    use std::sync::{Arc, Barrier};

    const THREADS: usize = 8;
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut world = world();
                let entity = world.spawn_id(());
                world.set(entity, Position(i as f32));
                // Every world is alive at this point, so their ids must be distinct.
                barrier.wait();
                let id = world.id();
                let value = world.get::<Position>(entity).map(|p| p.0);
                (id, value)
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    for (i, (_, value)) in results.iter().enumerate() {
        assert_eq!(*value, Some(i as f32), "world {i} sees a foreign component");
    }
    for i in 0..THREADS {
        for j in i + 1..THREADS {
            assert_ne!(
                results[i].0, results[j].0,
                "concurrent live worlds shared a world id"
            );
        }
    }
}

#[test]
fn component_resource_and_world_are_send_and_sync() {
    fn require_send_sync<T: Send + Sync>() {}

    // These bodies only compile if the supertraits hold.
    fn component_is_send_sync<T: Component>() {
        require_send_sync::<T>();
    }
    fn resource_is_send_sync<T: Resource>() {
        require_send_sync::<T>();
    }

    component_is_send_sync::<Position>();
    resource_is_send_sync::<Counter>();
    require_send_sync::<World>();
    require_send_sync::<Entity>();
}
