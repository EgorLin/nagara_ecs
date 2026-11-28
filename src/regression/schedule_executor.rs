//! Executor and lifecycle through the public API.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use nagara_ecs::{
    Component, Entity, Schedule, StepInput, System, SystemContext, SystemSet, World,
};

#[derive(Clone, Default)]
struct Trace(Arc<Mutex<Vec<String>>>);

impl Trace {
    fn new() -> Self {
        Trace::default()
    }

    fn push(&self, item: impl Into<String>) {
        self.0.lock().unwrap().push(item.into());
    }

    fn items(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

struct Probe {
    name: &'static str,
    trace: Trace,
}

impl Probe {
    fn new(name: &'static str, trace: &Trace) -> Self {
        Probe {
            name,
            trace: trace.clone(),
        }
    }

    fn record(&self, hook: &str) {
        self.trace.push(format!("{hook}:{}", self.name));
    }
}

impl System for Probe {
    fn init(&mut self, _world: &mut World) {
        self.record("init");
    }

    fn on_enable(&mut self, _ctx: &mut SystemContext<'_>) {
        self.record("enable");
    }

    fn update(&mut self, _ctx: &mut SystemContext<'_>) {
        self.record("update");
    }

    fn on_disable(&mut self, _ctx: &mut SystemContext<'_>) {
        self.record("disable");
    }

    fn dispose(&mut self, _world: &mut World) {
        self.record("dispose");
    }
}

struct BlockedSet;
impl SystemSet for BlockedSet {}

struct OtherSet;
impl SystemSet for OtherSet {}

fn world() -> World {
    World::builder().build()
}

#[test]
fn lifecycle_init_on_enable_update_dispose() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    schedule.add_system(Probe::new("a", &trace));
    schedule.add_system(Probe::new("b", &trace));
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    assert_eq!(trace.items(), vec!["init:a", "init:b"]);

    schedule.run(&mut world, StepInput::default());
    assert_eq!(
        trace.items(),
        vec!["init:a", "init:b", "enable:a", "enable:b", "update:a", "update:b"]
    );

    trace.clear();
    schedule.run(&mut world, StepInput::default());
    assert_eq!(trace.items(), vec!["update:a", "update:b"]);

    trace.clear();
    schedule.shutdown(&mut world);
    assert_eq!(trace.items(), vec!["dispose:b", "dispose:a"]);
}

#[test]
fn disabled_system_skips_update_but_disposes() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    let a = schedule.add_system(Probe::new("a", &trace)).id();
    let b = schedule.add_system(Probe::new("b", &trace)).id();
    schedule.disable_system(b);
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    schedule.run(&mut world, StepInput::default());
    schedule.shutdown(&mut world);

    assert_eq!(schedule.execution_order(), &[a, b]);
    assert_eq!(
        trace.items(),
        vec!["init:a", "init:b", "enable:a", "update:a", "dispose:b", "dispose:a"]
    );
}

#[test]
fn enable_disable_applies_next_step() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    schedule.add_system(Probe::new("a", &trace));
    let b = schedule.add_system(Probe::new("b", &trace)).id();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    schedule.run(&mut world, StepInput::default());

    trace.clear();
    schedule.disable_system(b);
    schedule.run(&mut world, StepInput::default());
    assert_eq!(trace.items(), vec!["disable:b", "update:a"]);

    trace.clear();
    schedule.enable_system(b);
    schedule.run(&mut world, StepInput::default());
    assert_eq!(trace.items(), vec!["enable:b", "update:a", "update:b"]);
}

#[test]
fn disable_system_releases_dependents() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    let a = schedule.add_system(Probe::new("a", &trace)).id();
    let _b = schedule.add_system(Probe::new("b", &trace)).depends_on(a).id();
    schedule.disable_system(a);
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    schedule.run(&mut world, StepInput::default());
    assert_eq!(
        trace.items(),
        vec!["init:a", "init:b", "enable:b", "update:b"]
    );

    trace.clear();
    schedule.enable_system(a);
    schedule.run(&mut world, StepInput::default());
    assert_eq!(trace.items(), vec!["enable:a", "update:a", "update:b"]);
}

#[test]
fn disable_set_skips_all_members() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    schedule
        .add_system(Probe::new("a", &trace))
        .in_set::<BlockedSet>();
    schedule
        .add_system(Probe::new("b", &trace))
        .in_set::<BlockedSet>();
    schedule.add_system(Probe::new("c", &trace)).in_set::<OtherSet>();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    schedule.run(&mut world, StepInput::default());
    assert!(trace.items().contains(&"update:c".to_string()));

    trace.clear();
    schedule.disable::<BlockedSet>().unwrap();
    schedule.run(&mut world, StepInput::default());
    assert_eq!(trace.items(), vec!["disable:a", "disable:b", "update:c"]);
}

#[test]
fn enable_state_does_not_reorder() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    let a = schedule
        .add_system(Probe::new("a", &trace))
        .in_set::<BlockedSet>()
        .id();
    let b = schedule.add_system(Probe::new("b", &trace)).id();
    let set = schedule.add_set::<BlockedSet>();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    let order = schedule.execution_order().to_vec();
    assert_eq!(order, vec![a, b]);

    schedule.disable_system(b);
    schedule.disable_set(set);
    assert_eq!(schedule.execution_order(), order.as_slice());

    schedule.enable_system(b);
    schedule.enable_set(set);
    assert_eq!(schedule.execution_order(), order.as_slice());
}

#[test]
fn context_delta_and_tick_are_step_values() {
    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<Vec<(u64, u128)>>>);

    struct Record {
        seen: Seen,
    }

    impl System for Record {
        fn update(&mut self, ctx: &mut SystemContext<'_>) {
            self.seen
                .0
                .lock()
                .unwrap()
                .push((ctx.tick().get(), ctx.delta().as_millis()));
        }
    }

    let seen = Seen::default();
    let mut schedule = Schedule::new();
    schedule.add_system(Record { seen: seen.clone() });
    schedule.add_system(Record { seen: seen.clone() });
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    let tick = world.begin_step();
    let delta = Duration::from_millis(16);
    schedule.run(&mut world, StepInput::new(delta));

    let seen = seen.0.lock().unwrap().clone();
    assert_eq!(seen, vec![(tick.get(), 16), (tick.get(), 16)]);
    assert_eq!(world.tick(), tick);
}

#[test]
fn run_does_not_advance_tick() {
    #[derive(Clone, Default)]
    struct Ticks(Arc<Mutex<Vec<u64>>>);

    struct Record {
        ticks: Ticks,
    }

    impl System for Record {
        fn update(&mut self, ctx: &mut SystemContext<'_>) {
            self.ticks.0.lock().unwrap().push(ctx.tick().get());
        }
    }

    let ticks = Ticks::default();
    let mut schedule = Schedule::new();
    schedule.add_system(Record {
        ticks: ticks.clone(),
    });
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    let before = world.tick();
    schedule.run(&mut world, StepInput::new(Duration::from_millis(8)));

    assert_eq!(world.tick(), before);
    assert_eq!(ticks.0.lock().unwrap().clone(), vec![before.get()]);
}

#[test]
fn plain_loop_needs_no_schedule() {
    #[derive(Debug, PartialEq)]
    struct Position(f32);

    impl Component for Position {}

    #[derive(Debug, PartialEq)]
    struct Velocity(f32);

    impl Component for Velocity {}

    let mut world = World::builder().types::<(Position, Velocity)>().build();
    let e = world.spawn_id(());
    world.set(e, Position(1.0));
    world.set(e, Velocity(2.0));

    let move_total: f32 = nagara_ecs::query::<()>().iter::<(&Position, &Velocity)>(&world)
        .map(|(position, velocity)| position.0 + velocity.0)
        .sum();
    assert_eq!(move_total, 3.0);

    let mut moved = None;
    for (entity, position, velocity) in nagara_ecs::query::<()>().iter_mut::<(Entity, &mut Position, &Velocity)>(&mut world) {
        position.0 += velocity.0;
        moved = Some(entity);
    }

    assert_eq!(moved, Some(e));
    assert_eq!(world.get::<Position>(e).as_deref().as_deref(), Some(&Position(3.0)));
}

#[test]
#[should_panic(expected = "not initialized")]
fn run_before_initialize_panics() {
    let mut schedule = Schedule::new();
    let mut world = world();

    schedule.run(&mut world, StepInput::default());
}

#[test]
#[should_panic(expected = "different world")]
fn schedule_rejects_foreign_world() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    schedule.add_system(Probe::new("a", &trace));
    let mut owner = world();
    let mut foreign = world();

    schedule.initialize(&mut owner).unwrap();
    schedule.run(&mut foreign, StepInput::default());
}
