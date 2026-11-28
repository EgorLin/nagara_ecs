//! Presence-only tags through the public API.
//!
//! The oracle is a `HashSet` of tag bits per entity, while the subject is the
//! world's presence storage; `With`/`Without`/`Any` are compared against a
//! brute-force `has` scan.

use std::collections::HashSet;
use std::time::Duration;

use nagara_ecs::{
    With, And, Any, Component, Entity, Or, Schedule, StepInput, System, SystemContext, Tag,
    Without, World,
};

#[derive(Debug, PartialEq, Eq)]
struct TagA;
impl Component for TagA {}
impl Tag for TagA {}

#[derive(Debug, PartialEq, Eq)]
struct TagB;
impl Component for TagB {}
impl Tag for TagB {}

#[derive(Debug, PartialEq, Eq)]
struct TagC;
impl Component for TagC {}
impl Tag for TagC {}

#[derive(Debug, PartialEq)]
struct Position(i32);
impl Component for Position {}

fn register_all(world: &mut World) {
    world.register_tag::<TagA>();
    world.register_tag::<TagB>();
    world.register_tag::<TagC>();
}

fn world() -> World {
    World::builder()
        .types::<Position>()
        .tags::<(TagA, TagB, TagC)>()
        .build()
}

fn spawn_tagged(world: &mut World, count: usize) -> Vec<Entity> {
    (0..count).map(|_| world.spawn_id(())).collect()
}

#[test]
fn tag_presence_matches_a_brute_force_oracle() {
    let mut world = world();
    register_all(&mut world);
    let entities = spawn_tagged(&mut world, 300);

    let mut model: HashSet<(usize, u8)> = HashSet::new();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;

    for _ in 0..2_000 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let entity_index = ((state >> 8) as usize) % entities.len();
        let tag_index = ((state >> 32) as usize) % 3;
        let entity = entities[entity_index];
        let key = (entity_index, tag_index as u8);

        match (state >> 40) % 5 {
            0 => {
                let added = match tag_index {
                    0 => world.set_tag::<TagA>(entity),
                    1 => world.set_tag::<TagB>(entity),
                    _ => world.set_tag::<TagC>(entity),
                };
                assert_eq!(added, model.insert(key), "set_tag return");
            }
            1 => {
                let removed = match tag_index {
                    0 => world.delete_tag::<TagA>(entity),
                    1 => world.delete_tag::<TagB>(entity),
                    _ => world.delete_tag::<TagC>(entity),
                };
                assert_eq!(removed, model.remove(&key), "delete_tag return");
            }
            2 => {
                let was_present = model.contains(&key);
                let added = match tag_index {
                    0 => world.toggle_tag::<TagA>(entity),
                    1 => world.toggle_tag::<TagB>(entity),
                    _ => world.toggle_tag::<TagC>(entity),
                };
                assert_eq!(added, !was_present, "toggle_tag return");
                if was_present {
                    model.remove(&key);
                } else {
                    model.insert(key);
                }
            }
            3 => {
                let present = (state >> 48) & 1 == 1;
                match tag_index {
                    0 => world.apply_tag::<TagA>(entity, present),
                    1 => world.apply_tag::<TagB>(entity, present),
                    _ => world.apply_tag::<TagC>(entity, present),
                }
                if present {
                    model.insert(key);
                } else {
                    model.remove(&key);
                }
            }
            _ => {
                let present = match tag_index {
                    0 => world.has::<TagA>(entity),
                    1 => world.has::<TagB>(entity),
                    _ => world.has::<TagC>(entity),
                };
                assert_eq!(present, model.contains(&key), "has");
            }
        }

        for (index, entity) in entities.iter().copied().enumerate() {
            assert_eq!(
                world.has::<TagA>(entity),
                model.contains(&(index, 0)),
                "TagA at {index}"
            );
            assert_eq!(
                world.has::<TagB>(entity),
                model.contains(&(index, 1)),
                "TagB at {index}"
            );
            assert_eq!(
                world.has::<TagC>(entity),
                model.contains(&(index, 2)),
                "TagC at {index}"
            );
        }
    }
}

#[test]
fn generic_set_get_remove_on_a_registered_tag_are_presence_only() {
    let mut world = world();
    world.register_tag::<TagA>();
    let entity = world.spawn_id(());

    assert_eq!(world.set(entity, TagA), None);
    assert!(world.has::<TagA>(entity));
    assert_eq!(world.get::<TagA>(entity), None);
    assert_eq!(world.get_mut::<TagA>(entity), None);

    assert_eq!(world.remove::<TagA>(entity), None);
    assert!(!world.has::<TagA>(entity));
    assert_eq!(world.remove::<TagA>(entity), None);

    assert!(world.set_tag::<TagA>(entity));
    assert!(world.has::<TagA>(entity));
    assert!(!world.has::<TagB>(entity));
    assert!(world.delete_tag::<TagA>(entity));
    assert!(!world.has::<TagA>(entity));
}

#[test]
fn tag_spawn_bundle_and_batches_use_presence_only_storage() {
    let mut world = world();
    register_all(&mut world);

    let one = world.spawn_id((TagA,));
    let both = world.spawn_id((TagA, TagB));
    let with_data = world.spawn_id((Position(7), TagC));

    assert!(world.has::<TagA>(one));
    assert!(world.has::<TagA>(both));
    assert!(world.has::<TagB>(both));
    assert!(world.has::<TagC>(with_data));
    assert_eq!(world.get::<Position>(with_data).as_deref().as_deref(), Some(&Position(7)));
    assert_eq!(
        world.allocated_page_count(),
        1,
        "only Position owns a page; tags own none"
    );

    let batch = world.spawn_batch((0..128).map(|i| (TagA, Position(i))));
    assert_eq!(
        world.allocated_page_count(),
        1,
        "one Position page for the whole segment"
    );
    for entity in &batch {
        assert!(world.has::<TagA>(*entity));
        assert!(world.get::<Position>(*entity).is_some());
    }

    let tagged = world.spawn_batch((0..64).map(|_| (TagB, TagC)));
    for entity in &tagged {
        assert!(world.has::<TagB>(*entity));
        assert!(world.has::<TagC>(*entity));
    }
    assert_eq!(world.allocated_page_count(), 1);

    let previous = world.set_batch(batch.iter().copied().map(|entity| (entity, TagB)));
    assert!(previous.iter().all(Option::is_none));
    for entity in &batch {
        assert!(world.has::<TagB>(*entity));
    }

    let removed = world.delete_batch::<TagB>(batch.iter().copied());
    assert!(removed.iter().all(Option::is_none));
    for entity in &batch {
        assert!(!world.has::<TagB>(*entity));
    }
    assert_eq!(world.allocated_page_count(), 1);
}

#[test]
fn despawn_clears_tag_presence_and_recycles_cleanly() {
    let mut world = world();
    register_all(&mut world);

    let entity = world.spawn_id((TagA, TagB));
    let index = entity.local_index();
    assert!(world.has::<TagA>(entity));
    assert!(world.despawn(entity));
    assert!(!world.has::<TagA>(entity));

    let reused = world.spawn_id(());
    assert_eq!(reused.local_index(), index, "the slot is reused");
    assert!(!world.has::<TagA>(reused));
    assert!(!world.has::<TagB>(reused));
    assert!(world.set_tag::<TagB>(reused));
    assert!(world.has::<TagB>(reused));
}

#[test]
fn filters_match_a_brute_force_has_tag_scan() {
    let mut world = world();
    register_all(&mut world);
    let entities = spawn_tagged(&mut world, 300);

    for (index, entity) in entities.iter().copied().enumerate() {
        if index % 2 == 0 {
            world.set_tag::<TagA>(entity);
        }
        if index % 3 == 0 {
            world.set_tag::<TagB>(entity);
        }
        if index % 5 == 0 {
            world.set_tag::<TagC>(entity);
        }
    }

    let all = |entity: Entity| world.has::<TagA>(entity);
    let none = |entity: Entity| !world.has::<TagB>(entity);
    let any = |entity: Entity| world.has::<TagA>(entity) || world.has::<TagB>(entity);

    let expected_all: Vec<Entity> = entities.iter().copied().filter(|&e| all(e)).collect();
    let expected_none: Vec<Entity> = entities.iter().copied().filter(|&e| none(e)).collect();
    let expected_any: Vec<Entity> = entities.iter().copied().filter(|&e| any(e)).collect();

    assert_eq!(nagara_ecs::query::<With<TagA>>().iter::<Entity>(&world).collect::<Vec<_>>(), expected_all);
    assert_eq!(nagara_ecs::query::<Without<TagB>>().iter::<Entity>(&world).collect::<Vec<_>>(), expected_none);
    assert_eq!(nagara_ecs::query::<Any<(TagA, TagB)>>().iter::<Entity>(&world).collect::<Vec<_>>(), expected_any);

    let expected_and: Vec<Entity> = entities
        .iter()
        .copied()
        .filter(|&e| world.has::<TagA>(e) && !world.has::<TagB>(e))
        .collect();
    assert_eq!(
        nagara_ecs::query::<And<With<TagA>, Without<TagB>>>().iter::<Entity>(&world)
            .collect::<Vec<_>>(),
        expected_and
    );

    let expected_or: Vec<Entity> = entities
        .iter()
        .copied()
        .filter(|&e| {
            world.has::<TagA>(e)
                || world.has::<TagB>(e)
                || world.has::<TagC>(e)
        })
        .collect();
    assert_eq!(
        nagara_ecs::query::<Or<Any<(TagA, TagB)>, With<TagC>>>().iter::<Entity>(&world)
            .collect::<Vec<_>>(),
        expected_or
    );

    let expected_tuple: Vec<Entity> = entities
        .iter()
        .copied()
        .filter(|&e| {
            world.has::<TagA>(e)
                && world.has::<TagB>(e)
                && !world.has::<TagC>(e)
        })
        .collect();
    assert_eq!(
        nagara_ecs::query::<(With<TagA>, With<TagB>, Without<TagC>)>().iter::<Entity>(&world)
            .collect::<Vec<_>>(),
        expected_tuple
    );
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "query data cannot borrow tag type")]
fn borrowed_tag_query_data_is_rejected_in_debug() {
    let mut world = world();
    register_all(&mut world);
    let _ = world.spawn_id((TagA,));
    let _ = nagara_ecs::query::<()>().iter::<&TagA>(&world).count();
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "query data cannot borrow tag type")]
fn optional_borrowed_tag_query_data_is_rejected_in_debug() {
    let mut world = world();
    register_all(&mut world);
    let _ = world.spawn_id((TagA,));
    let _ = nagara_ecs::query::<()>().iter::<Option<&TagA>>(&world).count();
}

#[cfg(not(debug_assertions))]
#[test]
fn borrowed_tag_query_data_is_empty_in_release() {
    let mut world = world();
    register_all(&mut world);
    let _ = world.spawn_id((TagA,));

    assert_eq!(nagara_ecs::query::<()>().iter::<&TagA>(&world).count(), 0);
    assert!(
        nagara_ecs::query::<()>().iter::<Option<&TagA>>(&world).all(|item| item.is_none()),
        "an optional tag data query yields None without a page"
    );
    assert_eq!(
        nagara_ecs::query::<With<TagA>>().iter::<&TagA>(&world)
            .count(),
        0
    );
}

#[test]
fn tags_are_isolated_per_world() {
    let mut first = world();
    let mut second = world();
    register_all(&mut first);
    register_all(&mut second);

    let a = first.spawn_id((TagA,));
    assert!(first.has::<TagA>(a));
    assert!(!second.has::<TagA>(a), "foreign handles are not present");

    let b = second.spawn_id((TagB,));
    assert!(second.has::<TagB>(b));
    assert!(!first.has::<TagB>(b));
    assert!(!first.has::<TagA>(b));
}

struct AddTag {
    target: Entity,
}

impl System for AddTag {
    fn init(&mut self, world: &mut World) {
        world.register_tag::<TagA>();
    }

    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        ctx.world_mut().set_tag::<TagA>(self.target);
    }
}

struct RemoveTag {
    target: Entity,
}

impl System for RemoveTag {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        ctx.world_mut().delete_tag::<TagA>(self.target);
    }
}

#[test]
fn schedule_and_filters_see_tag_changes() {
    let mut world = world();
    register_all(&mut world);
    let entity = world.spawn_id(());

    let mut schedule = Schedule::new();
    schedule.add_system(AddTag { target: entity });
    schedule
        .initialize(&mut world)
        .expect("schedule initializes");
    schedule.run(&mut world, StepInput::new(Duration::ZERO));

    assert!(world.has::<TagA>(entity));
    assert_eq!(
        nagara_ecs::query::<With<TagA>>().iter::<Entity>(&world).collect::<Vec<_>>(),
        vec![entity]
    );

    let mut schedule = Schedule::new();
    schedule.add_system(RemoveTag { target: entity });
    schedule
        .initialize(&mut world)
        .expect("schedule initializes");
    schedule.run(&mut world, StepInput::new(Duration::ZERO));

    assert!(!world.has::<TagA>(entity));
    assert!(nagara_ecs::query::<With<TagA>>().iter::<Entity>(&world).next().is_none());
}

#[test]
fn tag_revision_matches_presence_shape_changes() {
    let mut world = world();
    register_all(&mut world);
    let entity = world.spawn_id(());

    let start = world.structural_revision();
    assert!(world.set_tag::<TagA>(entity));
    assert!(
        world.structural_revision() > start,
        "the first bit opens a block"
    );

    let settled = world.structural_revision();
    assert!(!world.set_tag::<TagA>(entity));
    assert_eq!(world.structural_revision(), settled);

    let other = world.spawn_id(());
    assert!(world.set_tag::<TagA>(other));
    assert_eq!(
        world.structural_revision(),
        settled,
        "a second bit in a non-empty block is not a structural change"
    );
}

#[test]
fn a_zero_sized_plain_component_still_uses_a_data_column() {
    struct Marker;
    impl Component for Marker {}

    let mut world = World::builder().types::<Marker>().build();
    let _ = world.spawn_id((Marker,));
    assert_eq!(
        world.allocated_page_count(),
        1,
        "an ordinary ZST component keeps its ColumnData page"
    );
}

#[cfg(not(debug_assertions))]
#[test]
fn toggle_tag_reports_a_skipped_change_in_release() {
    struct UnregisteredTag;
    impl Component for UnregisteredTag {}
    impl Tag for UnregisteredTag {}

    let mut world = world();
    register_all(&mut world);

    let live = world.spawn_id(());
    assert!(
        !world.toggle_tag::<UnregisteredTag>(live),
        "an unregistered tag was not added"
    );
    assert!(!world.has::<UnregisteredTag>(live));

    let dead = world.spawn_id((TagA,));
    assert!(world.despawn(dead));
    assert!(
        !world.toggle_tag::<TagA>(dead),
        "a dead entity was not tagged"
    );
    assert!(!world.has::<TagA>(dead));

    let other = world.spawn_id(());
    assert!(
        world.toggle_tag::<TagA>(other),
        "a live entity with a registered tag is still toggled on"
    );
    assert!(world.has::<TagA>(other));
}

#[test]
fn tag_mutation_matches_a_zero_sized_component_oracle() {
    struct PlainA;
    impl Component for PlainA {}
    struct PlainB;
    impl Component for PlainB {}

    let mut tag_world = World::builder()
        .types::<(PlainA, PlainB)>()
        .tags::<(TagA, TagB, TagC)>()
        .build();
    let mut component_world = World::builder()
        .types::<(PlainA, PlainB)>()
        .build();
    register_all(&mut tag_world);
    tag_world.register::<PlainA>();
    tag_world.register::<PlainB>();
    component_world.register::<PlainA>();
    component_world.register::<PlainB>();

    let tag_entities = spawn_tagged(&mut tag_world, 130);
    let component_entities = spawn_tagged(&mut component_world, 130);

    for (index, (&tag_entity, &component_entity)) in
        tag_entities.iter().zip(component_entities.iter()).enumerate()
    {
        if index % 3 == 0 {
            tag_world.set_tag::<TagA>(tag_entity);
            component_world.set(component_entity, PlainA);
        }
        if index % 5 == 0 {
            tag_world.set_tag::<TagB>(tag_entity);
            component_world.set(component_entity, PlainB);
        }
    }

    for (index, (&tag_entity, &component_entity)) in
        tag_entities.iter().zip(component_entities.iter()).enumerate()
    {
        assert_eq!(
            tag_world.has::<TagA>(tag_entity),
            component_world.has::<PlainA>(component_entity),
            "TagA parity at {index}"
        );
        assert_eq!(
            tag_world.has::<TagB>(tag_entity),
            component_world.has::<PlainB>(component_entity),
            "TagB parity at {index}"
        );
        assert_eq!(
            nagara_ecs::query::<With<TagA>>().iter::<Entity>(&tag_world).count(),
            nagara_ecs::query::<With<PlainA>>().iter::<Entity>(&component_world).count(),
            "filter parity at {index}"
        );

        if index % 2 == 0 {
            tag_world.delete_tag::<TagA>(tag_entity);
            component_world.remove::<PlainA>(component_entity);
        }
        assert_eq!(
            tag_world.has::<TagA>(tag_entity),
            component_world.has::<PlainA>(component_entity),
            "remove parity at {index}"
        );
    }

    tag_world.despawn(tag_entities[0]);
    component_world.despawn(component_entities[0]);
    assert_eq!(
        tag_world.has::<TagA>(tag_entities[0]),
        component_world.has::<PlainA>(component_entities[0])
    );
}
