//! Change tracking: public opt-in, masks, and the committed change tick.

use crate::registry::{ComponentMeta, Registry};
use nagara_ecs::{
    ChangeTick, Component, ComponentId, Tag, TrackMask, World,
};

#[derive(Debug, PartialEq)]
struct Position(f32);

impl Component for Position {}

#[derive(Debug, PartialEq)]
struct Velocity(f32);

impl Component for Velocity {}

struct Sleeping;

impl Component for Sleeping {}
impl Tag for Sleeping {}

fn world() -> World {
    World::builder()
        .types::<(Position, Velocity)>()
        .tags::<Sleeping>()
        .build()
}

#[test]
fn track_mask_helpers_are_composable() {
    let both = TrackMask::ADDED.union(TrackMask::CHANGED);

    assert!(TrackMask::default().is_empty());
    assert_eq!(TrackMask::empty(), TrackMask::EMPTY);
    assert_eq!(both, TrackMask::ADDED | TrackMask::CHANGED);
    assert!(both.contains(TrackMask::ADDED));
    assert!(both.contains(TrackMask::CHANGED));
    assert!(!both.contains(TrackMask::DELETED));
    assert!(both.intersects(TrackMask::ADDED));
    assert!(!both.intersects(TrackMask::DELETED));
}

#[test]
fn component_meta_starts_untracked_and_stays_copy() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<ComponentMeta>();

    let mut registry = Registry::new();
    let id = registry.register::<Position>();

    assert!(registry.meta(id).tracked.is_empty());
    assert_eq!(registry.meta(id).tracked, TrackMask::empty());
}

#[test]
fn track_opts_in_and_reports_the_registered_id() {
    let mut world = world();
    let registered: ComponentId = world.register::<Position>();

    assert!(!world.is_tracked::<Position>());
    let tracked = world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);

    assert_eq!(tracked, registered);
    assert!(world.is_tracked::<Position>());
    assert!(!world.is_tracked::<Velocity>());

    let unregistered = world.track::<Velocity>(TrackMask::DELETED);
    assert_eq!(world.register::<Velocity>(), unregistered);
    assert!(world.is_tracked::<Velocity>());
}

#[test]
fn track_with_an_empty_mask_leaves_the_type_untracked() {
    let mut world = world();
    world.track::<Position>(TrackMask::ADDED);

    world.track::<Position>(TrackMask::EMPTY);

    assert!(!world.is_tracked::<Position>());
}

#[test]
fn track_tag_accepts_presence_bands() {
    let mut world = world();
    let id = world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::DELETED);

    assert!(world.is_tracked::<Sleeping>());
    assert_eq!(world.register_tag::<Sleeping>(), id);
}

#[test]
fn change_tick_is_a_separate_step_committed_counter() {
    let mut world = world();

    assert_eq!(world.change_tick(), ChangeTick::ZERO);
    assert_eq!(world.visible_change_tick(), ChangeTick::ZERO);
    assert_eq!(std::mem::size_of::<ChangeTick>(), 8);

    world.end_step();
    assert_eq!(world.visible_change_tick(), ChangeTick::ZERO);

    world.begin_step();
    assert_eq!(world.change_tick().get(), 1);
    assert_eq!(
        world.visible_change_tick(),
        ChangeTick::ZERO,
        "a write in the current step is not visible"
    );

    world.end_step();
    assert_eq!(world.visible_change_tick().get(), 1);

    world.end_step();
    assert_eq!(world.visible_change_tick().get(), 1, "commit is idempotent");

    world.begin_step();
    assert_eq!(world.change_tick().get(), 2);
    assert_eq!(world.visible_change_tick().get(), 1);

    world.begin_step();
    assert_eq!(
        world.visible_change_tick().get(),
        2,
        "begin_step commits an unended step"
    );
    assert_eq!(world.change_tick().get(), 3);
}

#[test]
fn two_worlds_keep_independent_masks_and_counters() {
    let mut first = world();
    let mut second = world();

    first.track::<Position>(TrackMask::ADDED);
    second.track::<Position>(TrackMask::DELETED);
    first.track_tag::<Sleeping>(TrackMask::ADDED);

    assert!(first.is_tracked::<Sleeping>());
    assert!(!second.is_tracked::<Sleeping>());

    first.begin_step();
    first.end_step();
    assert_eq!(first.change_tick().get(), 1);
    assert_eq!(first.visible_change_tick().get(), 1);
    assert_eq!(second.change_tick(), ChangeTick::ZERO);
    assert_eq!(second.visible_change_tick(), ChangeTick::ZERO);
}

#[test]
#[should_panic(expected = "Changed cannot track tag")]
fn track_tag_rejects_changed() {
    let mut world = world();
    world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::CHANGED);
}

#[test]
#[should_panic(expected = "Changed cannot track tag")]
fn track_rejects_changed_on_a_registered_tag() {
    let mut world = world();
    world.register_tag::<Sleeping>();
    world.track::<Sleeping>(TrackMask::CHANGED);
}
