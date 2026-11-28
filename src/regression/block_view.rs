//! Public block/run iteration through `BlockView`.

use nagara_ecs::{
    BlockView, Component, Entity, QueryFilter, With, Without, World, WorldConfig, query,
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

fn populate(world: &mut World, entities: &[Entity], a_every: usize, b_every: usize, c_every: usize) {
    for (index, &entity) in entities.iter().enumerate() {
        if a_every != 0 && index % a_every == 0 {
            world.set(entity, A(index as i32));
        }
        if b_every != 0 && index % b_every == 0 {
            world.set(entity, B(index as i32));
        }
        if c_every != 0 && index % c_every == 0 {
            world.set(entity, C(index as i32));
        }
    }
}

fn assert_read_blocks_match<F: QueryFilter + 'static>(world: &World) {
    let mut q = query::<F>();
    let expected: Vec<_> = q
        .iter::<(Entity, &A)>(world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();

    let mut actual = Vec::new();
    for mut view in q.blocks::<(Entity, &A)>(world) {
        view.for_each(|(entity, a)| actual.push((entity.local_index(), a.0)));
    }
    assert_eq!(actual, expected);
}

fn assert_mut_blocks_match<F: QueryFilter + 'static>(world: &mut World) {
    let mut q = query::<F>();
    let expected: Vec<_> = q
        .iter::<(Entity, &A)>(world)
        .map(|(entity, a)| (entity, a.0))
        .collect();

    let mut visited = Vec::new();
    for mut view in q.blocks_mut::<(Entity, &mut A)>(world) {
        view.for_each(|(entity, a)| {
            visited.push((entity, a.0));
            a.0 += 1;
        });
    }

    assert_eq!(
        visited,
        expected
            .iter()
            .map(|(entity, value)| (*entity, *value))
            .collect::<Vec<_>>()
    );
    for (entity, value) in expected {
        assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(value + 1));
    }
}

fn assert_optional_read_matches(world: &World) {
    let mut q = query::<()>();
    let expected: Vec<_> = q
        .iter::<(Entity, Option<&A>)>(world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    let mut actual = Vec::new();
    for mut view in q.blocks::<(Entity, Option<&A>)>(world) {
        view.for_each(|(entity, a)| actual.push((entity.local_index(), a.map(|a| a.0))));
    }
    assert_eq!(actual, expected);
}

#[derive(Debug, PartialEq, Eq)]
struct BlockInfo {
    chunk: u32,
    block: u32,
    base_slot: u32,
    mask: u64,
    len: u32,
    is_full: bool,
    runs: Vec<(u32, u32)>,
}

fn collect_blocks(world: &World) -> Vec<BlockInfo> {
    let mut blocks = Vec::new();
    let mut q = query::<()>();
    for view in q.blocks::<&A>(world) {
        blocks.push(BlockInfo {
            chunk: view.chunk(),
            block: view.block(),
            base_slot: view.base_slot(),
            mask: view.mask(),
            len: view.len(),
            is_full: view.is_full(),
            runs: view.runs().collect(),
        });
    }
    blocks
}

#[test]
fn block_iteration_matches_query_for_dense_sparse_modular_and_random() {
    let mut dense = world_with(4096);
    let entities = spawn_ordered(&mut dense, 256);
    populate(&mut dense, &entities, 1, 2, 5);
    assert_read_blocks_match::<()>(&dense);
    assert_read_blocks_match::<With<Player>>(&dense); // no Player yet: empty
    assert_optional_read_matches(&dense);
    assert_mut_blocks_match::<()>(&mut dense);

    let mut filtered = world_with(4096);
    let entities = spawn_ordered(&mut filtered, 256);
    populate(&mut filtered, &entities, 1, 3, 5);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            filtered.set(entity, Player);
        }
        if index % 5 == 0 {
            filtered.set(entity, Dead);
        }
    }
    assert_read_blocks_match::<With<Player>>(&filtered);
    assert_read_blocks_match::<Without<Dead>>(&filtered);
    assert_mut_blocks_match::<With<Player>>(&mut filtered);
    assert_mut_blocks_match::<Without<Dead>>(&mut filtered);

    let mut sparse = world_with(4096);
    let entities = spawn_ordered(&mut sparse, 512);
    populate(&mut sparse, &entities, 2, 10, 100);
    assert_read_blocks_match::<()>(&sparse);
    assert_mut_blocks_match::<()>(&mut sparse);

    let mut modular = world_with(4096);
    let entities = spawn_ordered(&mut modular, 512);
    populate(&mut modular, &entities, 3, 7, 11);
    assert_read_blocks_match::<()>(&modular);

    let mut random = world_with(4096);
    let entities = spawn_ordered(&mut random, 512);
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for (index, &entity) in entities.iter().enumerate() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        if state & 1 != 0 {
            random.set(entity, A(index as i32));
        }
        if state & 3 == 0 {
            random.set(entity, B(index as i32));
        }
        if state & 7 == 0 {
            random.set(entity, C(index as i32));
        }
    }
    assert_read_blocks_match::<()>(&random);
    assert_mut_blocks_match::<()>(&mut random);

    let empty = world_with(4096);
    assert!(collect_blocks(&empty).is_empty());
    assert_read_blocks_match::<()>(&empty);
    let mut empty_mut = world_with(4096);
    assert_mut_blocks_match::<()>(&mut empty_mut);

    let mut one = world_with(4096);
    let entity = one.spawn_id(());
    one.set(entity, A(7));
    assert_read_blocks_match::<()>(&one);
    assert_mut_blocks_match::<()>(&mut one);
}

#[test]
fn optional_mutable_block_iteration_updates_present_values_only() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 128);
    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            world.set(entity, A(index as i32));
        }
    }

    let mut visited = Vec::new();
    let mut q = query::<()>();
    for mut view in q.blocks_mut::<(Entity, Option<&mut A>)>(&mut world) {
        view.for_each(|(entity, a)| {
            visited.push((entity.local_index(), a.is_some()));
            if let Some(a) = a {
                a.0 += 100;
            }
        });
    }
    assert_eq!(
        visited,
        (0..128)
            .map(|index| (index as u32, index % 3 == 0))
            .collect::<Vec<_>>()
    );
    for (index, &entity) in entities.iter().enumerate() {
        if index % 3 == 0 {
            assert_eq!(world.get::<A>(entity).map(|a| a.0), Some(index as i32 + 100));
        } else {
            assert!(world.get::<A>(entity).is_none());
        }
    }
}

#[test]
fn full_and_partial_blocks_expose_mask_and_runs() {
    let mut full = world_with(4096);
    let entities = spawn_ordered(&mut full, 64);
    for (index, &entity) in entities.iter().enumerate() {
        full.set(entity, A(index as i32));
    }
    let blocks = collect_blocks(&full);
    assert_eq!(blocks.len(), 1);
    assert_eq!(
        blocks[0],
        BlockInfo {
            chunk: 0,
            block: 0,
            base_slot: 0,
            mask: u64::MAX,
            len: 64,
            is_full: true,
            runs: vec![(0, 63)],
        }
    );

    let mut partial = world_with(4096);
    let entities = spawn_ordered(&mut partial, 64);
    for &slot in &[0usize, 1, 2, 10, 11, 63] {
        partial.set(entities[slot], A(slot as i32));
    }
    let blocks = collect_blocks(&partial);
    assert_eq!(blocks.len(), 1);
    let expected_mask = (1u64 << 0) | (1u64 << 1) | (1u64 << 2)
        | (1u64 << 10)
        | (1u64 << 11)
        | (1u64 << 63);
    assert_eq!(
        blocks[0],
        BlockInfo {
            chunk: 0,
            block: 0,
            base_slot: 0,
            mask: expected_mask,
            len: 6,
            is_full: false,
            runs: vec![(0, 2), (10, 11), (63, 63)],
        }
    );
}

#[test]
fn block_boundaries_map_to_the_right_chunk_block_and_base_slot() {
    let mut world = world_with(8192);
    let entities = spawn_ordered(&mut world, 8192);
    let boundaries = [63usize, 64, 255, 256, 4095, 4096, 8191];
    for (n, &slot) in boundaries.iter().enumerate() {
        world.set(entities[slot], A(n as i32));
    }

    let blocks = collect_blocks(&world);
    let expected = [
        (0u32, 0u32, 0u32, 63u32),
        (0, 1, 64, 0),
        (0, 3, 192, 63),
        (0, 4, 256, 0),
        (0, 63, 4032, 63),
        (1, 0, 4096, 0),
        (1, 63, 8128, 63),
    ];
    assert_eq!(blocks.len(), expected.len());
    for (info, &(chunk, block, base_slot, bit)) in blocks.iter().zip(&expected) {
        assert_eq!((info.chunk, info.block, info.base_slot), (chunk, block, base_slot));
        assert_eq!(info.mask, 1u64 << bit);
        assert_eq!(info.len, 1);
        assert!(!info.is_full);
        assert_eq!(info.runs, vec![(bit, bit)]);
    }
}

#[test]
fn block_views_do_not_share_items_or_skip_order() {
    let mut world = world_with(4096);
    let entities = spawn_ordered(&mut world, 256);
    populate(&mut world, &entities, 2, 3, 5);

    let mut q = query::<()>();
    let expected: Vec<_> = q
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.0))
        .collect();
    let mut actual = Vec::new();
    for mut view in q.blocks::<(Entity, &A)>(&world) {
        let before = actual.len();
        view.for_each(|(entity, a)| actual.push((entity.local_index(), a.0)));
        assert_eq!(actual.len() - before, view.len() as usize);
    }
    assert_eq!(actual, expected);
}

#[allow(dead_code)]
fn _assert_block_view_is_public(_: BlockView<'_, &A>) {}
