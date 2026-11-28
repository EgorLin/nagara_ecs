use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{ClusterId, Component, Entity, EntityType, World};

macro_rules! component_types {
    ($( $index:literal => $name:ident ),+ $(,)?) => {
        $(
            #[derive(Debug, PartialEq, Eq, Clone, Copy)]
            struct $name(u32);

            impl Component for $name {}
        )+

        const COMPONENT_TYPE_COUNT: usize = 64;

        fn set_index(world: &mut World, entity: Entity, index: usize, value: u32) -> Option<u32> {
            match index {
                $( $index => world.set(entity, $name(value)).map(|component| component.0), )+
                _ => panic!("component index {index} out of range"),
            }
        }

        fn get_index(world: &World, entity: Entity, index: usize) -> Option<u32> {
            match index {
                $( $index => world.get::<$name>(entity).map(|component| component.0), )+
                _ => panic!("component index {index} out of range"),
            }
        }

        fn has_index(world: &World, entity: Entity, index: usize) -> bool {
            match index {
                $( $index => world.has::<$name>(entity), )+
                _ => panic!("component index {index} out of range"),
            }
        }

        fn remove_index(world: &mut World, entity: Entity, index: usize) -> Option<u32> {
            match index {
                $( $index => world.remove::<$name>(entity).map(|component| component.0), )+
                _ => panic!("component index {index} out of range"),
            }
        }
    };
}

component_types!(
    0 => C0, 1 => C1, 2 => C2, 3 => C3, 4 => C4, 5 => C5, 6 => C6, 7 => C7,
    8 => C8, 9 => C9, 10 => C10, 11 => C11, 12 => C12, 13 => C13, 14 => C14, 15 => C15,
    16 => C16, 17 => C17, 18 => C18, 19 => C19, 20 => C20, 21 => C21, 22 => C22, 23 => C23,
    24 => C24, 25 => C25, 26 => C26, 27 => C27, 28 => C28, 29 => C29, 30 => C30, 31 => C31,
    32 => C32, 33 => C33, 34 => C34, 35 => C35, 36 => C36, 37 => C37, 38 => C38, 39 => C39,
    40 => C40, 41 => C41, 42 => C42, 43 => C43, 44 => C44, 45 => C45, 46 => C46, 47 => C47,
    48 => C48, 49 => C49, 50 => C50, 51 => C51, 52 => C52, 53 => C53, 54 => C54, 55 => C55,
    56 => C56, 57 => C57, 58 => C58, 59 => C59, 60 => C60, 61 => C61, 62 => C62, 63 => C63,
);

const HOT_TYPES: usize = 3;

#[derive(Debug)]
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

fn all_types_world() -> World {
    World::builder()
        .types::<(
            C0, C1, C2, C3, C4, C5, C6, C7, C8, C9, C10, C11, C12, C13, C14, C15,
        )>()
        .types::<(
            C16, C17, C18, C19, C20, C21, C22, C23, C24, C25, C26, C27, C28, C29, C30, C31,
        )>()
        .types::<(
            C32, C33, C34, C35, C36, C37, C38, C39, C40, C41, C42, C43, C44, C45, C46, C47,
        )>()
        .types::<(
            C48, C49, C50, C51, C52, C53, C54, C55, C56, C57, C58, C59, C60, C61, C62, C63,
        )>()
        .types::<Tracked>()
        .build()
}

#[derive(Clone, Copy)]
struct ModelRow {
    entity: Entity,
    values: [Option<u32>; HOT_TYPES],
}

fn assert_row_matches(world: &World, row: &ModelRow) {
    for (index, expected) in row.values.iter().enumerate() {
        assert_eq!(
            get_index(world, row.entity, index),
            *expected,
            "component {index} value drifted"
        );
    }
    for index in 0..COMPONENT_TYPE_COUNT {
        let expected = index < HOT_TYPES && row.values[index].is_some();
        assert_eq!(
            has_index(world, row.entity, index),
            expected,
            "component {index} presence drifted"
        );
    }
}

#[test]
fn churn_matches_a_brute_force_model_with_many_registered_types() {
    let mut world = all_types_world();

    let mut model: Vec<ModelRow> = Vec::new();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;

    for step in 0..700usize {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let random = state;

        match random % 7 {
            0 | 1 => {
                if model.len() < 40 {
                    let entity = world.spawn_id(());
                    assert!(world.is_alive(entity));
                    model.push(ModelRow {
                        entity,
                        values: [None; HOT_TYPES],
                    });
                }
            }
            2 => {
                if !model.is_empty() {
                    let index = ((random >> 8) as usize) % model.len();
                    let row = model.swap_remove(index);
                    assert!(world.despawn(row.entity), "model-live entity must despawn");
                    assert!(!world.is_alive(row.entity));
                }
            }
            3 | 4 => {
                if !model.is_empty() {
                    let row_index = ((random >> 16) as usize) % model.len();
                    let component_index = ((random >> 24) as usize) % HOT_TYPES;
                    let value = (random % 1000) as u32;
                    let entity = model[row_index].entity;
                    let replaced = set_index(&mut world, entity, component_index, value);
                    assert_eq!(replaced, model[row_index].values[component_index]);
                    model[row_index].values[component_index] = Some(value);
                }
            }
            5 => {
                if !model.is_empty() {
                    let row_index = ((random >> 32) as usize) % model.len();
                    let component_index = ((random >> 40) as usize) % HOT_TYPES;
                    let entity = model[row_index].entity;
                    let removed = remove_index(&mut world, entity, component_index);
                    assert_eq!(removed, model[row_index].values[component_index]);
                    model[row_index].values[component_index] = None;
                }
            }
            _ => {
                if !model.is_empty() {
                    let row_index = ((random >> 48) as usize) % model.len();
                    let row = model[row_index];
                    assert_row_matches(&world, &row);
                }
            }
        }

        assert_eq!(world.len(), model.len(), "len drifted at step {step}");
        for row in &model {
            assert_row_matches(&world, row);
        }
    }

    for row in model {
        assert!(world.despawn(row.entity));
    }
    assert_eq!(world.len(), 0);

    let fresh = world.spawn_id(());
    for index in 0..COMPONENT_TYPE_COUNT {
        assert!(
            !has_index(&world, fresh, index),
            "component {index} leaked into a recycled slot"
        );
    }
}

#[test]
fn remove_then_despawn_drops_the_value_exactly_once() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = all_types_world();

    let entity = world.spawn_id(());
    assert!(
        world
            .set(
                entity,
                Tracked {
                    value: 1,
                    drops: drops.clone()
                }
            )
            .is_none()
    );
    assert_eq!(drops.load(Ordering::SeqCst), 0);

    let removed = world.remove::<Tracked>(entity).expect("value was present");
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(removed);
    assert_eq!(drops.load(Ordering::SeqCst), 1, "remove must drop once");

    assert!(
        world.despawn(entity),
        "stale mask bit must not fault despawn"
    );
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "despawn must not drop an already removed value"
    );

    let entity = world.spawn_id(());
    world.set(
        entity,
        Tracked {
            value: 2,
            drops: drops.clone(),
        },
    );
    assert!(world.despawn(entity));
    assert_eq!(
        drops.load(Ordering::SeqCst),
        2,
        "despawn drops the present value once"
    );
}

struct TypeA;
impl EntityType for TypeA {
    const ID: u8 = 1;
}

struct TypeB;
impl EntityType for TypeB {
    const ID: u8 = 2;
}

#[test]
fn segment_recycle_clears_the_mask_and_keeps_values_separate() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = all_types_world();

    let mut entities = Vec::with_capacity(256);
    for value in 0..256u32 {
        let entity = world.spawn_id_in::<TypeA, _>(ClusterId::DEFAULT, (C5(value),));
        world.set(
            entity,
            Tracked {
                value,
                drops: drops.clone(),
            },
        );
        entities.push(entity);
    }
    assert_eq!(
        entities[0].local_index() / 256,
        entities[255].local_index() / 256,
        "the fixture must fill exactly one segment"
    );

    for entity in entities {
        assert!(world.despawn(entity));
    }
    assert_eq!(drops.load(Ordering::SeqCst), 256);
    assert_eq!(world.len(), 0);

    let recycled = world.spawn_id_in::<TypeB, _>(ClusterId::DEFAULT, (C6(7),));
    assert_eq!(
        recycled.local_index(),
        0,
        "the empty segment must be recycled"
    );
    assert_eq!(
        world.get::<C5>(recycled),
        None,
        "stale type-A value survived recycle"
    );
    assert_eq!(world.get::<C6>(recycled).map(|c| c.0), Some(7));
    world.set(
        recycled,
        Tracked {
            value: 99,
            drops: drops.clone(),
        },
    );

    let follower = world.spawn_id_in::<TypeB, _>(ClusterId::DEFAULT, (C6(8),));
    assert!(!world.has::<Tracked>(follower));

    assert!(world.despawn(recycled));
    assert_eq!(
        drops.load(Ordering::SeqCst),
        257,
        "the recycled entity's value must drop exactly once"
    );
    assert_eq!(world.get::<C5>(follower), None);
    assert_eq!(world.get::<C6>(follower).map(|c| c.0), Some(8));
    assert!(world.despawn(follower));
}

#[test]
fn batch_paths_maintain_and_clear_the_present_mask() {
    let drops = Arc::new(AtomicUsize::new(0));
    let mut world = all_types_world();

    let entities: Vec<Entity> = world.spawn_batch((0..600u32).map(|value| {
        (
            Tracked {
                value,
                drops: drops.clone(),
            },
            C1(value),
        )
    }));
    assert_eq!(entities.len(), 600);
    for (value, &entity) in (0..600u32).zip(&entities) {
        assert_eq!(world.get::<Tracked>(entity).map(|c| c.value), Some(value));
        assert_eq!(world.get::<C1>(entity).map(|c| c.0), Some(value));
    }
    assert_eq!(world.despawn_batch(entities), 600);
    assert_eq!(
        drops.load(Ordering::SeqCst),
        600,
        "spawn_batch values must drop once"
    );
    assert_eq!(world.len(), 0);

    let empty: Vec<Entity> = world.spawn_batch((0..600).map(|_| ()));
    let mut inserts: Vec<(Entity, Tracked)> = empty
        .iter()
        .enumerate()
        .map(|(index, &entity)| {
            (
                entity,
                Tracked {
                    value: index as u32,
                    drops: drops.clone(),
                },
            )
        })
        .collect();
    inserts.reverse();
    world.set_batch(inserts);
    for (index, &entity) in empty.iter().enumerate() {
        assert_eq!(
            world.get::<Tracked>(entity).map(|tracked| tracked.value),
            Some(index as u32)
        );
    }
    assert_eq!(world.despawn_batch(empty), 600);
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1200,
        "set_batch values must drop once"
    );
    assert_eq!(world.len(), 0);

    let single = world.spawn_id((
        Tracked {
            value: 7,
            drops: drops.clone(),
        },
        C2(7),
    ));
    assert!(world.despawn(single));
    assert_eq!(drops.load(Ordering::SeqCst), 1201);

    let inserted = world.spawn_id(());
    world.set(
        inserted,
        Tracked {
            value: 8,
            drops: drops.clone(),
        },
    );
    assert!(world.despawn(inserted));
    assert_eq!(drops.load(Ordering::SeqCst), 1202);

    let fresh = world.spawn_id(());
    assert!(
        !world.has::<Tracked>(fresh),
        "Tracked leaked after the batch paths"
    );
    for index in [0usize, 1, 2] {
        assert!(
            !has_index(&world, fresh, index),
            "component {index} leaked after the batch paths"
        );
    }
}
