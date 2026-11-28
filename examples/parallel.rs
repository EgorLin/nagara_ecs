use nagara_ecs::{Component, World, WorldConfig, query};

#[derive(Clone, Copy)]
struct Value(f32);
impl Component for Value {}

fn main() {
    let mut world = World::builder()
        .config(WorldConfig {
            entity_capacity: 16_384,
            ..Default::default()
        })
        .types::<Value>()
        .build();
    world.spawn_batch((0..16_384).map(|i| (Value(i as f32),)));

    let sum = query::<()>()
        .par_dense_mut::<&mut Value>(&mut world)
        .fold(
            || 0.0_f64,
            |acc, _meta, slice| {
                let mut local = acc;
                for v in slice {
                    v.0 += 1.0;
                    local += v.0 as f64;
                }
                local
            },
            |a, b| a + b,
        );

    println!("entities={}, sum={sum:.0}", world.len());
}
