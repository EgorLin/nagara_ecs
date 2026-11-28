use nagara_ecs::{Added, Changed, Component, ComponentHooks, Entity, TrackMask, World, query};

#[derive(Debug, Clone, Copy)]
struct Health(i32);
impl Component for Health {}

fn on_add_health(ctx: &mut nagara_ecs::HookContext<'_>) {
    println!("added Health({}) to {:?}", ctx.read::<Health>().0, ctx.id());
}

fn on_remove_health(ctx: &mut nagara_ecs::HookContext<'_>) {
    println!("removed Health from {:?}", ctx.id());
}

fn main() {
    let mut world = World::builder().types::<Health>().build();
    world.track::<Health>(TrackMask::ADDED | TrackMask::CHANGED);
    world.register_hooks::<Health>(
        ComponentHooks::new()
            .on_add(on_add_health)
            .on_remove(on_remove_health),
    );

    world.begin_step();
    let e1 = world.spawn((Health(100),)).id();
    let e2 = world.spawn((Health(50),)).id();
    world.end_step();

    let added: Vec<Entity> = query::<Added<Health>>().iter::<Entity>(&world).collect();
    println!("step 1 added: {}", added.len());

    world.begin_step();
    world.entity_mut(e1).unwrap().write::<Health>().0 -= 25;
    world.end_step();

    let changed: Vec<Entity> = query::<Changed<Health>>().iter::<Entity>(&world).collect();
    println!("step 2 changed: {} (e1={:?})", changed.len(), changed);

    world.despawn(e2);
    println!("remaining: {}", world.len());
}
