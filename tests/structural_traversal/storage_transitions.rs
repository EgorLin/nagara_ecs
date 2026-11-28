use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use nagara_ecs::{Component, Entity, With, Without, World, WorldConfig, query};

use super::fixture::{Active, Position};

#[test]
fn live_structural_edits_survive_production_page_and_chunk_growth() {
    let mut world = World::builder()
        .config(WorldConfig { entity_capacity: 8192, base_clusters: 1 })
        .types::<Position>()
        .tags::<Active>()
        .build();
    assert!(query::<()>().entities(&mut world).next().is_none());
    for _ in query::<()>().dense::<&Position>(&world) {
        panic!("run in an empty world");
    }

    let anchor = world.spawn((Position(10),)).id();
    let mut ids = vec![anchor];
    let checkpoints = [1, 63, 64, 65, 255, 256, 257, 4095, 4096, 4097];
    for (step, count) in checkpoints.into_iter().enumerate() {
        for mut entry in query::<()>().entities(&mut world) {
            if entry.id() == anchor {
                for slot in ids.len()..count {
                    let id = entry.spawn((Position(slot as i32 * 3),));
                    assert_eq!(id.local_index() as usize, slot);
                    ids.push(id);
                }
                assert_eq!(entry.read::<Position>().0, 10 + step as i32);
                entry.write::<Position>().0 += 1;
                break;
            }
        }
        assert_eq!(query::<()>().iter::<Entity>(&world).collect::<Vec<_>>(), ids);
        assert_eq!(world.len(), count);
        let stats = world.stats();
        assert_eq!(stats.allocated_pages, count.div_ceil(256));
        assert_eq!(stats.allocated_chunks, count.div_ceil(4096));
        assert_eq!(stats.assigned_slots, count.div_ceil(256) * 256);
        assert_eq!(
            world.len() + stats.free_slots + stats.retired_slots,
            stats.assigned_slots,
        );
    }

    let mut next_slot = 0;
    for (run, values) in query::<()>().dense::<&Position>(&world) {
        assert_eq!(run.base_slot() as usize, next_slot);
        for (index, value) in values.iter().enumerate() {
            let slot = next_slot + index;
            let expected = if slot == 0 { 20 } else { slot as i32 * 3 };
            assert_eq!((run.entity(index), value.0), (ids[slot], expected));
        }
        next_slot += values.len();
    }
    assert_eq!(next_slot, ids.len());
}

#[derive(Default)]
struct Lane<const INDEX: usize>(i32);
impl<const INDEX: usize> Component for Lane<INDEX> {}

#[test]
fn mixed_width_edits_restore_filtered_dense_reads_and_writes_on_every_round() {
    let mut world = World::builder()
        .types::<(Lane<0>, Lane<1>, Lane<2>, Lane<3>, Lane<4>, Lane<5>, Lane<6>, Lane<7>)>()
        .tags::<Active>()
        .build();
    let ids = world.spawn_batch((0..258).map(|_| ()));
    let mut model = vec![[None; 8]; ids.len()];
    for round in 0..4 {
        let mut visited = 0;
        for (slot, mut row) in query::<()>().entities(&mut world).enumerate() {
            assert_eq!(row.id(), ids[slot]);
            visited += 1;
            let width = [0, 1, 2, 3, 8][(slot / 4 + round) % 5];
            let active = (slot / 8 + round) % 3 != 0;
            assert_eq!(row.has::<Active>(), round > 0 && (slot / 8 + round - 1) % 3 != 0);
            if active {
                row.set(Active);
            } else {
                row.delete::<Active>();
            }
            macro_rules! edit {
                ($($lane:literal),+) => {$(
                    let before = model[slot][$lane];
                    assert_eq!(
                        row.has::<Lane<$lane>>().then(|| row.read::<Lane<$lane>>().0),
                        before,
                        "before edit: round {round}, slot {slot}, lane {}", $lane,
                    );
                    if $lane < width {
                        let value = (round * 10_000 + slot * 8 + $lane + 1) as i32;
                        if $lane % 2 == 0 {
                            let stored = row.add::<Lane<$lane>>();
                            assert_eq!(stored.0, before.unwrap_or(0));
                            stored.0 = value;
                        } else {
                            row.set(Lane::<$lane>(value));
                        }
                        model[slot][$lane] = Some(value);
                    } else {
                        assert_eq!(row.delete::<Lane<$lane>>(), before.is_some());
                        model[slot][$lane] = None;
                    }
                )+};
            }
            edit!(0, 1, 2, 3, 4, 5, 6, 7);
        }
        assert_eq!(visited, ids.len());

        let expected: Vec<_> = ids
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(slot, id)| {
                let active = (slot / 8 + round) % 3 != 0;
                (active && model[slot][0].is_some() && model[slot][7].is_some())
                    .then(|| (id, model[slot][0].unwrap(), model[slot][7].unwrap()))
            })
            .collect();
        let mut observed = Vec::new();
        for (meta, (lane0, lane7)) in query::<With<Active>>().dense::<(&Lane<0>, &Lane<7>)>(&world) {
            for index in 0..meta.len() {
                observed.push((meta.entity(index), lane0[index].0, lane7[index].0));
            }
        }
        assert_eq!(observed, expected, "filtered dense reads at round {round}");

        for (meta, (lane0, lane7)) in
            query::<Without<Active>>().dense_mut::<(&mut Lane<0>, &Lane<7>)>(&mut world)
        {
            for index in 0..meta.len() {
                let slot = meta.entity(index).local_index() as usize;
                lane0[index].0 += lane7[index].0;
                model[slot][0] = Some(model[slot][0].unwrap() + model[slot][7].unwrap());
            }
        }
    }
}

struct Tracked<const KIND: usize> {
    drops: Arc<Mutex<Vec<usize>>>,
    panic: bool,
}
impl<const KIND: usize> Component for Tracked<KIND> {}
impl<const KIND: usize> Drop for Tracked<KIND> {
    fn drop(&mut self) {
        self.drops.lock().unwrap().push(KIND);
        assert!(!self.panic, "intentional victim payload drop panic");
    }
}

type First = Tracked<0>;
type Second = Tracked<1>;

#[test]
fn structural_destroy_releases_identity_and_remaining_payloads_before_unwind_returns() {
    let mut world = World::builder().types::<(First, Second, Position)>().build();
    let anchor = world.spawn_id((Position(10),));
    let drops = Arc::new(Mutex::new(Vec::new()));
    let old = world.spawn_id((
        First { drops: drops.clone(), panic: true },
        Second { drops: drops.clone(), panic: false },
        Position(20),
    ));
    let error = catch_unwind(AssertUnwindSafe(|| {
        world.entity_mut(old).unwrap().despawn();
    }))
    .unwrap_err();
    assert_eq!(error.downcast_ref::<&str>(), Some(&"intentional victim payload drop panic"));
    assert!(!world.is_alive(old));
    assert_eq!(world.len(), 1);
    let mut observed = drops.lock().unwrap().clone();
    observed.sort_unstable();
    assert_eq!(observed, [0, 1]);
    let replacement = world.spawn((Position(30),));
    let fresh = replacement.id();
    assert_eq!(fresh.local_index(), old.local_index());
    assert_eq!(fresh.generation(), old.generation() + 1);
    assert!(!replacement.has::<First>() && !replacement.has::<Second>());
    drop(replacement);
    world.entity_mut(anchor).unwrap().write::<Position>().0 += 1;
    assert_eq!(
        query::<()>().iter::<&Position>(&world).map(|value| value.0).collect::<Vec<_>>(),
        [11, 30]
    );
    drop(world);
    assert_eq!(drops.lock().unwrap().len(), 2);
}
