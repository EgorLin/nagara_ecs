use nagara_ecs::{Added, With, Component, Entity, Tag, TrackMask, Without, World};

struct Value(i32);
impl Component for Value {}

struct Selected;
impl Component for Selected {}
impl Tag for Selected {}

struct Excluded;
impl Component for Excluded {}
impl Tag for Excluded {}

fn fixture() -> (World, Vec<Entity>) {
    let mut world = World::builder()
        .types::<Value>()
        .tags::<(Selected, Excluded)>()
        .build();
    let entities: Vec<_> = (0..130).map(|i| world.spawn_id((Value(i),))).collect();
    for (i, &entity) in entities.iter().enumerate() {
        if i % 2 == 0 {
            world.set_tag::<Selected>(entity);
        }
        if i % 3 == 0 {
            world.set_tag::<Excluded>(entity);
        }
    }
    (world, entities)
}

#[test]
fn repeated_filters_intersect_before_iterator_predicates() {
    let (world, entities) = fixture();
    let actual: Vec<_> = nagara_ecs::query::<(With<Selected>, Without<Excluded>)>()
        .iter::<(Entity, &Value)>(&world)
        .filter(|(_, value)| value.0 >= 60)
        .map(|(entity, value)| (entity, value.0))
        .collect();
    let expected: Vec<_> = entities
        .iter()
        .enumerate()
        .filter(|(i, _)| *i >= 60 && i % 2 == 0 && i % 3 != 0)
        .map(|(i, &entity)| (entity, i as i32))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn mutable_filtering_preserves_tracking_and_releases_the_guard() {
    let (mut world, entities) = fixture();
    world.track::<Value>(TrackMask::ADDED | TrackMask::CHANGED);
    world.begin_step();
    for value in nagara_ecs::query::<(With<Selected>, Without<Excluded>)>()
        .iter_mut::<&mut Value>(&mut world)
    {
        value.0 += 1000;
    }
    world.end_step();
    for (i, &entity) in entities.iter().enumerate() {
        let expected = i as i32 + if i % 2 == 0 && i % 3 != 0 { 1000 } else { 0 };
        assert_eq!(world.get::<Value>(entity).unwrap().0, expected);
    }
    assert!(world.has_changed::<Value>(entities[2]));
    assert!(world.despawn(entities[0]));
    world.spawn_id(());
}

#[test]
fn prepared_query_filters_keep_cached_membership_and_mutable_access() {
    let (mut world, entities) = fixture();
    let mut state = nagara_ecs::query::<(With<Selected>, Without<Excluded>)>();
    let actual: Vec<_> = state
        .iter::<(Entity, &Value)>(&world)
        .map(|(entity, _)| entity)
        .collect();
    let expected: Vec<_> = entities
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == 0 && i % 3 != 0)
        .map(|(_, &entity)| entity)
        .collect();
    assert_eq!(actual, expected);
    for (_, value) in state.iter_mut::<(Entity, &mut Value)>(&mut world) {
        value.0 *= 2;
    }
    assert_eq!(world.get::<Value>(entities[2]).unwrap().0, 4);
    assert_eq!(world.get::<Value>(entities[6]).unwrap().0, 6);
}

#[test]
fn composed_change_filter_uses_the_committed_window() {
    let (mut world, _) = fixture();
    world.track::<Value>(TrackMask::ADDED | TrackMask::CHANGED);
    world.begin_step();
    let entity = world.spawn_id((Value(500),));
    world.set_tag::<Selected>(entity);
    world.end_step();
    assert_eq!(
        nagara_ecs::query::<(With<Selected>, Added<Value>)>()
            .iter::<Entity>(&world)
            .collect::<Vec<_>>(),
        vec![entity],
    );
}

#[test]
fn filtered_blocks_and_runs_use_the_same_membership() {
    let (world, _) = fixture();
    let mut q = nagara_ecs::query::<(With<Selected>, Without<Excluded>)>();
    let mut blocks = Vec::new();
    for mut block in q.blocks::<&Value>(&world) {
        block.for_each(|value| blocks.push(value.0));
    }
    let mut runs = Vec::new();
    for (_, values) in q.dense::<&Value>(&world) {
        runs.extend(values.iter().map(|value| value.0));
    }
    assert_eq!(blocks, runs);
    assert_eq!(blocks, (0..130).filter(|i| i % 2 == 0 && i % 3 != 0).collect::<Vec<_>>());
}

#[test]
fn filtered_mutable_loans_survive_later_fetches_and_query_drop() {
    let (mut world, entities) = fixture();
    {
        let mut q = nagara_ecs::query::<(With<Selected>, Without<Excluded>)>();
        let mut query = q.iter_mut::<&mut Value>(&mut world);
        let first = query.next().unwrap();
        let second = query.next().unwrap();
        let last = query.last().unwrap();
        first.0 += 1000;
        second.0 += 2000;
        last.0 += 3000;
    }
    assert_eq!(world.get::<Value>(entities[2]).unwrap().0, 1002);
    assert_eq!(world.get::<Value>(entities[4]).unwrap().0, 2004);
    assert_eq!(world.get::<Value>(entities[128]).unwrap().0, 3128);
}

#[test]
#[should_panic(expected = "query access conflict")]
fn duplicate_writes_are_rejected_without_registered_payloads() {
    let mut world = World::builder().build();
    let _ = nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Value, &mut Value)>(&mut world);
}
