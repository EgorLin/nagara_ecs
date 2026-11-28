use std::time::Duration;

use nagara_ecs::{
    Component, Resource, Schedule, StepInput, System, SystemContext, SystemSet, World, query,
};

#[derive(Debug, Clone, Copy)]
struct Counter(u32);
impl Component for Counter {}

#[derive(Default)]
struct StepLog(u32);
impl Resource for StepLog {}

enum Sim {}
impl SystemSet for Sim {}

struct IncrementSystem;
impl System for IncrementSystem {
    fn update(&mut self, ctx: &mut SystemContext<'_>) {
        let dt_ms = (ctx.delta_secs_f32() * 1000.0) as u32;
        for c in query::<()>().iter_mut::<&mut Counter>(ctx.world_mut()) {
            c.0 += dt_ms;
        }
        ctx.world_mut().get_resource_mut::<StepLog>().unwrap().0 += 1;
    }
}

fn main() {
    let mut world = World::builder().types::<Counter>().build();
    world.init_resource::<StepLog>();
    let e = world.spawn((Counter(0),)).id();

    let mut schedule = Schedule::new();
    schedule.add_set::<Sim>();
    schedule.add_system(IncrementSystem).in_set::<Sim>();
    schedule.initialize(&mut world).expect("valid schedule");

    let input = StepInput::new(Duration::from_millis(16));
    schedule.run(&mut world, input);
    schedule.run(&mut world, input);

    println!(
        "counter={}, steps={}",
        world.entity(e).unwrap().read::<Counter>().0,
        world.get_resource::<StepLog>().unwrap().0
    );
}
