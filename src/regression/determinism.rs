//! Determinism: query order, cross-world stability, golden fingerprint, and
//! the no-op step barrier's effect on a prepared plan.

use nagara_ecs::{With, And, Component, Entity, Without, World, WorldConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct B(i32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Late(i32);
impl Component for Late {}

struct Player;
impl Component for Player {}

struct Dead;
impl Component for Dead {}

const CAPACITY: usize = 8192;
const INITIAL: usize = 4200;
const CHUNK_SLOTS: u32 = 4096;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const RECORDED_FNV1A: u64 = 0x4464_8428_e542_9c5e;

type Row = (u32, u32, i32);
type OptionRow = (u32, u32, Option<i32>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Live {
    generation: u32,
    a: Option<i32>,
    b: Option<i32>,
    player: bool,
    dead: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    a: Option<i32>,
    b: Option<i32>,
    player: bool,
    dead: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Observed {
    all_a: Vec<Row>,
    player_a: Vec<Row>,
    not_dead_a: Vec<Row>,
    optional_b: Vec<OptionRow>,
    player_alive_b: Vec<OptionRow>,
}

fn world() -> World {
    World::builder()
        .config(WorldConfig {
            entity_capacity: CAPACITY,
            base_clusters: 1,
        })
        .types::<(A, B, Late, Player, Dead)>()
        .build()
}

fn shape(serial: usize) -> Shape {
    Shape {
        a: (serial % 3 != 0).then_some(serial as i32),
        b: (serial % 5 != 0).then_some(serial as i32 * 10),
        player: serial % 4 == 0,
        dead: serial % 9 == 0,
    }
}

fn spawn_shape(world: &mut World, serial: usize) -> (Entity, Live) {
    let shape = shape(serial);
    let entity = world.spawn_id(());
    if let Some(value) = shape.a {
        world.set(entity, A(value));
    }
    if let Some(value) = shape.b {
        world.set(entity, B(value));
    }
    if shape.player {
        world.set(entity, Player);
    }
    if shape.dead {
        world.set(entity, Dead);
    }

    let live = Live {
        generation: entity.generation(),
        a: shape.a,
        b: shape.b,
        player: shape.player,
        dead: shape.dead,
    };
    (entity, live)
}

fn build(world: &mut World) -> Vec<Option<Live>> {
    let mut model = vec![None; CAPACITY];
    let mut spawned = Vec::with_capacity(INITIAL);
    for serial in 0..INITIAL {
        let (entity, live) = spawn_shape(world, serial);
        model[entity.local_index() as usize] = Some(live);
        spawned.push(entity);
    }

    let despawned: Vec<Entity> = spawned
        .iter()
        .copied()
        .enumerate()
        .filter(|(index, _)| index % 11 == 0)
        .map(|(_, entity)| entity)
        .collect();
    for &entity in &despawned {
        assert!(world.despawn(entity));
        model[entity.local_index() as usize] = None;
    }

    for serial in INITIAL..INITIAL + despawned.len() {
        let (entity, live) = spawn_shape(world, serial);
        model[entity.local_index() as usize] = Some(live);
    }

    model
}

fn rows(
    model: &[Option<Live>],
    keep: impl Fn(&Live) -> bool,
    value: impl Fn(&Live) -> i32,
) -> Vec<Row> {
    model
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let live = entry.as_ref()?;
            keep(live)
                .then(|| (index as u32, live.generation, value(live)))
        })
        .collect()
}

fn option_rows(
    model: &[Option<Live>],
    keep: impl Fn(&Live) -> bool,
    value: impl Fn(&Live) -> Option<i32>,
) -> Vec<OptionRow> {
    model
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let live = entry.as_ref()?;
            keep(live)
                .then(|| (index as u32, live.generation, value(live)))
        })
        .collect()
}

fn expected(model: &[Option<Live>]) -> Observed {
    Observed {
        all_a: rows(model, |live| live.a.is_some(), |live| live.a.unwrap()),
        player_a: rows(
            model,
            |live| live.a.is_some() && live.player,
            |live| live.a.unwrap(),
        ),
        not_dead_a: rows(
            model,
            |live| live.a.is_some() && !live.dead,
            |live| live.a.unwrap(),
        ),
        optional_b: option_rows(model, |_| true, |live| live.b),
        player_alive_b: option_rows(
            model,
            |live| live.player && !live.dead,
            |live| live.b,
        ),
    }
}

fn observe(world: &World) -> Observed {
    Observed {
        all_a: nagara_ecs::query::<()>().iter::<(Entity, &A)>(&world)
            .map(|(entity, a)| (entity.local_index(), entity.generation(), a.0))
            .collect(),
        player_a: nagara_ecs::query::<With<Player>>().iter::<(Entity, &A)>(&world)
            .map(|(entity, a)| (entity.local_index(), entity.generation(), a.0))
            .collect(),
        not_dead_a: nagara_ecs::query::<Without<Dead>>().iter::<(Entity, &A)>(&world)
            .map(|(entity, a)| (entity.local_index(), entity.generation(), a.0))
            .collect(),
        optional_b: nagara_ecs::query::<()>().iter::<(Entity, Option<&B>)>(&world)
            .map(|(entity, b)| {
                (
                    entity.local_index(),
                    entity.generation(),
                    b.map(|b| b.0),
                )
            })
            .collect(),
        player_alive_b: nagara_ecs::query::<And<With<Player>, Without<Dead>>>().iter::<(Entity, Option<&B>)>(&world)
            .map(|(entity, b)| {
                (
                    entity.local_index(),
                    entity.generation(),
                    b.map(|b| b.0),
                )
            })
            .collect(),
    }
}

fn run_scenario() -> (Vec<Option<Live>>, Observed) {
    let mut world = world();
    let model = build(&mut world);
    let observed = observe(&world);
    (model, observed)
}

fn assert_ascending<T>(rows: &[(u32, u32, T)]) {
    assert!(
        rows.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "query rows are not strictly ascending by local index"
    );
}

fn mix_u32(hash: &mut u64, value: u32) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn mix_i32(hash: &mut u64, value: i32) {
    mix_u32(hash, value as u32);
}

fn mix_rows(hash: &mut u64, rows: &[Row]) {
    for &(index, generation, value) in rows {
        mix_u32(hash, index);
        mix_u32(hash, generation);
        mix_i32(hash, value);
    }
}

fn mix_option_rows(hash: &mut u64, rows: &[OptionRow]) {
    for &(index, generation, value) in rows {
        mix_u32(hash, index);
        mix_u32(hash, generation);
        match value {
            Some(value) => {
                mix_u32(hash, 1);
                mix_i32(hash, value);
            }
            None => mix_u32(hash, 0),
        }
    }
}

fn scenario_fingerprint() -> u64 {
    let (model, observed) = run_scenario();
    assert_eq!(observed, expected(&model));

    let mut hash = FNV_OFFSET_BASIS;
    mix_u32(&mut hash, 1);
    mix_rows(&mut hash, &observed.all_a);
    mix_u32(&mut hash, 2);
    mix_rows(&mut hash, &observed.player_a);
    mix_u32(&mut hash, 3);
    mix_rows(&mut hash, &observed.not_dead_a);
    mix_u32(&mut hash, 4);
    mix_option_rows(&mut hash, &observed.optional_b);
    mix_u32(&mut hash, 5);
    mix_option_rows(&mut hash, &observed.player_alive_b);
    hash
}

#[test]
fn query_order_is_ascending_index() {
    let (model, observed) = run_scenario();

    assert_eq!(observed, expected(&model));
    assert_ascending(&observed.all_a);
    assert_ascending(&observed.player_a);
    assert_ascending(&observed.not_dead_a);
    assert_ascending(&observed.optional_b);
    assert_ascending(&observed.player_alive_b);

    let live_count = model.iter().flatten().count();
    assert!(live_count > 300, "scenario must exceed 300 live entities");
    assert!(
        observed.all_a.iter().any(|row| row.0 < CHUNK_SLOTS)
            && observed.all_a.iter().any(|row| row.0 >= CHUNK_SLOTS),
        "query must cross the chunk boundary"
    );
    assert!(
        observed.all_a.iter().any(|row| row.0 / 256 >= 10),
        "query must span at least ten 256-slot segments"
    );
}

#[test]
fn query_order_is_stable_across_worlds() {
    let (_, first) = run_scenario();
    let (_, second) = run_scenario();

    assert_eq!(
        first, second,
        "fresh worlds must produce the same (local_index, generation, value) sequence"
    );
}

#[test]
fn query_order_fingerprint_is_stable() {
    let first = scenario_fingerprint();
    let second = scenario_fingerprint();

    assert_eq!(first, second, "the scenario hashed differently in two runs");
    assert_eq!(first, RECORDED_FNV1A);
}

#[test]
fn barrier_seam_keeps_query_plan() {
    let mut world = world();
    let entities: Vec<Entity> = (0..320).map(|_| world.spawn_id(())).collect();
    for (index, &entity) in entities[..128].iter().enumerate() {
        world.set(entity, A(index as i32));
    }

    let mut a_state = nagara_ecs::query::<()>();
    let before: Vec<Row> = a_state
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), entity.generation(), a.0))
        .collect();
    assert_eq!(before.len(), 128);

    let mut late_state = nagara_ecs::query::<()>();
    assert!(late_state.iter::<(Entity, &Late)>(&world).next().is_none());

    let revision = world.structural_revision();
    let previous_tick = world.tick();
    let step = world.begin_step();
    assert_eq!(step.get(), previous_tick.get() + 1);
    assert_eq!(world.tick(), step);
    assert_eq!(world.structural_revision(), revision);

    let during: Vec<Row> = a_state
        .iter::<(Entity, &A)>(&world)
        .map(|(entity, a)| (entity.local_index(), entity.generation(), a.0))
        .collect();
    assert_eq!(during, before);
    assert!(late_state.iter::<(Entity, &Late)>(&world).next().is_none());

    world.end_step();
    assert_eq!(world.structural_revision(), revision);

    for (index, &entity) in entities[128..160].iter().enumerate() {
        world.set(entity, Late(index as i32));
    }
    assert_ne!(world.structural_revision(), revision);

    let late_after: Vec<Row> = late_state
        .iter::<(Entity, &Late)>(&world)
        .map(|(entity, late)| (entity.local_index(), entity.generation(), late.0))
        .collect();
    let expected_late: Vec<Row> = nagara_ecs::query::<()>().iter::<(Entity, &Late)>(&world)
        .map(|(entity, late)| (entity.local_index(), entity.generation(), late.0))
        .collect();
    assert_eq!(late_after, expected_late);
    assert_eq!(late_after.len(), 32);
}
