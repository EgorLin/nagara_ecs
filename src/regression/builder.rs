use std::any::Any;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{Component, ComponentHooks, HookContext, Tag, TrackMask, World, WorldConfig};

#[derive(Debug, PartialEq)]
struct Position(f32);

#[derive(Debug, PartialEq)]
struct Velocity(f32);

#[derive(Debug, PartialEq)]
struct Health(u32);

impl Component for Position {}
impl Component for Velocity {}
impl Component for Health {}

struct Player;
struct Dead;
struct Marker;

impl Component for Player {}
impl Component for Dead {}
impl Component for Marker {}
impl Tag for Player {}
impl Tag for Dead {}
impl Tag for Marker {}

#[derive(Debug, PartialEq)]
struct Undeclared(u8);

struct UndeclaredTag;

impl Component for Undeclared {}
impl Component for UndeclaredTag {}
impl Tag for UndeclaredTag {}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

#[test]
fn builder_types_assign_ids_in_tuple_order() {
    let mut world = World::builder()
        .types::<(Position, Velocity, Health)>()
        .build();

    assert_eq!(world.register::<Position>().index(), 0);
    assert_eq!(world.register::<Velocity>().index(), 1);
    assert_eq!(world.register::<Health>().index(), 2);
}

#[test]
fn builder_tags_assign_ids_before_types_when_declared_first() {
    let mut world = World::builder()
        .tags::<(Player, Dead)>()
        .types::<(Position, Velocity)>()
        .build();

    assert_eq!(world.register_tag::<Player>().index(), 0);
    assert_eq!(world.register_tag::<Dead>().index(), 1);
    assert_eq!(world.register::<Position>().index(), 2);
    assert_eq!(world.register::<Velocity>().index(), 3);
}

#[test]
fn builder_interleaved_calls_keep_one_declaration_order() {
    let mut world = World::builder()
        .types::<Position>()
        .tags::<Player>()
        .types::<Velocity>()
        .tags::<Dead>()
        .build();

    assert_eq!(world.register::<Position>().index(), 0);
    assert_eq!(world.register_tag::<Player>().index(), 1);
    assert_eq!(world.register::<Velocity>().index(), 2);
    assert_eq!(world.register_tag::<Dead>().index(), 3);
}

#[test]
fn builder_duplicate_type_panics_with_both_positions() {
    let name = std::any::type_name::<Position>();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = World::builder().types::<(Position, Position)>().build();
    }));
    let message = panic_message(result.expect_err("a duplicate declaration must panic"));

    assert!(message.contains(name), "{message}");
    assert!(message.contains("types at position 0"), "{message}");
    assert!(message.contains("types at position 1"), "{message}");
}

#[test]
fn builder_duplicate_across_types_and_tags_panics() {
    let name = std::any::type_name::<Marker>();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = World::builder().types::<Marker>().tags::<Marker>().build();
    }));
    let message = panic_message(result.expect_err("a duplicate declaration must panic"));

    assert!(message.contains(name), "{message}");
    assert!(message.contains("types at position 0"), "{message}");
    assert!(message.contains("tags at position 1"), "{message}");
}

#[test]
fn builder_tags_use_tag_storage_without_pages() {
    let mut world = World::builder()
        .tags::<(Player, Dead)>()
        .types::<Position>()
        .build();
    let entity = world.spawn_id(());

    assert!(world.set_tag::<Player>(entity));
    assert!(world.has::<Player>(entity));
    assert!(world.get::<Player>(entity).is_none());
    assert!(world.delete_tag::<Player>(entity));
    assert!(!world.has::<Player>(entity));

    assert_eq!(world.allocated_page_count(), 0);
}

#[test]
fn builder_applies_config_capacity_and_clusters() {
    let mut world = World::builder()
        .config(WorldConfig {
            entity_capacity: 8192,
            base_clusters: 2,
        })
        .build();

    assert_eq!(world.cluster_ids().count(), 2);

    for _ in 0..4096 {
        world.spawn_id(());
    }
    assert!(
        world.try_spawn_id(()).is_ok(),
        "capacity 8192 must allow a second chunk"
    );
}

#[test]
fn builder_columns_and_masks_start_before_any_chunk() {
    let mut world = World::builder()
        .types::<(Position, Velocity, Health)>()
        .build();

    assert_eq!(world.allocated_chunk_count(), 0);
    assert_eq!(world.allocated_page_count(), 0);

    let entity = world.spawn_id(());
    assert!(world.is_alive(entity));
    assert_eq!(world.allocated_chunk_count(), 1);
    assert_eq!(
        world.allocated_page_count(),
        0,
        "spawning an empty entity must not allocate component pages"
    );

    world.set(entity, Position(1.0));
    assert!(world.allocated_page_count() > 0);
}

static HOOK_COUNT: AtomicUsize = AtomicUsize::new(0);

fn count_add(_ctx: &mut HookContext<'_>) {
    HOOK_COUNT.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn builder_tracking_and_hooks_work_for_declared_types() {
    let mut world = World::builder().types::<(Position, Velocity)>().build();

    let position = world.track::<Position>(TrackMask::ADDED);
    assert_eq!(position.index(), 0);
    assert!(world.is_tracked::<Position>());

    let velocity = world.register_hooks::<Velocity>(ComponentHooks::new().on_add(count_add));
    assert_eq!(velocity.index(), 1);

    HOOK_COUNT.store(0, Ordering::SeqCst);
    let entity = world.spawn_id((Velocity(1.0),));
    assert!(world.is_alive(entity));
    assert_eq!(HOOK_COUNT.load(Ordering::SeqCst), 1);
}

#[test]
fn builder_empty_world_is_usable_and_sealed() {
    let mut world = World::builder().build();

    assert_eq!(world.len(), 0);
    assert_eq!(world.allocated_chunk_count(), 0);

    let entity = world.spawn_id(());
    assert!(world.is_alive(entity));
    assert_eq!(world.len(), 1);
}

#[test]
fn builder_register_returns_declared_ids() {
    let mut world = World::builder()
        .types::<Position>()
        .tags::<Player>()
        .build();

    assert_eq!(world.register::<Position>().index(), 0);
    assert_eq!(world.register::<Player>().index(), 1);
    assert_eq!(world.register_tag::<Player>().index(), 1);
}

#[test]
#[should_panic(expected = "was not declared at build")]
fn builder_register_rejects_an_undeclared_type() {
    let mut world = World::builder().types::<Position>().build();
    world.register::<Undeclared>();
}

#[test]
#[should_panic(expected = "was not declared at build")]
fn builder_register_tag_rejects_an_undeclared_tag() {
    let mut world = World::builder().types::<Position>().build();
    world.register_tag::<UndeclaredTag>();
}

#[test]
#[should_panic(expected = "declared as a component")]
fn builder_register_tag_rejects_a_declared_component() {
    let mut world = World::builder().types::<Player>().build();
    world.register_tag::<Player>();
}

#[cfg(debug_assertions)]
mod sealed_debug {
    use super::*;

    fn sealed_world() -> World {
        World::builder().types::<Position>().build()
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn set_rejects_an_undeclared_type() {
        let mut world = sealed_world();
        let entity = world.spawn_id(());
        world.set(entity, Undeclared(1));
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn get_rejects_an_undeclared_type() {
        let mut world = sealed_world();
        let entity = world.spawn_id(());
        let _ = world.get::<Undeclared>(entity);
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn remove_rejects_an_undeclared_type() {
        let mut world = sealed_world();
        let entity = world.spawn_id(());
        let _ = world.remove::<Undeclared>(entity);
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn spawn_rejects_an_undeclared_bundle_type() {
        let mut world = sealed_world();
        let _ = world.spawn_id((Undeclared(1),));
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn set_batch_rejects_an_undeclared_type() {
        let mut world = sealed_world();
        let entity = world.spawn_id(());
        let _ = world.set_batch([(entity, Undeclared(1))]);
    }
}

#[cfg(not(debug_assertions))]
mod sealed_release {
    use super::*;

    #[test]
    fn undeclared_types_are_skipped() {
        let mut world = World::builder().types::<Position>().build();
        let entity = world.spawn_id(());

        assert!(world.set(entity, Undeclared(1)).is_none());
        assert!(world.get::<Undeclared>(entity).is_none());
        assert!(world.remove::<Undeclared>(entity).is_none());
        assert_eq!(world.set_batch([(entity, Undeclared(2))]), vec![None]);

        let spawned = world.spawn_id((Undeclared(3),));
        assert!(world.is_alive(spawned));
        assert!(world.get::<Undeclared>(spawned).is_none());
    }
}

#[test]
fn try_build_returns_a_sealed_world() {
    let mut world = World::builder()
        .types::<Position>()
        .try_build()
        .expect("an id is available");

    assert_eq!(world.register::<Position>().index(), 0);
    let entity = world.spawn_id((Position(1.0),));
    assert_eq!(world.get::<Position>(entity).as_deref().as_deref(), Some(&Position(1.0)));
}
