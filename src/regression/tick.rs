//! Tick contract through the public API.

use nagara_ecs::{Tick, World};

fn world() -> World {
    World::builder().build()
}

#[test]
fn tick_starts_at_zero_and_advances_once_per_step() {
    let mut world = world();

    assert_eq!(world.tick(), Tick::ZERO);
    assert_eq!(world.tick().get(), 0);

    assert_eq!(world.begin_step().get(), 1);
    assert_eq!(world.tick().get(), 1);
    assert_eq!(world.begin_step().get(), 2);
    assert_eq!(world.tick().get(), 2);
    assert_eq!(world.begin_step().get(), 3);
    assert_eq!(world.tick().get(), 3);

    world.end_step();
    assert_eq!(world.tick().get(), 3);
}

#[test]
fn all_observers_in_a_step_see_one_tick() {
    let mut world = world();
    let step_tick = world.begin_step();

    let mut observations = Vec::new();
    observations.push(world.tick());

    for _ in 0..2 {
        observations.push(world.tick());
    }

    observations.push(world.tick());
    world.end_step();
    observations.push(world.tick());

    assert!(
        observations.iter().all(|&tick| tick == step_tick),
        "tick changed inside a step: {observations:?}"
    );

    let next = world.begin_step();
    assert_eq!(next.get(), step_tick.get() + 1);
    assert_eq!(world.tick(), next);
}

#[test]
fn tick_advance_does_not_touch_instance_id_or_structural_revision() {
    let mut world = world();
    let instance_id = world.instance_id();
    let revision = world.structural_revision();

    world.begin_step();
    world.end_step();
    world.begin_step();

    assert_eq!(world.tick().get(), 2);
    assert_eq!(world.instance_id(), instance_id);
    assert_eq!(world.structural_revision(), revision);
}
