//! Public bulk run/slice iteration through `DenseIter`.
//!
//! The oracle is the per-item query iterator; every run is flattened with
//! `RunMeta::entity` and compared in ascending slot order.

use nagara_ecs::{
    Component, Entity, With, Without, World, WorldConfig, query,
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
        .types::<(A, B, C, Player, Dead)>()
        .build()
}

fn spawn_ordered(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count).map(|_| world.spawn_id(())).collect()
}

#[test]
fn dense_read_runs_match_the_per_item_iterator() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 300);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
    }

    let mut q = query::<()>();
    let expected: Vec<(Entity, i32)> = q
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();

    let mut actual = Vec::new();
    let mut run_count = 0;
    for (meta, run) in q.dense::<&A>(&world) {
        run_count += 1;
        assert_eq!(run.len(), meta.len());
        for (index, a) in run.iter().enumerate() {
            actual.push((meta.entity(index), a.0));
        }
    }

    assert_eq!(actual, expected);
    assert_eq!(run_count, 2, "300 slots = one coalesced 256-slot run and one 44-slot run");
}

#[test]
fn full_block_fast_path_yields_one_run_of_64_and_keeps_partial_boundaries() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 192);
    for (index, &entity) in entities.iter().enumerate() {
        if index < 64 || index >= 128 {
            world.set(entity, A(index as i32));
        }
    }
    for &slot in &[70usize, 71, 100, 127] {
        world.set(entities[slot], A(slot as i32));
    }

    let mut q = query::<()>();
    let expected: Vec<(Entity, i32)> = q
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();

    let mut actual = Vec::new();
    let mut runs = Vec::new();
    for (meta, run) in q.dense::<&A>(&world) {
        assert_eq!(run.len(), meta.len());
        runs.push((meta.base_slot(), meta.len()));
        for (index, a) in run.iter().enumerate() {
            let slot = meta.base_slot() as usize + index;
            assert_eq!(meta.entity(index), entities[slot]);
            assert_eq!(a.0, slot as i32);
            actual.push((meta.entity(index), a.0));
        }
    }

    assert_eq!(actual, expected);
    assert_eq!(
        runs,
        vec![(0, 64), (70, 2), (100, 1), (127, 1), (128, 64)],
        "full blocks stay one 64-slot run; partial blocks keep their boundaries"
    );
}

#[test]
fn fragmented_runs_match_and_stay_in_ascending_order() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 256);
    let slots = [0usize, 1, 2, 10, 11, 63, 64, 65, 100, 200, 255];
    for &slot in &slots {
        world.set(entities[slot], A(slot as i32));
    }

    let mut q = query::<()>();
    let expected: Vec<(Entity, i32)> = q
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();

    let mut actual = Vec::new();
    let mut runs = Vec::new();
    for (meta, run) in q.dense::<&A>(&world) {
        runs.push((meta.base_slot(), meta.len()));
        for (index, a) in run.iter().enumerate() {
            actual.push((meta.entity(index), a.0));
        }
    }

    assert_eq!(actual, expected);
    assert_eq!(
        runs,
        vec![(0, 3), (10, 2), (63, 1), (64, 2), (100, 1), (200, 1), (255, 1)]
    );
}

fn mask_bit(slot: usize, salt: u64) -> bool {
    let mut z = (slot as u64) ^ salt;
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) & 1 == 1
}

/// 512 slots: block 0 dense, blocks 1-5 and 7 fragmented, block 6 empty.
/// Blocks 1, 3, 4, and 5 pin runs against both sides of a 64-slot edge.
fn edge_fragmented_world() -> (World, Vec<Entity>) {
    let forced_presence = |slot: usize| match slot {
        124..=131 => Some((126..=129).contains(&slot)),
        252..=259 => Some((254..=257).contains(&slot)),
        316..=323 => Some((318..=321).contains(&slot)),
        _ => None,
    };
    let mut world = world_with(8192);
    let entities = spawn_ordered(&mut world, 512);
    for slot in 0..entities.len() {
        let dense = slot < 64;
        let empty = (384..448).contains(&slot);
        let present = |salt| {
            forced_presence(slot)
                .unwrap_or_else(|| !empty && (dense || mask_bit(slot, salt)))
        };
        if present(0xA5A5_5A5A) {
            world.set(entities[slot], A(slot as i32));
        }
        if present(0x1234_5678) {
            world.set(entities[slot], B((slot as i32) * 3));
        }
    }
    (world, entities)
}

#[test]
fn fragmented_runs_match_per_item_across_dense_empty_and_edge_blocks() {
    let (world, _) = edge_fragmented_world();

    let mut q = query::<()>();
    let expected: Vec<(Entity, i32, i32)> = q
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity, a.0, b.0))
        .collect();

    let mut actual = Vec::new();
    let mut runs = Vec::new();
    for (meta, (a, b)) in q.dense::<(&A, &B)>(&world) {
        assert_eq!(a.len(), meta.len());
        assert_eq!(b.len(), meta.len());
        runs.push((meta.base_slot(), meta.len()));
        for index in 0..meta.len() {
            actual.push((meta.entity(index), a[index].0, b[index].0));
        }
    }

    assert_eq!(actual, expected);
    assert_eq!(runs.first(), Some(&(0, 64)), "dense block stays one run");
    assert!(
        runs.iter()
            .all(|&(base_slot, len)| len > 0
                && len <= 64
                && base_slot % 64 + len as u32 <= 64),
        "runs never cross a 64-slot block edge: {runs:?}"
    );
    assert!(
        runs.windows(2)
            .all(|pair| pair[0].0 + pair[0].1 as u32 <= pair[1].0),
        "runs are ascending and disjoint: {runs:?}"
    );
    assert!(runs.contains(&(126, 2)), "run ends at the block edge: {runs:?}");
    assert!(
        runs.contains(&(128, 2)),
        "next block starts a new run: {runs:?}"
    );
    assert!(runs.contains(&(254, 2)), "{runs:?}");
    assert!(runs.contains(&(256, 2)), "{runs:?}");
    assert!(runs.contains(&(318, 2)), "{runs:?}");
    assert!(runs.contains(&(320, 2)), "{runs:?}");
    assert!(
        runs.iter()
            .all(|&(base_slot, len)| base_slot + len as u32 <= 384
                || base_slot >= 448),
        "the empty block yields no runs: {runs:?}"
    );
    assert!(
        runs.iter().filter(|&&(_, len)| len < 8).count() > 60,
        "fragmented blocks produce many short runs: {runs:?}"
    );
}

#[test]
fn fragmented_mutable_runs_visit_each_slot_once() {
    let (mut world, entities) = edge_fragmented_world();
    let mut q = query::<()>();
    let expected: Vec<(Entity, i32)> = q
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, _)| (entity, a.0))
        .collect();

    let mut visited = 0;
    for (meta, (a, b)) in q.dense_mut::<(&mut A, &B)>(&mut world) {
        assert_eq!(a.len(), meta.len());
        assert_eq!(b.len(), meta.len());
        visited += meta.len();
        for a in a.iter_mut() {
            a.0 += 1;
        }
    }

    assert_eq!(visited, expected.len());
    for (entity, value) in expected {
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(value + 1));
    }
    for (slot, &entity) in entities.iter().enumerate() {
        if (384..448).contains(&slot) {
            assert_eq!(world.get::<A>(entity), None);
        }
    }
}

#[test]
fn run_entities_use_the_current_segment_generation() {
    let mut world = world_with(4096);
    let first = world.spawn_id(());
    world.set(first, A(1));
    assert!(world.despawn(first));

    let recycled = world.spawn_id(());
    assert_eq!(recycled.local_index(), first.local_index());
    assert_ne!(recycled.generation(), first.generation());
    world.set(recycled, A(2));
    let last = world.spawn_id(());
    world.set(last, A(3));

    let mut q = query::<()>();
    let expected: Vec<(Entity, i32)> = q
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();

    let mut actual = Vec::new();
    for (meta, run) in q.dense::<&A>(&world) {
        for (index, a) in run.iter().enumerate() {
            actual.push((meta.entity(index), a.0));
        }
    }

    assert_eq!(actual, expected);
    assert_eq!(actual[0].0, recycled);
    assert_eq!(actual[1].0, last);
}

#[test]
fn tuple_read_runs_match_the_per_item_iterator() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
        if index % 2 == 0 {
            world.set(entity, B(index as i32 * 10));
            world.set(entity, C(index as i32 * 100));
        }
    }

    let mut q = query::<()>();
    let expected: Vec<(Entity, (i32, i32))> = q
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity, (a.0, b.0)))
        .collect();

    let mut actual = Vec::new();
    for (meta, (a, b)) in q.dense::<(&A, &B)>(&world) {
        assert_eq!(a.len(), meta.len());
        assert_eq!(b.len(), meta.len());
        for index in 0..meta.len() {
            actual.push((meta.entity(index), (a[index].0, b[index].0)));
        }
    }
    assert_eq!(actual, expected);

    let expected_three: Vec<(Entity, (i32, i32, i32))> = q
        .iter::<(Entity, &A, &B, &C)>(&world)
        .map(|(entity, a, b, c)| (entity, (a.0, b.0, c.0)))
        .collect();
    let mut actual_three = Vec::new();
    for (meta, (a, b, c)) in q.dense::<(&A, &B, &C)>(&world) {
        for index in 0..meta.len() {
            actual_three.push((meta.entity(index), (a[index].0, b[index].0, c[index].0)));
        }
    }
    assert_eq!(actual_three, expected_three);
}

#[test]
fn mutable_runs_write_like_the_per_item_path() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
        if index % 2 == 0 {
            world.set(entity, B(index as i32 * 10));
        }
    }

    let mut q = query::<()>();
    for (meta, (a, b)) in q.dense_mut::<(&mut A, &B)>(&mut world) {
        assert_eq!(a.len(), meta.len());
        assert_eq!(b.len(), meta.len());
        for (a, b) in a.iter_mut().zip(b.iter()) {
            a.0 += b.0;
        }
    }

    for (index, &entity) in entities.iter().enumerate() {
        let expected = if index % 2 == 0 {
            index as i32 + index as i32 * 10
        } else {
            index as i32
        };
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(expected));
    }
}

#[test]
fn filtered_runs_match_query_filtered_for_the_same_mask() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 256);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
        if index % 3 == 0 {
            world.set(entity, Player);
        }
        if index % 5 == 0 {
            world.set(entity, Dead);
        }
    }

    let mut q_player = query::<With<Player>>();
    let expected_player: Vec<(Entity, i32)> = q_player
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();
    let mut player = Vec::new();
    for (meta, run) in q_player.dense::<&A>(&world) {
        for (index, a) in run.iter().enumerate() {
            player.push((meta.entity(index), a.0));
        }
    }
    assert_eq!(player, expected_player);

    let mut q_live = query::<Without<Dead>>();
    let expected_live: Vec<(Entity, i32)> = q_live
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity, a.0))
        .collect();
    let mut live = Vec::new();
    for (meta, run) in q_live.dense::<&A>(&world) {
        for (index, a) in run.iter().enumerate() {
            live.push((meta.entity(index), a.0));
        }
    }
    assert_eq!(live, expected_live);
}

#[test]
fn prepared_state_runs_match_the_per_item_path() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 300);
    for (index, &entity) in entities.iter().enumerate() {
        world.set(entity, A(index as i32));
        if index % 2 == 0 {
            world.set(entity, B(index as i32 * 10));
        }
    }

    let mut q = query::<()>();
    let expected: Vec<(Entity, (i32, i32))> = q
        .iter::<(Entity, &A, &B)>(&world)
        .map(|(entity, a, b)| (entity, (a.0, b.0)))
        .collect();

    let mut actual = Vec::new();
    for (meta, (a, b)) in q.dense::<(&A, &B)>(&world) {
        for index in 0..meta.len() {
            actual.push((meta.entity(index), (a[index].0, b[index].0)));
        }
    }
    assert_eq!(actual, expected);

    for (meta, (a, b)) in q.dense_mut::<(&mut A, &B)>(&mut world) {
        for (a, b) in a.iter_mut().zip(b.iter()) {
            a.0 += b.0;
        }
        assert_eq!(a.len(), meta.len());
    }

    for (index, &entity) in entities.iter().enumerate() {
        let expected = if index % 2 == 0 {
            index as i32 + index as i32 * 10
        } else {
            index as i32
        };
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(expected));
    }
}

#[test]
fn empty_world_yields_no_runs() {
    let world = world_with(4096);
    let mut calls = 0;
    for _ in query::<()>().dense::<&A>(&world) {
        calls += 1;
    }
    assert_eq!(calls, 0);
}
