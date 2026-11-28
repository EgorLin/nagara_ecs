//! Filter coverage through the public API.
//!
//! Filters are compared against a recursive boolean model over random presence
//! sets, including the `None -> !full` chunk rule.

use nagara_ecs::{
    With, And, Any, Component, Entity, Nothing, Or, QueryFilter, Without, World,
    WorldConfig,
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

#[derive(Debug, Clone, Copy, PartialEq)]
struct Unused(i32);
impl Component for Unused {}

#[derive(Clone, Copy, Default)]
struct Presence {
    a: bool,
    b: bool,
    c: bool,
}

#[derive(Clone)]
enum Model {
    All(Vec<usize>),
    None(Vec<usize>),
    Any(Vec<usize>),
    And(Box<Model>, Box<Model>),
    Or(Box<Model>, Box<Model>),
    Nothing,
}

impl Model {
    fn matches(&self, presence: &Presence) -> bool {
        match self {
            Model::All(components) => components.iter().all(|&component| has(presence, component)),
            Model::None(components) => components.iter().all(|&component| !has(presence, component)),
            Model::Any(components) => components.iter().any(|&component| has(presence, component)),
            Model::And(left, right) => left.matches(presence) && right.matches(presence),
            Model::Or(left, right) => left.matches(presence) || right.matches(presence),
            Model::Nothing => true,
        }
    }
}

fn has(presence: &Presence, component: usize) -> bool {
    match component {
        0 => presence.a,
        1 => presence.b,
        2 => presence.c,
        _ => false,
    }
}

fn world_with(capacity: usize) -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(A, B, C)>()
        .build()
}

fn actual<F: QueryFilter + 'static>(world: &World) -> Vec<u32> {
    nagara_ecs::query::<F>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect()
}

fn expected(presences: &[Presence], model: &Model) -> Vec<u32> {
    presences
        .iter()
        .enumerate()
        .filter(|(_, presence)| model.matches(presence))
        .map(|(index, _)| index as u32)
        .collect()
}

fn assert_model<F: QueryFilter + 'static>(
    world: &World,
    presences: &[Presence],
    model: &Model,
) {
    let expected = expected(presences, model);
    assert_eq!(actual::<F>(world), expected);
    assert_eq!(nagara_ecs::query::<F>().iter::<Entity>(&world).count(), expected.len());
}

fn build_random_world(count: usize, seed: u64) -> (World, Vec<Entity>, Vec<Presence>) {
    let mut world = world_with(8192);
    let mut entities = Vec::with_capacity(count);
    let mut presences = Vec::with_capacity(count);
    let mut state = seed;

    for index in 0..count {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let presence = Presence {
            a: state & 1 != 0,
            b: state & 3 == 0,
            c: state & 7 == 0,
        };

        let entity = world.spawn_id(());
        if presence.a {
            world.set(entity, A(index as i32));
        }
        if presence.b {
            world.set(entity, B(index as i32 * 2));
        }
        if presence.c {
            world.set(entity, C(index as i32 * 3));
        }
        entities.push(entity);
        presences.push(presence);
    }

    (world, entities, presences)
}

#[test]
fn filters_match_a_recursive_oracle_over_random_presence() {
    let (world, _entities, presences) = build_random_world(512, 0x9e37_79b9_7f4a_7c15);

    assert_model::<With<A>>(&world, &presences, &Model::All(vec![0]));
    assert_model::<With<(A, B)>>(&world, &presences, &Model::All(vec![0, 1]));
    assert_model::<With<(A, B, C)>>(&world, &presences, &Model::All(vec![0, 1, 2]));

    assert_model::<Without<A>>(&world, &presences, &Model::None(vec![0]));
    assert_model::<Without<(A, B)>>(&world, &presences, &Model::None(vec![0, 1]));

    assert_model::<Any<A>>(&world, &presences, &Model::Any(vec![0]));
    assert_model::<Any<(A, B, C)>>(&world, &presences, &Model::Any(vec![0, 1, 2]));

    assert_model::<And<With<A>, Without<B>>>(
        &world,
        &presences,
        &Model::And(
            Box::new(Model::All(vec![0])),
            Box::new(Model::None(vec![1])),
        ),
    );
    assert_model::<Or<With<A>, Without<B>>>(
        &world,
        &presences,
        &Model::Or(
            Box::new(Model::All(vec![0])),
            Box::new(Model::None(vec![1])),
        ),
    );
    assert_model::<(With<A>, Without<B>)>(
        &world,
        &presences,
        &Model::And(
            Box::new(Model::All(vec![0])),
            Box::new(Model::None(vec![1])),
        ),
    );
    assert_model::<And<With<A>, Or<Without<B>, With<C>>>>(
        &world,
        &presences,
        &Model::And(
            Box::new(Model::All(vec![0])),
            Box::new(Model::Or(
                Box::new(Model::None(vec![1])),
                Box::new(Model::All(vec![2])),
            )),
        ),
    );

    assert_model::<Nothing>(&world, &presences, &Model::Nothing);
    assert_model::<()>(&world, &presences, &Model::Nothing);

    // `Unused` is never set: absent-column rules are exercised here.
    assert_model::<With<Unused>>(&world, &presences, &Model::All(vec![3]));
    assert_model::<Any<Unused>>(&world, &presences, &Model::Any(vec![3]));
    assert_model::<Without<Unused>>(&world, &presences, &Model::None(vec![3]));
    assert_model::<Any<(A, Unused)>>(&world, &presences, &Model::Any(vec![0, 3]));
    assert_model::<With<(A, Unused)>>(&world, &presences, &Model::All(vec![0, 3]));
    assert_model::<Without<(A, Unused)>>(
        &world,
        &presences,
        &Model::None(vec![0, 3]),
    );
}

#[test]
fn none_uses_not_full_and_keeps_non_full_blocks() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..128).map(|_| world.spawn_id(())).collect();

    // Block 0 (slots 0..64) is full of A; block 1 (slots 64..128) has no A.
    for (index, &entity) in entities[..64].iter().enumerate() {
        world.set(entity, A(index as i32));
    }

    let selected: Vec<_> = nagara_ecs::query::<Without<A>>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(selected, (64..128).collect::<Vec<_>>());

    // A in every slot of the chunk leaves `Without<A>` empty.
    let mut full = world_with(4096);
    for index in 0..4096 {
        let entity = full.spawn_id(());
        full.set(entity, A(index));
    }
    assert_eq!(nagara_ecs::query::<Without<A>>().iter::<Entity>(&full).count(), 0);
}

#[test]
fn filters_apply_per_chunk() {
    let mut world = world_with(8192);
    for index in 0..8192 {
        let entity = world.spawn_id(());
        if index < 4096 {
            world.set(entity, A(index));
        }
    }

    let all: Vec<_> = nagara_ecs::query::<With<A>>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(all, (0..4096).collect::<Vec<_>>());

    let none: Vec<_> = nagara_ecs::query::<Without<A>>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(none, (4096..8192).collect::<Vec<_>>());
}

#[test]
fn option_data_is_not_constrained_by_filters() {
    let (world, _entities, presences) = build_random_world(256, 0x1234_5678_9abc_def0);

    let actual: Vec<_> = nagara_ecs::query::<With<B>>().iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    let expected: Vec<_> = presences
        .iter()
        .enumerate()
        .filter(|(_, presence)| presence.b)
        .map(|(index, presence)| {
            (
                index as u32,
                presence.a.then_some(index as i32),
            )
        })
        .collect();
    assert_eq!(actual, expected);

    let actual: Vec<_> = nagara_ecs::query::<Without<B>>().iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    let expected: Vec<_> = presences
        .iter()
        .enumerate()
        .filter(|(_, presence)| !presence.b)
        .map(|(index, presence)| {
            (
                index as u32,
                presence.a.then_some(index as i32),
            )
        })
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn absent_components_are_filter_only_and_do_not_panic() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..128).map(|_| world.spawn_id(())).collect();
    for (index, &entity) in entities.iter().enumerate() {
        if index % 2 == 0 {
            world.set(entity, A(index as i32));
        }
    }

    assert_eq!(nagara_ecs::query::<With<Unused>>().iter::<Entity>(&world).count(), 0);
    assert_eq!(nagara_ecs::query::<Any<Unused>>().iter::<Entity>(&world).count(), 0);
    assert_eq!(
        nagara_ecs::query::<Without<Unused>>().iter::<Entity>(&world).count(),
        entities.len()
    );

    // `Any<(A, B)>` with B globally absent falls back to A.
    let any: Vec<_> = nagara_ecs::query::<Any<(A, B)>>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(any, (0..128).step_by(2).collect::<Vec<_>>());
    assert_eq!(nagara_ecs::query::<With<(A, B)>>().iter::<Entity>(&world).count(), 0);
    let none: Vec<_> = nagara_ecs::query::<Without<(A, B)>>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(none, (1..128).step_by(2).collect::<Vec<_>>());

    assert_eq!(nagara_ecs::query::<With<Unused>>().iter::<Entity>(&world).count(), 0);
    assert_eq!(nagara_ecs::query::<Nothing>().iter::<Entity>(&world).count(), entities.len());
}

#[test]
fn tuple_filters_compose_with_and_and_or() {
    let mut world = world_with(4096);
    let mut expected = Vec::new();
    for index in 0..256 {
        let entity = world.spawn_id(());
        let a = index % 2 == 0;
        let b = index % 3 == 0;
        if a {
            world.set(entity, A(index));
        }
        if b {
            world.set(entity, B(index));
        }
        if a && !b {
            expected.push(entity.local_index());
        }
    }

    let actual: Vec<_> = nagara_ecs::query::<(With<A>, Without<B>)>().iter::<Entity>(&world)
        .map(|entity| entity.local_index())
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn or_is_filter_only_and_composes_with_data() {
    let mut world = world_with(4096);
    let entities: Vec<_> = (0..256).map(|_| world.spawn_id(())).collect();
    for (index, &entity) in entities.iter().enumerate() {
        let a = index % 2 == 0;
        let b = index % 3 == 0;
        if a {
            world.set(entity, A(index as i32));
        }
        if b {
            world.set(entity, B(index as i32));
        }
    }

    let actual: Vec<_> = nagara_ecs::query::<Or<With<A>, Without<B>>>().iter::<(Entity, Option<&A>)>(&world)
        .map(|(entity, a)| (entity.local_index(), a.map(|a| a.0)))
        .collect();
    let expected: Vec<_> = (0..256)
        .filter_map(|index| {
            let a = index % 2 == 0;
            let b = index % 3 == 0;
            (a || !b).then_some((index as u32, a.then_some(index as i32)))
        })
        .collect();
    assert_eq!(actual, expected);
}
