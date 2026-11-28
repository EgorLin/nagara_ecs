//! Schedule registration and graph build through the public API.

use std::sync::{Arc, Mutex};

use nagara_ecs::{
    Feature, Schedule, ScheduleError, System, SystemContext, SystemSet, World,
};

#[derive(Clone, Default)]
struct Trace(Arc<Mutex<Vec<&'static str>>>);

impl Trace {
    fn new() -> Self {
        Trace::default()
    }

    fn push(&self, name: &'static str) {
        self.0.lock().unwrap().push(name);
    }

    fn items(&self) -> Vec<&'static str> {
        self.0.lock().unwrap().clone()
    }
}

struct InitSystem {
    name: &'static str,
    trace: Trace,
}

impl System for InitSystem {
    fn init(&mut self, _world: &mut World) {
        self.trace.push(self.name);
    }

    fn update(&mut self, _ctx: &mut SystemContext<'_>) {}
}

struct Noop;

impl System for Noop {
    fn update(&mut self, _ctx: &mut SystemContext<'_>) {}
}

struct InputSet;
impl SystemSet for InputSet {}

struct SimulationSet;
impl SystemSet for SimulationSet {}

struct FirstSet;
impl SystemSet for FirstSet {}

struct SecondSet;
impl SystemSet for SecondSet {}

struct NeverRegistered;
impl SystemSet for NeverRegistered {}

struct DemoFeature;

impl Feature for DemoFeature {
    fn register(&mut self, schedule: &mut Schedule) {
        schedule.add_system(Noop);
        schedule.add_system(Noop);
    }
}

fn world() -> World {
    World::builder().build()
}

#[test]
fn system_ids_follow_registration_order() {
    let mut schedule = Schedule::new();

    let a = schedule.add_system(Noop).id();
    let b = schedule.add_system(Noop).id();
    let c = schedule.add_system(Noop).id();

    assert!(a < b);
    assert!(b < c);
}

#[test]
fn typed_sets_auto_register_once() {
    let mut schedule = Schedule::new();

    schedule.add_system(Noop).in_set::<InputSet>();
    schedule.add_system(Noop).in_set::<InputSet>();

    assert!(schedule.enable::<InputSet>().is_ok());
    assert_eq!(schedule.add_set::<InputSet>(), schedule.add_set::<InputSet>());
}

#[test]
fn add_set_is_idempotent() {
    let mut schedule = Schedule::new();

    let first = schedule.add_set::<InputSet>();
    let second = schedule.add_set::<InputSet>();

    assert_eq!(first, second);
}

#[test]
fn feature_register_adds_systems() {
    let mut schedule = Schedule::new();
    let mut feature = DemoFeature;

    feature.register(&mut schedule);
    schedule.initialize(&mut world()).unwrap();

    assert_eq!(schedule.execution_order().len(), 2);
}

#[test]
fn unknown_typed_set_enable_returns_unknown_set() {
    let mut schedule = Schedule::new();

    let expected = Err(ScheduleError::UnknownSet {
        name: std::any::type_name::<NeverRegistered>(),
    });

    assert_eq!(schedule.enable::<NeverRegistered>(), expected);
    assert_eq!(schedule.disable::<NeverRegistered>(), expected);
}

#[test]
#[should_panic(expected = "registration is closed")]
fn registration_after_initialize_panics() {
    let mut schedule = Schedule::new();
    schedule.initialize(&mut world()).unwrap();

    schedule.add_system(Noop);
}

#[test]
fn independent_systems_keep_registration_order() {
    let mut schedule = Schedule::new();
    let a = schedule.add_system(Noop).id();
    let b = schedule.add_system(Noop).id();
    let c = schedule.add_system(Noop).id();

    schedule.initialize(&mut world()).unwrap();

    assert_eq!(schedule.execution_order(), &[a, b, c]);
}

#[test]
fn before_after_system_edges() {
    let mut schedule = Schedule::new();
    let b = schedule.add_system(Noop).id();
    let a = schedule.add_system(Noop).before(b).id();

    schedule.initialize(&mut world()).unwrap();

    assert_eq!(schedule.execution_order(), &[a, b]);
}

#[test]
fn set_order_expands_to_members() {
    let mut schedule = Schedule::new();
    let b = schedule.add_system(Noop).in_set::<SimulationSet>().id();
    let a = schedule.add_system(Noop).in_set::<InputSet>().id();
    schedule.set_after::<SimulationSet, InputSet>();

    schedule.initialize(&mut world()).unwrap();

    assert_eq!(schedule.execution_order(), &[a, b]);
}

#[test]
fn membership_resolved_at_build() {
    let mut schedule = Schedule::new();
    schedule.set_after::<SimulationSet, InputSet>();

    let b = schedule.add_system(Noop).in_set::<SimulationSet>().id();
    let a = schedule.add_system(Noop).in_set::<InputSet>().id();

    schedule.initialize(&mut world()).unwrap();

    assert_eq!(schedule.execution_order(), &[a, b]);
}

#[test]
fn system_cycle_lists_its_systems() {
    let mut schedule = Schedule::new();
    let a = schedule.add_system(Noop).id();
    let b = schedule.add_system(Noop).id();
    schedule.add_order(a, b);
    schedule.add_order(b, a);

    match schedule.initialize(&mut world()) {
        Err(ScheduleError::SystemCycle { systems }) => {
            assert!(systems.contains(&a));
            assert!(systems.contains(&b));
        }
        other => panic!("expected SystemCycle, got {other:?}"),
    }
}

#[test]
fn set_cycle_names_its_sets() {
    let mut schedule = Schedule::new();
    schedule.set_after::<FirstSet, SecondSet>();
    schedule.set_after::<SecondSet, FirstSet>();

    match schedule.initialize(&mut world()) {
        Err(ScheduleError::SetCycle { names }) => {
            assert!(names.contains(&std::any::type_name::<FirstSet>()));
            assert!(names.contains(&std::any::type_name::<SecondSet>()));
        }
        other => panic!("expected SetCycle, got {other:?}"),
    }
}

#[test]
fn overlapping_ordered_sets_are_rejected() {
    let mut schedule = Schedule::new();
    let first = schedule.add_set::<FirstSet>();
    let second = schedule.add_set::<SecondSet>();
    schedule.set_before::<FirstSet, SecondSet>();
    let system = schedule
        .add_system(Noop)
        .in_set::<FirstSet>()
        .in_set::<SecondSet>()
        .id();

    assert_eq!(
        schedule.initialize(&mut world()),
        Err(ScheduleError::OverlappingSets {
            system,
            first,
            second,
        })
    );
}

#[test]
fn initialize_calls_init_in_run_order() {
    let trace = Trace::new();
    let mut schedule = Schedule::new();
    let b = schedule
        .add_system(InitSystem {
            name: "b",
            trace: trace.clone(),
        })
        .id();
    schedule.add_system(InitSystem {
        name: "a",
        trace: trace.clone(),
    })
    .before(b);

    schedule.initialize(&mut world()).unwrap();

    assert_eq!(trace.items(), vec!["a", "b"]);
}

#[test]
fn second_initialize_returns_already_initialized() {
    let mut schedule = Schedule::new();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();

    assert_eq!(
        schedule.initialize(&mut world),
        Err(ScheduleError::AlreadyInitialized)
    );
}

