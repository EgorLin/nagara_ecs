//! Run conditions through the public API.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use nagara_ecs::{
    Component, Entity, QueryFilter, Resource, Schedule, StepInput, System, SystemContext,
    SystemSet, With, World,
};

#[derive(Clone, Default)]
struct Recorder {
    enables: Arc<AtomicUsize>,
    disables: Arc<AtomicUsize>,
    updates: Arc<AtomicUsize>,
}

impl Recorder {
    fn enables(&self) -> usize {
        self.enables.load(Ordering::Relaxed)
    }

    fn disables(&self) -> usize {
        self.disables.load(Ordering::Relaxed)
    }

    fn updates(&self) -> usize {
        self.updates.load(Ordering::Relaxed)
    }
}

struct Record {
    recorder: Recorder,
}

impl System for Record {
    fn on_enable(&mut self, _ctx: &mut SystemContext<'_>) {
        self.recorder.enables.fetch_add(1, Ordering::Relaxed);
    }

    fn update(&mut self, _ctx: &mut SystemContext<'_>) {
        self.recorder.updates.fetch_add(1, Ordering::Relaxed);
    }

    fn on_disable(&mut self, _ctx: &mut SystemContext<'_>) {
        self.recorder.disables.fetch_add(1, Ordering::Relaxed);
    }
}

struct MembersSet;
impl SystemSet for MembersSet {}

struct Marker;
impl Component for Marker {}

fn world() -> World {
    World::builder().types::<Marker>().build()
}

#[derive(Debug)]
struct Gate(bool);
impl Resource for Gate {}

struct OpenGate;

impl System for OpenGate {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        if let Some(gate) = ctx.world_mut().get_resource_mut::<Gate>() {
            gate.0 = true;
        }
    }
}

fn run(schedule: &mut Schedule, world: &mut World) {
    schedule.run(world, StepInput::default());
}

#[test]
fn run_if_toggles_without_touching_enable() {
    let flag = Arc::new(AtomicBool::new(false));
    let recorder = Recorder::default();
    let mut schedule = Schedule::new();
    let condition = flag.clone();
    schedule
        .add_system(Record {
            recorder: recorder.clone(),
        })
        .run_if(move |_world, _tick| condition.load(Ordering::Relaxed));
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 0);
    assert_eq!(recorder.enables(), 1);

    flag.store(true, Ordering::Relaxed);
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 1);
    assert_eq!(recorder.enables(), 1);
    assert_eq!(recorder.disables(), 0);

    flag.store(false, Ordering::Relaxed);
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 1);
    assert_eq!(recorder.disables(), 0);
}

#[test]
fn set_condition_evaluated_once_per_step() {
    let evaluations = Arc::new(AtomicUsize::new(0));
    let mut schedule = Schedule::new();
    let counter = evaluations.clone();
    schedule.set_run_if::<MembersSet>(move |_world, _tick| {
        counter.fetch_add(1, Ordering::Relaxed);
        true
    });
    schedule
        .add_system(Record {
            recorder: Recorder::default(),
        })
        .in_set::<MembersSet>();
    schedule
        .add_system(Record {
            recorder: Recorder::default(),
        })
        .in_set::<MembersSet>();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    for _ in 0..3 {
        run(&mut schedule, &mut world);
    }

    assert_eq!(evaluations.load(Ordering::Relaxed), 3);
}

#[test]
fn conditions_evaluate_before_updates() {
    let recorder = Recorder::default();
    let mut schedule = Schedule::new();
    schedule.add_system(OpenGate);
    schedule.add_system(Record {
        recorder: recorder.clone(),
    })
    .run_if(|world, _tick| {
        world
            .get_resource::<Gate>()
            .is_some_and(|gate| gate.0)
    });
    let mut world = world();
    world.insert_resource(Gate(false));

    schedule.initialize(&mut world).unwrap();
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 0);

    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 1);
}

#[test]
fn run_if_any_matches_and_run_if_not_inverts() {
    let any = Recorder::default();
    let none = Recorder::default();
    let mut schedule = Schedule::new();
    schedule.add_system(Record {
        recorder: any.clone(),
    })
    .run_if_exists::<With<Marker>>();
    schedule.add_system(Record {
        recorder: none.clone(),
    })
    .run_if_not::<With<Marker>>();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    run(&mut schedule, &mut world);
    assert_eq!((any.updates(), none.updates()), (0, 1));

    let entity = world.spawn_id(());
    world.set(entity, Marker);
    run(&mut schedule, &mut world);
    assert_eq!((any.updates(), none.updates()), (1, 1));

    world.despawn(entity);
    run(&mut schedule, &mut world);
    assert_eq!((any.updates(), none.updates()), (1, 2));
}

#[test]
fn query_exists_matches_query_results() {
    struct A;
    impl Component for A {}

    struct B;
    impl Component for B {}

    fn same<F: QueryFilter + 'static>(world: &World) -> bool {
        let mut q = nagara_ecs::query::<F>();
        let any = q.exists(world);
        assert_eq!(any, q.iter::<Entity>(world).next().is_some());
        any
    }

    let mut world = World::builder().types::<(A, B)>().build();
    assert!(!same::<With<A>>(&world));
    assert!(!same::<With<(A, B)>>(&world));

    let first = world.spawn_id(());
    world.set(first, A);
    assert!(same::<With<A>>(&world));
    assert!(!same::<With<(A, B)>>(&world));

    let second = world.spawn_id(());
    world.set(second, A);
    world.set(second, B);
    assert!(same::<With<A>>(&world));
    assert!(same::<With<(A, B)>>(&world));

    world.despawn(second);
    assert!(same::<With<A>>(&world));
    assert!(!same::<With<(A, B)>>(&world));
}

#[test]
fn conditions_do_not_fire_enable_hooks() {
    let flag = Arc::new(AtomicBool::new(false));
    let recorder = Recorder::default();
    let mut schedule = Schedule::new();
    let condition = flag.clone();
    schedule.set_run_if::<MembersSet>(move |_world, _tick| condition.load(Ordering::Relaxed));
    schedule
        .add_system(Record {
            recorder: recorder.clone(),
        })
        .in_set::<MembersSet>();
    let mut world = world();

    schedule.initialize(&mut world).unwrap();
    run(&mut schedule, &mut world);
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 0);
    assert_eq!(recorder.enables(), 1);
    assert_eq!(recorder.disables(), 0);

    flag.store(true, Ordering::Relaxed);
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 1);
    assert_eq!(recorder.enables(), 1);
    assert_eq!(recorder.disables(), 0);

    flag.store(false, Ordering::Relaxed);
    run(&mut schedule, &mut world);
    assert_eq!(recorder.updates(), 1);
    assert_eq!(recorder.enables(), 1);
    assert_eq!(recorder.disables(), 0);
}
