use nagara_ecs::{Component, Tag, With, Without, World, query};

#[derive(Debug, Clone, Copy)]
struct Position {
    x: f32,
    y: f32,
}
impl Component for Position {}

#[derive(Debug, Clone, Copy)]
struct Velocity {
    dx: f32,
    dy: f32,
}
impl Component for Velocity {}

enum Frozen {}
impl Component for Frozen {}
impl Tag for Frozen {}

fn main() {
    let mut world = World::builder()
        .types::<(Position, Velocity)>()
        .tags::<Frozen>()
        .build();

    let mover = world
        .spawn((Position { x: 0.0, y: 0.0 }, Velocity { dx: 2.0, dy: 3.0 }))
        .id();
    let frozen = world
        .spawn((Position { x: 10.0, y: 10.0 }, Velocity { dx: 1.0, dy: 1.0 }))
        .set_tag::<Frozen>()
        .id();

    for (pos, vel) in
        query::<Without<Frozen>>().iter_mut::<(&mut Position, &Velocity)>(&mut world)
    {
        pos.x += vel.dx;
        pos.y += vel.dy;
    }

    let mover_pos = world.entity(mover).unwrap().read::<Position>();
    let frozen_pos = world.entity(frozen).unwrap().read::<Position>();
    println!(
        "mover=({}, {}), frozen=({}, {}), frozen_count={}",
        mover_pos.x,
        mover_pos.y,
        frozen_pos.x,
        frozen_pos.y,
        query::<With<Frozen>>().count(&world),
    );

    let removed = query::<With<Frozen>>().despawn_batch(&mut world);
    println!("despawned frozen={removed}, remaining={}", world.len());
}
