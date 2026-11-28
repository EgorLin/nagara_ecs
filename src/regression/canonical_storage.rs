//! Canonical initialized column ownership through `World` access.
//!
//! These cases exercise real point and batch mutation rather than a private
//! page in isolation: non-`Clone`/non-`Default` values, late slots, logical
//! gaps, full 64-slot runs, replacement/take ownership, ZST metadata, and the
//! batch/identity oracle.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use nagara_ecs::{Component, Entity, QueryData, RunData, World, WorldConfig};

#[derive(Debug)]
struct Marker(u32);
impl Component for Marker {}

struct Tracked {
    value: u32,
    drops: Arc<AtomicUsize>,
}

impl Component for Tracked {}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

struct Flag;
impl Component for Flag {}

struct PanicDrop {
    value: u32,
    armed: bool,
    drops: Arc<AtomicUsize>,
    panic_guard: Arc<AtomicBool>,
}

impl Component for PanicDrop {}

impl PanicDrop {
    fn tracked(value: u32, armed: bool) -> (Self, Arc<AtomicUsize>) {
        let drops = Arc::new(AtomicUsize::new(0));
        (
            PanicDrop {
                value,
                armed,
                drops: drops.clone(),
                panic_guard: Arc::new(AtomicBool::new(false)),
            },
            drops,
        )
    }
}

impl Drop for PanicDrop {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        if self.armed && !self.panic_guard.swap(true, Ordering::SeqCst) {
            panic!("intentional component drop panic");
        }
    }
}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(Marker, Tracked, Flag, PanicDrop)>()
        .build()
}

fn spawn_slots(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count).map(|_| world.spawn_id(())).collect()
}

fn marker_value(slot: usize) -> u32 {
    1000 + slot as u32
}

#[test]
fn late_slot_253_stores_a_non_clone_non_default_value() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 254);
    let late = entities[253];
    assert_eq!(late.local_index(), 253);

    assert!(world.set(late, Marker(253)).is_none());
    assert_eq!(world.get::<Marker>(late).map(|marker| marker.0), Some(253));

    world
        .get_mut::<Marker>(late)
        .expect("late slot is present")
        .0 = 254;
    assert_eq!(world.get::<Marker>(late).map(|marker| marker.0), Some(254));

    assert_eq!(
        world.remove::<Marker>(late).map(|marker| marker.0),
        Some(254)
    );
    assert!(world.get::<Marker>(late).is_none());
}

#[test]
fn public_run_data_accepts_cross_block_empty_and_full_segment_ranges() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 256);
    for (slot, &entity) in entities.iter().enumerate() {
        assert!(world.set(entity, Marker(slot as u32)).is_none());
    }

    let state = <&Marker as QueryData>::init_state(&world);
    let fetch = <&Marker as QueryData>::fetch(&state, &world, 0, 0).expect("segment 0 has a page");

    // SAFETY: slots 63..65 are inside the fetched segment, initialized, and
    // only shared.
    let cross = unsafe { <&Marker as RunData>::run(&fetch, 63, 2) };
    assert_eq!(cross.len(), 2);
    assert_eq!((cross[0].0, cross[1].0), (63, 64));

    // SAFETY: an empty range needs no initialized slot.
    let empty = unsafe { <&Marker as RunData>::run(&fetch, 0, 0) };
    assert!(empty.is_empty());
    // SAFETY: the empty range sits at the segment end.
    let end_empty = unsafe { <&Marker as RunData>::run(&fetch, 256, 0) };
    assert!(end_empty.is_empty());

    // SAFETY: the full segment is initialized and shared.
    let full = unsafe { <&Marker as RunData>::run(&fetch, 0, 256) };
    assert_eq!(full.len(), 256);
    assert_eq!(full[255].0, 255);
}

#[test]
fn fragmented_pages_never_bridge_logical_gaps_or_block_edges() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 256);

    let mut slots = vec![0, 1, 2, 10, 11, 63, 64, 65, 66, 100, 200, 255];
    slots.extend(128..192);
    for &slot in &slots {
        assert!(world.set(entities[slot], Marker(slot as u32)).is_none());
    }

    let mut runs = Vec::new();
    for (meta, run) in nagara_ecs::query::<()>().dense::<&Marker>(&world) {
        runs.push((meta.base_slot(), meta.len()));
        for (index, marker) in run.iter().enumerate() {
            let slot = meta.base_slot() as usize + index;
            assert_eq!(marker.0, slot as u32, "run value must follow logical slots");
        }
    }

    assert_eq!(
        runs,
        vec![
            (0, 3),
            (10, 2),
            (63, 1),
            (64, 3),
            (100, 1),
            (128, 64),
            (200, 1),
            (255, 1),
        ],
        "physically adjacent packed values across a gap stay separate runs"
    );

    let per_item: Vec<(Entity, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity, marker.0))
        .collect();
    assert_eq!(per_item.len(), slots.len());
    for (entity, value) in per_item {
        assert_eq!(
            entity, entities[value as usize],
            "query identity follows the slot"
        );
    }
}

#[test]
fn replacement_take_and_world_drop_release_each_value_once() {
    let drops = Arc::new(AtomicUsize::new(0));
    {
        let mut world = world_with(4096);
        let entities = spawn_slots(&mut world, 260);
        world.set(
            entities[0],
            Tracked {
                value: 1,
                drops: drops.clone(),
            },
        );
        world.set(
            entities[253],
            Tracked {
                value: 2,
                drops: drops.clone(),
            },
        );
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        let replaced = world.set(
            entities[0],
            Tracked {
                value: 3,
                drops: drops.clone(),
            },
        );
        assert_eq!(replaced.map(|tracked| tracked.value), Some(1));
        assert_eq!(
            drops.load(Ordering::SeqCst),
            1,
            "the returned value drops once"
        );

        let taken = world
            .remove::<Tracked>(entities[253])
            .expect("late value is present");
        assert_eq!(taken.value, 2);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "take returns ownership");
        drop(taken);
        assert_eq!(drops.load(Ordering::SeqCst), 2);
    }
    assert_eq!(
        drops.load(Ordering::SeqCst),
        3,
        "world drop releases exactly the remaining canonical value"
    );
}

#[test]
fn batch_writes_share_the_canonical_owner_and_keep_identity() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 256);
    let slots: Vec<usize> = (0..256).filter(|slot| slot % 3 != 1).collect();

    let previous = world.set_batch(
        slots
            .iter()
            .map(|&slot| (entities[slot], Marker(slot as u32))),
    );
    assert_eq!(previous.len(), slots.len());
    assert!(previous.iter().all(Option::is_none));

    let per_item: Vec<(Entity, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity, marker.0))
        .collect();
    assert_eq!(per_item.len(), slots.len());
    for &slot in &slots {
        assert_eq!(
            world.get::<Marker>(entities[slot]).map(|marker| marker.0),
            Some(slot as u32)
        );
        let found = per_item
            .iter()
            .find(|(entity, _)| *entity == entities[slot])
            .expect("batched entity is queryable");
        assert_eq!(found.1, slot as u32);
    }
    assert!(world.get::<Marker>(entities[1]).is_none());
}

#[test]
fn zero_sized_components_keep_only_slot_metadata() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 300);

    for slot in [0, 63, 64, 255, 256, 299] {
        assert!(world.set(entities[slot], Flag).is_none());
        assert!(world.get::<Flag>(entities[slot]).is_some());
    }
    assert!(world.set(entities[0], Flag).is_some(), "ZST replacement");

    for slot in [0, 255] {
        assert!(world.remove::<Flag>(entities[slot]).is_some());
        assert!(world.get::<Flag>(entities[slot]).is_none());
    }
    assert!(world.get::<Flag>(entities[64]).is_some());
}

#[test]
fn panicking_returned_values_leave_packed_neighbors_intact() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 300);
    world.set(entities[1], Marker(11));
    world.set(entities[2], Marker(12));
    world.set(entities[4], Marker(14));

    let (armed_old, old_drops) = PanicDrop::tracked(1, true);
    world.set(entities[0], armed_old);
    let (replacement, replacement_drops) = PanicDrop::tracked(10, false);
    let replaced = world
        .set(entities[0], replacement)
        .expect("replacement returns the previous value");
    let panic = catch_unwind(AssertUnwindSafe(|| drop(replaced)));
    assert!(panic.is_err());
    assert_eq!(old_drops.load(Ordering::SeqCst), 1);

    let (armed_taken, taken_drops) = PanicDrop::tracked(2, true);
    world.set(entities[3], armed_taken);
    let taken = world
        .remove::<PanicDrop>(entities[3])
        .expect("take returns the value");
    let panic = catch_unwind(AssertUnwindSafe(|| drop(taken)));
    assert!(panic.is_err());
    assert_eq!(taken_drops.load(Ordering::SeqCst), 1);

    assert_eq!(
        world.get::<PanicDrop>(entities[0]).map(|p| p.value),
        Some(10)
    );
    assert!(world.get::<PanicDrop>(entities[3]).is_none());
    world
        .get_mut::<Marker>(entities[2])
        .expect("neighbor present")
        .0 = 22;
    let queried: Vec<(u32, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity.local_index(), marker.0))
        .collect();
    assert_eq!(queried, vec![(1, 11), (2, 22), (4, 14)]);

    drop(world);
    assert_eq!(replacement_drops.load(Ordering::SeqCst), 1);
}

#[test]
fn world_drop_after_a_panicking_page_still_releases_every_value_once() {
    let slots = [0usize, 1, 253, 256, 4096];
    let counters: Vec<Arc<AtomicUsize>> = slots
        .iter()
        .map(|_| Arc::new(AtomicUsize::new(0)))
        .collect();
    let panic_guard = Arc::new(AtomicBool::new(false));

    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut world = world_with(8192);
        let entities = spawn_slots(&mut world, 4097);
        for (index, &slot) in slots.iter().enumerate() {
            world.set(
                entities[slot],
                PanicDrop {
                    value: slot as u32,
                    armed: slot == 0,
                    drops: counters[index].clone(),
                    panic_guard: panic_guard.clone(),
                },
            );
        }
    }));

    assert!(
        result.is_err(),
        "the armed page value panics during world drop"
    );
    for counter in &counters {
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "including values after the panic on the same and later pages"
        );
    }
}

#[test]
fn despawn_after_a_panicking_clear_removes_the_page_slot_once() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 300);
    world.set(entities[254], Marker(7));
    let (armed, drops) = PanicDrop::tracked(1, true);
    world.set(entities[253], armed);

    let result = catch_unwind(AssertUnwindSafe(|| world.despawn(entities[253])));
    assert!(result.is_err());
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(
        world.get::<PanicDrop>(entities[253]).is_none(),
        "the page slot is removed before its Drop runs"
    );
    assert_eq!(world.get::<Marker>(entities[254]).map(|m| m.0), Some(7));

    let (survivor, survivor_drops) = PanicDrop::tracked(2, false);
    world.set(entities[100], survivor);
    assert_eq!(
        world.get::<PanicDrop>(entities[100]).map(|p| p.value),
        Some(2)
    );

    drop(world);
    assert_eq!(survivor_drops.load(Ordering::SeqCst), 1);
}

#[test]
fn mutable_query_loans_survive_later_gap_and_page_fetches() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 320);
    for slot in (0..128).chain(140..300) {
        world.set(entities[slot], Marker(slot as u32));
    }

    {
        let mut q = nagara_ecs::query::<()>();
        let mut query = q.iter_mut::<&mut Marker>(&mut world);
        let iter = query.by_ref();
        let first = iter.next().expect("slot 0");
        let second = iter.next().expect("slot 1");
        assert_eq!((first.0, second.0), (0, 1));

        let mut gap = None;
        let mut cross_page = None;
        for marker in iter.by_ref() {
            match marker.0 {
                140 => gap = Some(marker),
                256 => cross_page = Some(marker),
                _ => {}
            }
        }
        let gap = gap.expect("slot 140 follows the logical gap");
        let cross_page = cross_page.expect("slot 256 crosses the page");

        // The earliest loans are used only after later same-page and
        // page-crossing fetches have run.
        first.0 = 900;
        second.0 = 901;
        gap.0 = 902;
        cross_page.0 = 903;
    }

    assert_eq!(world.get::<Marker>(entities[0]).map(|m| m.0), Some(900));
    assert_eq!(world.get::<Marker>(entities[1]).map(|m| m.0), Some(901));
    assert_eq!(world.get::<Marker>(entities[140]).map(|m| m.0), Some(902));
    assert_eq!(world.get::<Marker>(entities[256]).map(|m| m.0), Some(903));
    assert_eq!(world.get::<Marker>(entities[127]).map(|m| m.0), Some(127));
    assert_eq!(world.get::<Marker>(entities[299]).map(|m| m.0), Some(299));
}

#[test]
fn retained_shared_item_crosses_a_page_then_full_hole_full() {
    let mut world = world_with(4096);
    let entities = spawn_slots(&mut world, 512);
    for (slot, &entity) in entities.iter().enumerate() {
        assert_eq!(entity.local_index() as usize, slot);
        assert!(world.set(entity, Marker(marker_value(slot))).is_none());
    }
    let oracle: Vec<(u32, u32)> = (0..512)
        .map(|slot| (slot as u32, marker_value(slot)))
        .collect();

    // Keep a page-0 shared item alive while the cursor opens page 1.
    let (first, boundary) = {
        let mut q = nagara_ecs::query::<()>();
        let mut query = q.iter::<(Entity, &Marker)>(&world);
        let (first_entity, first) = query.next().expect("slot 0");
        assert_eq!(first_entity, entities[0]);
        let boundary = query
            .by_ref()
            .find(|(entity, _)| entity.local_index() == 256)
            .expect("slot 256 opens the next page");
        (first, boundary)
    };
    assert_eq!(
        first.0,
        marker_value(0),
        "slot 0 is still correct after the cursor crossed a page"
    );
    assert_eq!(
        boundary.1.0,
        marker_value(256),
        "slot 256 reads its own page"
    );
    // Guards must be gone before any structural edit.
    let _ = first;
    let _ = boundary;

    let full: Vec<(u32, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity.local_index(), marker.0))
        .collect();
    assert_eq!(full, oracle);

    let hole = 128usize;
    {
        let mut entry = nagara_ecs::query::<()>()
            .entities(&mut world)
            .find(|entry| entry.id() == entities[hole])
            .expect("hole target is live");
        assert!(entry.delete::<Marker>());
    }
    assert!(
        world.get::<Marker>(entities[hole]).is_none(),
        "a sparse hole must not return a packed neighbor"
    );
    assert_eq!(
        world.get::<Marker>(entities[hole - 1]).map(|m| m.0),
        Some(marker_value(hole - 1))
    );
    assert_eq!(
        world.get::<Marker>(entities[hole + 1]).map(|m| m.0),
        Some(marker_value(hole + 1))
    );
    assert_eq!(
        world.get::<Marker>(entities[256]).map(|m| m.0),
        Some(marker_value(256)),
        "the next page is unaffected by a page-0 hole"
    );

    let sparse: Vec<(u32, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity.local_index(), marker.0))
        .collect();
    let expected_sparse: Vec<(u32, u32)> = oracle
        .iter()
        .copied()
        .filter(|(slot, _)| *slot != hole as u32)
        .collect();
    assert_eq!(sparse, expected_sparse);
    assert!(
        !sparse.iter().any(|&(_, value)| value == marker_value(hole)),
        "no surviving slot may expose the hole's old value"
    );

    {
        let mut entry = nagara_ecs::query::<()>()
            .entities(&mut world)
            .find(|entry| entry.id() == entities[hole])
            .expect("hole target is live");
        assert!(!entry.has::<Marker>());
        entry.set(Marker(marker_value(hole)));
    }
    let restored: Vec<(u32, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity.local_index(), marker.0))
        .collect();
    assert_eq!(
        restored, oracle,
        "restoring the slot recreates the full page"
    );
    assert_eq!(
        world.get::<Marker>(entities[255]).map(|m| m.0),
        Some(marker_value(255))
    );
    assert_eq!(
        world.get::<Marker>(entities[256]).map(|m| m.0),
        Some(marker_value(256))
    );
}

#[test]
fn generation_snapshot_tracks_reused_slots_across_a_skipped_segment() {
    let mut world = world_with(4096);
    let mut entities = spawn_slots(&mut world, 768);
    for slot in (0..256usize).chain(512..768) {
        assert!(world.set(entities[slot], Marker(marker_value(slot))).is_none());
    }
    // Segment 1 (slots 256..512) has no `Marker` and is skipped entirely.

    // Reuse slot 10 twice in segment 0: the slot ends on generation + 2.
    let stale_seg0 = entities[10];
    assert!(world.despawn(stale_seg0));
    let once = world.spawn_id(());
    assert_eq!(once.local_index(), 10);
    assert_eq!(once.generation(), stale_seg0.generation() + 1);
    assert!(world.set(once, Marker(9110)).is_none());
    assert!(world.despawn(once));
    let twice = world.spawn_id(());
    assert_eq!(twice.local_index(), 10);
    assert_eq!(twice.generation(), stale_seg0.generation() + 2);
    assert!(world.set(twice, Marker(9210)).is_none());

    // Reuse slot 522 once in segment 2, past the skipped segment, so the two
    // populated segments carry different generations at their reused slots.
    let stale_seg2 = entities[522];
    assert!(world.despawn(stale_seg2));
    let seg2 = world.spawn_id(());
    assert_eq!(seg2.local_index(), 522);
    assert_eq!(seg2.generation(), stale_seg2.generation() + 1);
    assert!(world.set(seg2, Marker(9522)).is_none());

    entities[10] = twice;
    entities[522] = seg2;

    let expected: Vec<(Entity, u32)> = (0..256usize)
        .chain(512..768)
        .map(|slot| {
            let value = match slot {
                10 => 9210,
                522 => 9522,
                _ => marker_value(slot),
            };
            (entities[slot], value)
        })
        .collect();

    let item: Vec<(Entity, u32)> = nagara_ecs::query::<()>().iter::<(Entity, &Marker)>(&world)
        .map(|(entity, marker)| (entity, marker.0))
        .collect();
    assert_eq!(
        item, expected,
        "per-item ids and values must track each segment's own generations"
    );

    let mut dense = Vec::new();
    for (meta, run) in nagara_ecs::query::<()>().dense::<&Marker>(&world) {
        for (index, marker) in run.iter().enumerate() {
            dense.push((meta.entity(index), marker.0));
        }
    }
    assert_eq!(
        dense, expected,
        "dense RunMeta entities must track each segment's own generations"
    );

    for stale in [stale_seg0, once, stale_seg2] {
        assert!(
            !item.iter().any(|(entity, _)| *entity == stale),
            "item query leaked stale id {stale:?}"
        );
        assert!(
            !dense.iter().any(|(entity, _)| *entity == stale),
            "dense run leaked stale id {stale:?}"
        );
        assert!(!world.is_alive(stale), "reused slot must reject its old id");
    }
    assert!(item.iter().any(|(entity, _)| *entity == twice));
    assert!(item.iter().any(|(entity, _)| *entity == seg2));
}

#[test]
fn mixed_next_then_dense_reloads_generations_after_a_skipped_segment() {
    let mut world = world_with(4096);
    let mut entities = spawn_slots(&mut world, 768);
    for slot in (0..256usize).chain(512..768) {
        assert!(world.set(entities[slot], Marker(marker_value(slot))).is_none());
    }
    // Segment 1 (slots 256..512) has no `Marker` and is skipped entirely.

    // Segment 0 keeps generation + 2 at offset 10; segment 2 keeps generation
    // + 1 at its own offset 10. A stale snapshot reused past the skipped
    // segment therefore builds a wrong id for slot 522.
    let stale_seg0 = entities[10];
    assert!(world.despawn(stale_seg0));
    let seg0_first = world.spawn_id(());
    assert_eq!(seg0_first.local_index(), 10);
    assert!(world.set(seg0_first, Marker(9110)).is_none());
    assert!(world.despawn(seg0_first));
    let seg0_reused = world.spawn_id(());
    assert_eq!(seg0_reused.local_index(), 10);
    assert_eq!(seg0_reused.generation(), stale_seg0.generation() + 2);
    assert!(world.set(seg0_reused, Marker(9210)).is_none());

    let stale_seg2 = entities[522];
    assert!(world.despawn(stale_seg2));
    let seg2_reused = world.spawn_id(());
    assert_eq!(seg2_reused.local_index(), 522);
    assert_eq!(seg2_reused.generation(), stale_seg2.generation() + 1);
    assert!(world.set(seg2_reused, Marker(9522)).is_none());

    entities[10] = seg0_reused;
    entities[522] = seg2_reused;

    let mut state = nagara_ecs::query::<()>();
    let prefix: Vec<u32> = state
        .iter::<&Marker>(&world)
        .take(64)
        .map(|marker| marker.0)
        .collect();
    let expected_prefix: Vec<u32> = (0..64)
        .map(|slot| if slot == 10 { 9210 } else { marker_value(slot) })
        .collect();
    assert_eq!(prefix, expected_prefix, "prefix follows segment 0 slots");

    let mut dense = Vec::new();
    for (meta, run) in state.dense::<&Marker>(&world) {
        for (index, marker) in run.iter().enumerate() {
            dense.push((meta.entity(index), marker.0));
        }
    }
    let dense: Vec<_> = dense.into_iter().skip(64).collect();

    let expected: Vec<(Entity, u32)> = (64..256usize)
        .chain(512..768)
        .map(|slot| {
            let value = if slot == 522 { 9522 } else { marker_value(slot) };
            (entities[slot], value)
        })
        .collect();
    assert_eq!(
        dense, expected,
        "dense runs after the prefix must reload segment 2 generations"
    );

    for stale in [stale_seg0, seg0_first, stale_seg2] {
        assert!(
            !dense.iter().any(|(entity, _)| *entity == stale),
            "mixed cursor leaked stale id {stale:?}"
        );
    }
    assert!(dense.iter().any(|(entity, _)| *entity == seg2_reused));

    drop(state);
    assert_eq!(world.get::<Marker>(seg0_reused).map(|m| m.0), Some(9210));
    assert_eq!(world.get::<Marker>(seg2_reused).map(|m| m.0), Some(9522));
    assert!(!world.is_alive(stale_seg0));
    assert!(!world.is_alive(stale_seg2));
}
