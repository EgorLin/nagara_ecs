//! Per-system change cursor and step visibility.
//!
//! Covers the schedule cursor and integration checks:
//! first-run tail, disabled and condition-skipped catch-up, two runs in one
//! step, zero/one/three steps between runs, once-per-frame systems, overflow,
//! despawn versus `Deleted`, slot reuse, determinism, and `Query`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nagara_ecs::{
    Added, ChangeTick, ChangeWindow, Changed, Component, Deleted, Entity,
    Query, Schedule, StepInput, System, SystemContext, TrackMask, World, query,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Health(i32);

impl Component for Health {}

fn step_input() -> StepInput {
    StepInput::new(Duration::from_millis(1))
}

fn step(world: &mut World, f: impl FnOnce(&mut World)) {
    world.begin_step();
    f(world);
    world.end_step();
}

fn track_health(world: &mut World) {
    world.track::<Health>(TrackMask::ADDED | TrackMask::CHANGED | TrackMask::DELETED);
}

fn world() -> World {
    World::builder().types::<Health>().build()
}

/// One system run's observed change scope.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observation {
    last: ChangeTick,
    visible: ChangeTick,
    window: ChangeWindow,
    matched: Vec<u32>,
    gap: u64,
}

impl Observation {
    fn empty(&self) -> bool {
        self.matched.is_empty()
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<Observation>>>);

impl Log {
    fn new() -> Self {
        Log::default()
    }

    fn push(&self, observation: Observation) {
        self.0.lock().unwrap().push(observation);
    }

    fn entries(&self) -> Vec<Observation> {
        self.0.lock().unwrap().clone()
    }

    fn last(&self) -> Observation {
        self.0
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("the system ran at least once")
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

struct Watcher {
    log: Log,
}

impl System for Watcher {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        let window = ctx.change_window();
        let matched = query::<Changed<Health>>()
            .iter::<Entity>(ctx.world())
            .map(|entity| entity.local_index())
            .collect();
        self.log.push(Observation {
            last: ctx.last_change_tick(),
            visible: ctx.visible_change_tick(),
            window,
            matched,
            gap: window.missed(),
        });
    }
}

fn schedule_with(log: &Log) -> (Schedule, nagara_ecs::SystemId) {
    let mut schedule = Schedule::new();
    let id = schedule.add_system(Watcher { log: log.clone() }).id();
    (schedule, id)
}

#[test]
fn a_new_system_joins_at_the_visible_tail_and_sees_later_changes() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id(());

    // Changes made before the schedule exists are never delivered.
    step(&mut world, |world| {
        world.set(entity, Health(1));
    });
    step(&mut world, |_| {});
    let tail = world.visible_change_tick();
    assert_eq!(tail.get(), 2);

    let log = Log::new();
    let (mut schedule, _) = schedule_with(&log);
    schedule.initialize(&mut world).unwrap();

    world.begin_step();
    assert_eq!(
        world.visible_change_tick(),
        tail,
        "the system is seeded at the current visible tick"
    );
    schedule.run(&mut world, step_input());
    let first = log.last();
    assert_eq!(first.last, tail);
    assert_eq!(first.visible, tail);
    assert!(first.empty(), "the first run joins at the tail");
    world.set(entity, Health(2));
    world.end_step();

    world.begin_step();
    schedule.run(&mut world, step_input());
    let second = log.last();
    assert_eq!(second.last, tail, "the cursor stays at the join tail");
    assert_eq!(second.visible.get(), tail.get() + 1);
    assert_eq!(second.window.from(), tail);
    assert_eq!(second.window.to(), second.visible);
    assert_eq!(second.matched, vec![entity.local_index()]);
    world.end_step();
}

#[test]
fn two_runs_in_one_step_do_not_duplicate_the_window() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id(());

    let log = Log::new();
    let (mut schedule, _) = schedule_with(&log);
    schedule.initialize(&mut world).unwrap();

    step(&mut world, |world| {
        world.set(entity, Health(1));
    });

    world.begin_step();
    schedule.run(&mut world, step_input());
    schedule.run(&mut world, step_input());
    world.end_step();

    let entries = log.entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].matched, vec![entity.local_index()]);
    assert!(
        entries[1].empty(),
        "the second run sees an empty window at the same cursor"
    );
    assert_eq!(entries[1].last, entries[0].window.to());
    assert_eq!(entries[1].window.from(), entries[0].window.to());
}

#[test]
fn a_disabled_system_does_not_advance_and_catches_up() {
    let mut world = world();
    track_health(&mut world);
    let first = world.spawn_id(());
    let second = world.spawn_id(());

    let log = Log::new();
    let (mut schedule, id) = schedule_with(&log);
    schedule.disable_system(id);
    schedule.initialize(&mut world).unwrap();

    step(&mut world, |world| {
        world.set(first, Health(1));
        schedule.run(world, step_input());
    });
    step(&mut world, |world| {
        world.set(second, Health(2));
        schedule.run(world, step_input());
    });
    assert_eq!(log.len(), 0, "a disabled system never runs");

    let before_enable = world.visible_change_tick();
    schedule.enable_system(id);
    world.begin_step();
    schedule.run(&mut world, step_input());
    let caught_up = log.last();
    assert_eq!(caught_up.last, ChangeTick::ZERO);
    assert_eq!(caught_up.window.to(), before_enable);
    assert_eq!(
        caught_up.matched,
        vec![first.local_index(), second.local_index()]
    );
    assert_eq!(caught_up.gap, 0);
    world.end_step();

    step(&mut world, |world| {
        schedule.run(world, step_input());
    });
    assert!(
        log.last().empty(),
        "the cursor advanced after the catch-up run"
    );
}

#[test]
fn a_condition_skipped_system_does_not_advance_and_catches_up() {
    let mut world = world();
    track_health(&mut world);
    let first = world.spawn_id(());
    let second = world.spawn_id(());

    let gate = Arc::new(AtomicBool::new(false));
    let log = Log::new();
    let mut schedule = Schedule::new();
    let condition = gate.clone();
    schedule
        .add_system(Watcher { log: log.clone() })
        .run_if(move |_world, _tick| condition.load(Ordering::Relaxed));
    schedule.initialize(&mut world).unwrap();

    step(&mut world, |world| {
        world.set(first, Health(1));
        schedule.run(world, step_input());
    });
    step(&mut world, |world| {
        world.set(second, Health(2));
        schedule.run(world, step_input());
    });
    assert_eq!(log.len(), 0, "a false condition skips the update");

    gate.store(true, Ordering::Relaxed);
    world.begin_step();
    schedule.run(&mut world, step_input());
    let caught_up = log.last();
    assert_eq!(caught_up.last, ChangeTick::ZERO);
    assert_eq!(caught_up.window.to(), world.visible_change_tick());
    assert_eq!(
        caught_up.matched,
        vec![first.local_index(), second.local_index()]
    );
    world.end_step();
}

#[test]
fn lifecycle_hooks_do_not_consume_changes() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id(());

    let log = Log::new();
    let (mut schedule, id) = schedule_with(&log);
    schedule.disable_system(id);
    schedule.initialize(&mut world).unwrap();

    // The disable transition runs `on_disable` once; then the change lands.
    step(&mut world, |world| {
        schedule.run(world, step_input());
        world.set(entity, Health(1));
    });
    assert_eq!(log.len(), 0);

    // `on_enable` runs on the re-enable transition; `update` must still see the
    // accumulated change because neither hook advanced the cursor.
    schedule.enable_system(id);
    world.begin_step();
    schedule.run(&mut world, step_input());
    let observation = log.last();
    assert!(observation.window.to().get() > 0);
    assert_eq!(observation.matched, vec![entity.local_index()]);
    world.end_step();
}

#[test]
fn zero_one_and_three_steps_between_runs_accumulate_in_order() {
    let mut world = world();
    track_health(&mut world);
    let a = world.spawn_id(());
    let b = world.spawn_id(());
    let c = world.spawn_id(());
    let d = world.spawn_id(());

    let log = Log::new();
    let (mut schedule, _) = schedule_with(&log);
    schedule.initialize(&mut world).unwrap();

    // Zero steps: the cursor and the visible tick are still equal.
    schedule.run(&mut world, step_input());
    assert!(log.last().empty());

    // One step.
    step(&mut world, |world| {
        world.set(a, Health(1));
    });
    schedule.run(&mut world, step_input());
    let one = log.last();
    assert_eq!(one.matched, vec![a.local_index()]);
    assert_eq!(one.window.to().get() - one.window.from().get(), 1);

    // Three steps.
    for entity in [b, c, d] {
        step(&mut world, |world| {
            world.set(entity, Health(1));
        });
    }
    schedule.run(&mut world, step_input());
    let three = log.last();
    assert_eq!(
        three.matched,
        vec![b.local_index(), c.local_index(), d.local_index()]
    );
    assert_eq!(three.window.to().get() - three.window.from().get(), 3);
    assert_eq!(three.gap, 0);
}

#[test]
fn a_once_per_frame_condition_spans_the_committed_steps() {
    let mut world = world();
    track_health(&mut world);
    let entities: Vec<_> = (0..5).map(|index| world.spawn_id((Health(index),))).collect();

    let log = Log::new();
    let mut schedule = Schedule::new();
    schedule
        .add_system(Watcher { log: log.clone() })
        .run_if(|_world, tick| tick.get() % 3 == 0);
    schedule.initialize(&mut world).unwrap();

    // Steps 1 and 2 commit writes; the condition first passes on tick 3.
    for (index, entity) in entities.iter().enumerate() {
        world.begin_step();
        world.set(*entity, Health(10 + index as i32));
        schedule.run(&mut world, step_input());
        world.end_step();
    }
    let first = log.last();
    assert_eq!(
        first.matched,
        vec![entities[0].local_index(), entities[1].local_index()]
    );
    assert_eq!(first.window.to().get() - first.window.from().get(), 2);

    // Tick 6: the frame collects the three steps since the tick-3 run.
    world.begin_step();
    schedule.run(&mut world, step_input());
    world.end_step();
    let second = log.last();
    assert_eq!(
        second.matched,
        vec![
            entities[2].local_index(),
            entities[3].local_index(),
            entities[4].local_index()
        ]
    );
    assert_eq!(second.window.to().get() - second.window.from().get(), 3);
}

#[test]
fn a_manual_query_outside_a_system_keeps_the_ambient_window() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id(());
    step(&mut world, |world| {
        world.set(entity, Health(1));
    });

    let visible = world.visible_change_tick();
    assert_eq!(world.change_window().from(), visible.saturating_sub(1));
    assert_eq!(world.change_window().to(), visible);
    assert_eq!(
        nagara_ecs::query::<Changed<Health>>().iter::<Entity>(&world)
            .map(|entity| entity.local_index())
            .collect::<Vec<_>>(),
        vec![entity.local_index()]
    );

    let log = Log::new();
    let (mut schedule, _) = schedule_with(&log);
    schedule.initialize(&mut world).unwrap();
    world.begin_step();
    schedule.run(&mut world, step_input());
    world.end_step();
    let visible = world.visible_change_tick();
    assert_eq!(
        world.change_window().from(),
        visible.saturating_sub(1),
        "the system scope does not leak into the ambient window"
    );
    assert_eq!(world.change_window().to(), visible);
}

#[test]
fn an_overflowing_cursor_clamps_and_reports_the_change_gap() {
    let mut world = world();
    track_health(&mut world);

    let log = Log::new();
    let (mut schedule, id) = schedule_with(&log);
    schedule.disable_system(id);
    schedule.initialize(&mut world).unwrap();

    // Twelve idle steps exceed the eight-tick retention ring.
    for _ in 0..12 {
        step(&mut world, |_| {});
    }
    let visible = world.visible_change_tick();
    assert_eq!(visible.get(), 12);

    schedule.enable_system(id);
    world.begin_step();
    schedule.run(&mut world, step_input());
    let overflow = log.last();
    assert_eq!(overflow.last, ChangeTick::ZERO, "the cursor is retained");
    assert_eq!(overflow.window.to(), visible);
    assert_eq!(
        overflow.window.from().get(),
        visible.get() - 8,
        "the window clamps to the oldest retained tick"
    );
    assert_eq!(
        overflow.gap, 4,
        "the dropped ticks are reported as the change gap"
    );
    assert_eq!(overflow.gap, overflow.window.missed());
    assert!(
        world.change_gap() == 0,
        "the ambient window has no gap; the scoped gap is separate"
    );
    world.end_step();
}

#[test]
fn despawn_is_not_deleted() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id((Health(1),));
    step(&mut world, |_| {});

    step(&mut world, |world| {
        assert!(world.despawn(entity));
    });

    assert!(!world.is_alive(entity));
    assert!(!world.has_deleted::<Health>(entity));
    assert!(
        nagara_ecs::query::<Deleted<Health>>().iter::<Entity>(&world).count() == 0,
        "despawn is not a live removal"
    );
    assert!(
        nagara_ecs::query::<Added<Health>>().iter::<Entity>(&world).count() == 0,
        "the released slot clears its retained marks"
    );
}

#[test]
fn a_reused_slot_cannot_inherit_marks_or_generation() {
    let mut world = world();
    track_health(&mut world);
    let old = world.spawn_id((Health(1),));
    let slot = old.local_index();
    step(&mut world, |_| {});

    step(&mut world, |world| {
        assert!(world.despawn(old));
    });
    world.begin_step();
    let new = world.spawn_id((Health(2),));
    world.end_step();

    assert_eq!(new.local_index(), slot, "the allocator reused the slot");
    assert_ne!(new, old, "the generation differs");
    assert!(!world.is_alive(old));
    assert!(!world.has_added::<Health>(old));
    assert!(!world.has_deleted::<Health>(old));
    assert_eq!(
        nagara_ecs::query::<Added<Health>>().iter::<Entity>(&world)
            .map(|entity| entity.local_index())
            .collect::<Vec<_>>(),
        vec![slot],
        "only the new occupant matches Added"
    );
    assert!(
        nagara_ecs::query::<Deleted<Health>>().iter::<Entity>(&world).count() == 0,
        "the old occupant's release did not leave a Deleted mark"
    );
    assert!(world.has_added::<Health>(new));
}

fn determinism_scenario() -> Vec<Observation> {
    let mut world = world();
    track_health(&mut world);
    let entities: Vec<_> = (0..4).map(|index| world.spawn_id((Health(index),))).collect();

    let log = Log::new();
    let (mut schedule, _) = schedule_with(&log);
    schedule.initialize(&mut world).unwrap();

    for (index, entity) in entities.into_iter().enumerate() {
        world.begin_step();
        world.set(entity, Health(index as i32 + 10));
        schedule.run(&mut world, step_input());
        world.end_step();
        if index == 1 {
            world.begin_step();
            schedule.run(&mut world, step_input());
            world.end_step();
        }
    }
    log.entries()
}

#[test]
fn identical_runs_produce_identical_observations() {
    let first = determinism_scenario();
    let second = determinism_scenario();

    assert_eq!(first, second);
    assert!(first
        .iter()
        .any(|observation| !observation.matched.is_empty()));
}

struct StateWatcher {
    state: Option<Query<Changed<Health>>>,
    counts: Arc<Mutex<Vec<usize>>>,
}

impl System for StateWatcher {
    fn init(&mut self, world: &mut World) {
        let mut q = query::<Changed<Health>>();
        q.update(world);
        self.state = Some(q);
    }

    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        let mut state = self.state.take().expect("init created the state");
        let count = state.iter::<Entity>(ctx.world()).count();
        self.state = Some(state);
        self.counts.lock().unwrap().push(count);
    }
}

#[test]
fn query_state_rebuilds_as_the_system_window_moves() {
    let mut world = world();
    track_health(&mut world);
    let entity = world.spawn_id(());
    let counts = Arc::new(Mutex::new(Vec::new()));
    let mut schedule = Schedule::new();
    schedule.add_system(StateWatcher {
        state: None,
        counts: counts.clone(),
    });
    schedule.initialize(&mut world).unwrap();

    step(&mut world, |world| {
        world.set(entity, Health(1));
    });
    world.begin_step();
    schedule.run(&mut world, step_input());
    world.end_step();

    step(&mut world, |world| {
        schedule.run(world, step_input());
    });

    step(&mut world, |world| {
        world.set(entity, Health(2));
    });
    world.begin_step();
    schedule.run(&mut world, step_input());
    world.end_step();

    assert_eq!(*counts.lock().unwrap(), vec![1, 0, 1]);
}
