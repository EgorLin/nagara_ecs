//! Adversarial coverage for the per-segment present-component mask.
//!
//! The invariant under test: for every live slot, every present component's bit
//! is set in its segment's mask. The observable failure mode of a missing bit is
//! that `despawn` leaves the value (and its column presence bit) in the slot, so
//! a later entity that reuses the slot silently inherits the component.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{ClusterId, Component, Entity, EntityType, World};

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Mark(u32);
impl Component for Mark {}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Tag;
impl Component for Tag {}

struct Dropper {
    drops: Arc<AtomicUsize>,
}
impl Component for Dropper {}
impl Drop for Dropper {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

macro_rules! component_types {
    ($( $name:ident ),+ $(,)?) => {
        $(
            #[derive(Debug, PartialEq, Eq, Clone, Copy)]
            struct $name(u32);
            impl Component for $name {}
        )+
    };
}

component_types!(K0, K1, K2, K3, K4, K5, K6, K7, K8, K64);

struct TypeA;
impl EntityType for TypeA {
    const ID: u8 = 1;
}

struct TypeB;
impl EntityType for TypeB {
    const ID: u8 = 2;
}

fn world() -> World {
    World::builder()
        .types::<(Mark, Tag, Dropper, K0, K1, K2, K3, K4, K5, K6, K7, K8)>()
        .build()
}

/// `set_batch` must set the bit for every touched segment even when the input
/// is interleaved across segments, reverses order, and repeats a slot.
#[test]
fn set_batch_sets_every_touched_segment_bit() {
    let mut world = world();
    let entities: Vec<Entity> = (0..700).map(|_| world.spawn_id(())).collect();

    // Segments 0, 1, and 2 are all touched; the last entity in each segment and
    // one repeat are included so "last segment only" bookkeeping is exposed.
    let seg0 = entities[0];
    let seg0_last = entities[255];
    let seg1 = entities[256];
    let seg1_mid = entities[300];
    let seg2 = entities[512];
    let seg2_last = entities[699];

    let previous = world.set_batch(vec![
        (seg0, Mark(10)),
        (seg2, Mark(20)),
        (seg1, Mark(30)),
        (seg0_last, Mark(40)),
        (seg2_last, Mark(50)),
        (seg1_mid, Mark(60)),
        (seg2, Mark(70)),
        (seg0, Mark(80)),
    ]);
    assert_eq!(
        previous,
        vec![None, None, None, None, None, None, Some(Mark(20)), Some(Mark(10))]
    );

    assert_eq!(world.get::<Mark>(seg0).map(|m| m.0), Some(80));
    assert_eq!(world.get::<Mark>(seg0_last).map(|m| m.0), Some(40));
    assert_eq!(world.get::<Mark>(seg1).map(|m| m.0), Some(30));
    assert_eq!(world.get::<Mark>(seg1_mid).map(|m| m.0), Some(60));
    assert_eq!(world.get::<Mark>(seg2).map(|m| m.0), Some(70));
    assert_eq!(world.get::<Mark>(seg2_last).map(|m| m.0), Some(50));

    assert_eq!(world.despawn_batch(entities), 700);
    assert_eq!(world.len(), 0);

    // Reassign all three freed segments completely, then prove no slot inherited
    // a value that `despawn` failed to clear.
    let reused: Vec<Entity> = (0..768).map(|_| world.spawn_id(())).collect();
    for &entity in &reused {
        assert!(
            !world.has::<Mark>(entity),
            "Mark leaked into recycled slot {}",
            entity.local_index()
        );
    }
}

/// Spawning into holes created by interleaved `despawn`s produces a
/// non-contiguous slot run that crosses a segment boundary. `set_run` /
/// `insert_absent_run` must set the bit for each segment, not just the first or
/// last one.
#[test]
fn batch_spawn_fills_segment_holes_and_despawns_cleanly() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();

    let entities: Vec<Entity> = (0..512).map(|_| world.spawn_id(())).collect();
    // 128 holes in segment 0 (even offsets) and 128 holes in segment 1 (first
    // half), so the next allocation run is non-contiguous and crosses segments.
    for index in (0..256).step_by(2) {
        assert!(world.despawn(entities[index]));
    }
    for index in 256..384 {
        assert!(world.despawn(entities[index]));
    }
    assert_eq!(world.len(), 256);

    let spawned: Vec<Entity> = world.spawn_batch((0..256u32).map(|value| {
        (
            Dropper {
                drops: drops.clone(),
            },
            Mark(value),
        )
    }));
    assert_eq!(spawned.len(), 256);

    let first_segment = spawned.iter().filter(|e| e.local_index() < 256).count();
    let second_segment = spawned
        .iter()
        .filter(|e| (256..512).contains(&e.local_index()))
        .count();
    assert_eq!(first_segment, 128, "half the run must land in segment 0");
    assert_eq!(second_segment, 128, "half the run must land in segment 1");
    assert!(
        spawned.windows(2).any(|pair| {
            let a = pair[0].local_index();
            let b = pair[1].local_index();
            b != a + 1
        }),
        "the fixture must produce a non-contiguous run"
    );

    for (value, &entity) in (0..256u32).zip(&spawned) {
        assert_eq!(world.get::<Mark>(entity).map(|m| m.0), Some(value));
        assert!(world.has::<Dropper>(entity));
    }

    assert_eq!(world.despawn_batch(spawned), 256);
    assert_eq!(drops.load(Ordering::SeqCst), 256, "batch values drop once");

    let reused: Vec<Entity> = (0..512).map(|_| world.spawn_id(())).collect();
    for &entity in &reused {
        assert!(!world.has::<Mark>(entity), "Mark leaked after holes");
        assert!(
            !world.has::<Dropper>(entity),
            "Dropper leaked after holes"
        );
    }
}

/// Bundle fast paths (1-tuple bypass, 2..8-tuple fused, repeated component type
/// fallback, batch fused and batch fallback) each need the segment bit.
#[test]
fn bundle_arities_and_repeated_types_set_the_mask() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();
    let mut entities = Vec::new();

    entities.push(world.spawn_id((Mark(1),)));
    entities.push(world.spawn_id((
        Mark(2),
        Dropper {
            drops: drops.clone(),
        },
    )));
    entities.push(world.spawn_id((
        Mark(3),
        K0(0),
        K1(1),
        K2(2),
        K3(3),
        K4(4),
        K5(5),
        K6(6),
    )));
    // Repeated component type: `cached_bundle_ids` returns `None` and the
    // per-entity set fallback must still set the bit.
    entities.push(world.spawn_id((Mark(4), Mark(5))));
    assert_eq!(world.get::<Mark>(entities[3]).map(|m| m.0), Some(5));

    let one_tuple: Vec<Entity> = world.spawn_batch((0..4u32).map(|value| (K7(value),)));
    entities.extend(one_tuple);
    let repeated: Vec<Entity> =
        world.spawn_batch((0..4u32).map(|value| (K8(value), K8(value + 100))));
    entities.extend(repeated);
    let wide: Vec<Entity> = world.spawn_batch((0..4u32).map(|value| {
        (
            Mark(value),
            K0(0),
            K1(1),
            K2(2),
            K3(3),
            K4(4),
            K5(5),
            K6(6),
        )
    }));
    entities.extend(wide);

    assert_eq!(world.despawn_batch(entities.clone()), entities.len());
    assert_eq!(drops.load(Ordering::SeqCst), 1, "one Dropper dropped once");

    let reused: Vec<Entity> = (0..entities.len() + 256)
        .map(|_| world.spawn_id(()))
        .collect();
    for &entity in &reused {
        assert!(!world.has::<Mark>(entity), "Mark leaked from a bundle");
        assert!(
            !world.has::<Dropper>(entity),
            "Dropper leaked from a bundle"
        );
        assert!(!world.has::<K0>(entity), "K0 leaked from a bundle");
        assert!(!world.has::<K7>(entity), "K7 leaked from a bundle");
        assert!(!world.has::<K8>(entity), "K8 leaked from a bundle");
    }
}

/// Post-build type registration no longer exists: the builder seals the type
/// set, so a type first used after live data exists is rejected instead of
/// growing each chunk's mask-word buffer.
#[test]
fn type_registered_after_live_data_crosses_a_mask_word() {
    let mut world = World::builder()
        .config(nagara_ecs::WorldConfig {
            entity_capacity: 8192,
            base_clusters: 1,
        })
        .types::<(K0, K1)>()
        .build();

    let count = 4097usize;
    let entities: Vec<Entity> = world.spawn_batch((0..count).map(|value| {
        let value = value as u32;
        (K0(value), K1(value ^ 0x5555))
    }));
    assert_eq!(entities.len(), count);
    assert!(world.allocated_chunk_count() > 1, "fixture spans chunks");

    let result = catch_unwind(AssertUnwindSafe(|| world.set(entities[0], K64(0))));
    if cfg!(debug_assertions) {
        let payload = result.expect_err("a sealed world must reject an undeclared type");
        let message = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("<non-string panic payload>");
        assert!(
            message.contains("was not declared at build"),
            "unexpected panic: {message}"
        );
    } else {
        assert_eq!(
            result.expect("release skips an undeclared set"),
            None,
            "an undeclared type is not registered after build"
        );
        assert!(!world.has::<K64>(entities[0]));
    }
}

/// A segment filled, partially stripped of components (stale bits), fully
/// despawned, and reassigned to a different entity type must not leak or
/// double-drop.
#[test]
fn segment_recycle_after_partial_removals_does_not_leak() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();

    let mut entities = Vec::with_capacity(256);
    for value in 0..256u32 {
        let entity = world.spawn_id_in::<TypeA, _>(ClusterId::DEFAULT, (Mark(value),));
        assert!(
            world
                .set(
                    entity,
                    Dropper {
                        drops: drops.clone(),
                    }
                )
                .is_none()
        );
        entities.push(entity);
    }
    assert_eq!(
        entities[0].local_index() / 256,
        entities[255].local_index() / 256,
        "fixture must fill exactly one segment"
    );

    // Remove from every even slot; the segment mask keeps stale bits.
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            assert!(world.remove::<Mark>(entity).is_some());
        }
    }

    // Interleave the order so the free-list push order is not the slot order.
    let mut order = entities.clone();
    order.rotate_left(37);
    order.reverse();
    for &entity in &order {
        assert!(world.despawn(entity));
    }
    assert_eq!(drops.load(Ordering::SeqCst), 256);

    let recycled = world.spawn_id_in::<TypeB, _>(ClusterId::DEFAULT, (K0(7),));
    assert_eq!(recycled.local_index(), 0, "the segment must be recycled");
    assert!(!world.has::<Mark>(recycled), "type-A value survived");
    assert!(
        !world.has::<Dropper>(recycled),
        "type-A dropper survived"
    );
    assert_eq!(world.get::<K0>(recycled).map(|k| k.0), Some(7));

    let follower = world.spawn_id_in::<TypeB, _>(ClusterId::DEFAULT, (K1(8),));
    assert!(!world.has::<Mark>(follower));
    assert!(world.despawn(recycled));
    assert!(world.despawn(follower));
    assert_eq!(drops.load(Ordering::SeqCst), 256, "no extra drops on recycle");
}

/// ZSTs, component-less entities, and entities whose components were all removed
/// before despawn must all despawn without leaking.
#[test]
fn zst_componentless_and_all_removed_despawn_cleanly() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = world();

    let zst = world.spawn_id(());
    world.set(zst, Tag);
    let empty = world.spawn_id(());
    let stripped = world.spawn_id(());
    world.set(
        stripped,
        Dropper {
            drops: drops.clone(),
        },
    );
    world.set(stripped, Mark(1));
    assert!(world.remove::<Mark>(stripped).is_some());
    assert!(world.remove::<Dropper>(stripped).is_some());
    assert_eq!(drops.load(Ordering::SeqCst), 1, "removed dropper drops once");

    assert!(world.despawn(zst));
    assert!(world.despawn(empty));
    assert!(world.despawn(stripped));
    assert_eq!(drops.load(Ordering::SeqCst), 1, "despawn must not double drop");

    let reused: Vec<Entity> = (0..300).map(|_| world.spawn_id(())).collect();
    for &entity in &reused {
        assert!(!world.has::<Tag>(entity), "ZST leaked");
        assert!(!world.has::<Mark>(entity), "stripped Mark leaked");
        assert!(!world.has::<Dropper>(entity), "stripped Dropper leaked");
    }
}

/// Exhaustion must not corrupt the mask; a full despawn then recycle clears.
#[test]
fn capacity_exhaustion_then_recycle_clears_components() {
    let mut world = World::builder()
        .config(nagara_ecs::WorldConfig {
            entity_capacity: 4096,
            base_clusters: 1,
        })
        .types::<Mark>()
        .build();
    let entities: Vec<Entity> = (0..4096)
        .map(|value| world.spawn_id((Mark(value as u32),)))
        .collect();
    assert!(world.try_spawn_id(()).is_err());

    assert_eq!(world.despawn_batch(entities), 4096);
    assert_eq!(world.len(), 0);

    let reused: Vec<Entity> = (0..4096).map(|_| world.spawn_id(())).collect();
    for &entity in &reused {
        assert!(!world.has::<Mark>(entity), "Mark survived exhaustion");
    }
    assert!(world.try_spawn_id(()).is_err());
}

/// A stale generation in `set_batch` must panic (matching `set`), not
/// silently write into a foreign entity.
#[test]
#[should_panic(expected = "set: entity is not alive")]
fn set_batch_panics_on_a_stale_generation() {
    let mut world = world();
    let entity = world.spawn_id(());
    assert!(world.despawn(entity));
    world.set_batch(vec![(entity, Mark(1))]);
}

/// In release a foreign handle is skipped (`None`) and the rest of the batch
/// still sets its mask bits.
#[cfg(not(debug_assertions))]
#[test]
fn set_batch_release_skips_a_foreign_handle_without_corruption() {
    let mut world = world();
    let mut other = self::world();
    let foreign = other.spawn_id(());
    let local = world.spawn_id(());

    let previous = world.set_batch(vec![(foreign, Mark(1)), (local, Mark(2))]);
    assert_eq!(previous, vec![None, None]);
    assert_eq!(world.get::<Mark>(local).map(|m| m.0), Some(2));
    assert!(!world.has::<Mark>(foreign));

    assert!(world.despawn(local));
    let reused = world.spawn_id(());
    assert!(!world.has::<Mark>(reused), "Mark leaked after foreign batch");
}

/// With no registered types the mask is zero words; `despawn` must take the
/// full-scan path (a zero-column scan) without touching the mask.
#[test]
fn zero_registered_types_despawn_uses_the_full_scan() {
    let mut world = World::builder().build();
    let entities: Vec<Entity> = (0..300).map(|_| world.spawn_id(())).collect();
    assert_eq!(world.len(), 300);

    assert_eq!(world.despawn_batch(entities), 300);
    assert_eq!(world.len(), 0);

    let reused = world.spawn_id(());
    assert!(world.is_alive(reused));
    assert!(world.despawn(reused));
}
