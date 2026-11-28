//! Storage integration through the public API.
//!
//! Covers 256-slot segments, 4096-slot chunks, column-owned presence, lazy
//! `MaybeUninit` pages, and despawn clearing the slot in every registered column.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{Component, World, WorldConfig};

#[derive(Debug, PartialEq)]
struct Position(f32);
impl Component for Position {}

#[derive(Clone)]
struct DropCount(Arc<AtomicUsize>);

struct Tracked {
    #[allow(dead_code)]
    value: u32,
    drops: DropCount,
}

impl Component for Tracked {}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.drops.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(Position, Tracked)>()
        .build()
}

#[test]
fn values_round_trip_across_segment_and_chunk_boundaries() {
    let mut world = world_with(8192);
    let entities: Vec<_> = (0..=4096).map(|_| world.spawn_id(())).collect();
    let slots = [0, 63, 64, 255, 256, 4095, 4096];

    for &slot in &slots {
        assert_eq!(entities[slot].local_index() as usize, slot);
        world.set(entities[slot], Position(slot as f32));
    }

    for &slot in &slots {
        assert_eq!(world.get::<Position>(entities[slot]).map(|p| p.0), Some(slot as f32));
        assert!(world.has::<Position>(entities[slot]));
    }

    world.get_mut::<Position>(entities[4096]).unwrap().0 = -1.0;
    assert_eq!(world.get::<Position>(entities[4096]).map(|p| p.0), Some(-1.0));

    assert_eq!(world.remove::<Position>(entities[256]), Some(Position(256.0)));
    assert_eq!(world.get::<Position>(entities[256]), None);

    for &slot in &slots {
        assert!(world.despawn(entities[slot]));
    }
    for &slot in &slots {
        assert_eq!(world.get::<Position>(entities[slot]), None);
    }
}

#[test]
fn despawn_and_reuse_clear_the_page_slot() {
    let mut world = world_with(8192);
    let entities: Vec<_> = (0..=4096).map(|_| world.spawn_id(())).collect();
    let high = entities[4096];
    world.set(high, Position(1.0));

    assert!(world.despawn(high));
    assert_eq!(world.get::<Position>(high), None);

    let reused = world.spawn_id(());
    assert_eq!(reused.local_index(), high.local_index());
    assert_ne!(reused.generation(), high.generation());
    assert_eq!(world.get::<Position>(reused), None);

    world.set(reused, Position(2.0));
    assert_eq!(world.get::<Position>(reused).map(|p| p.0), Some(2.0));
    assert_eq!(world.get::<Position>(high), None);
}

#[test]
fn dropping_the_world_drops_every_live_component_once() {
    let drops = DropCount(Arc::new(AtomicUsize::new(0)));
    let counter = drops.0.clone();

    {
        let mut world = world_with(8192);
        let entities: Vec<_> = (0..=4096).map(|_| world.spawn_id(())).collect();
        for slot in [0, 64, 256, 4096] {
            world.set(
                entities[slot],
                Tracked { value: slot as u32, drops: drops.clone() },
            );
        }
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        assert!(world.despawn(entities[64]));
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        assert_eq!(
            world.remove::<Tracked>(entities[256]).map(|t| t.value),
            Some(256)
        );
        assert_eq!(counter.load(Ordering::SeqCst), 2, "the removed value drops when it is consumed");
    }

    assert_eq!(
        counter.load(Ordering::SeqCst),
        4,
        "removed, despawned, and world-dropped values each drop exactly once"
    );
}
