//! Real external consumers: no access to crate-private primitive oracles.

use nagara_ecs::{
    Bundle, BundleTarget, Component, ComponentHooks, Entity, HookContext, QueryFilter, Tag,
    TrackMask, With, World, query,
};

#[derive(Clone, Debug, Default, PartialEq)]
struct Value(i32);
impl Component for Value {}

#[derive(Debug, PartialEq)]
struct Velocity(i32);
impl Component for Velocity {}

struct Selected;
impl Component for Selected {}
impl Tag for Selected {}

fn world() -> World {
    World::builder().types::<(Value, Velocity)>().tags::<Selected>().build()
}

struct CustomBundle(i32);
impl Bundle for CustomBundle {
    fn spawn_into(self, target: &mut BundleTarget<'_>) {
        (Value(self.0), Velocity(self.0 * 2)).spawn_into(target);
    }
}

#[test]
fn external_root_supports_the_complete_entity_centric_contract() {
    let mut world = world();
    let id;
    {
        let mut entity = world.spawn(CustomBundle(5));
        id = entity.id();
        entity.set(Selected).set(Value(6));
        assert_eq!(entity.add::<Value>(), &mut Value(6));
        entity.write_untracked::<Velocity>().0 += 1;
        entity.write::<Value>().0 += 1;
        assert_eq!(entity.read::<Value>(), &Value(7));
        assert_eq!(entity.read::<Velocity>(), &Velocity(11));
        assert!(entity.delete::<Selected>());
        assert!(!entity.delete::<Selected>());
        assert!(entity.despawn());
    }
    assert!(!world.is_alive(id));
    let reused = world.spawn(());
    assert_eq!(reused.id().local_index(), id.local_index());
    assert_ne!(reused.id(), id);
}

#[test]
fn external_hooks_and_custom_bundles_use_public_extension_contracts() {
    fn added(ctx: &mut HookContext<'_>) {
        let value = ctx.read::<Value>().0;
        ctx.set(Velocity(value + 10));
    }
    let mut world = world();
    world.register_hooks::<Value>(ComponentHooks::new().on_add(added));
    let neighbor = world.spawn((Velocity(73),)).id();
    let mut entity = world.spawn((Value(3),));
    assert_eq!(entity.read::<Velocity>(), &Velocity(13));
    entity.set(Value(4));
    assert_eq!(entity.read::<Velocity>(), &Velocity(13), "replace is not add");
    drop(entity);
    assert_eq!(world.entity(neighbor).unwrap().read::<Velocity>(), &Velocity(73));
}

#[test]
fn external_queries_prepared_plans_runs_and_tracking_remain_usable() {
    let mut world = world();
    world.track::<Value>(TrackMask::CHANGED);
    let id = world.spawn((Value(1), Velocity(2), Selected)).id();
    let mut plan = query::<With<Selected>>();
    world.begin_step();
    for value in plan.iter_mut::<&mut Value>(&mut world) {
        value.0 += 1;
    }
    world.end_step();
    assert!(world.has_changed::<Value>(id));
    let selected: Vec<_> = query::<With<Selected>>().iter::<Entity>(&world).collect();
    assert_eq!(selected, vec![id]);
    let mut sum = 0;
    for (_, values) in query::<()>().dense::<&Value>(&world) {
        sum += values.iter().map(|value| value.0).sum::<i32>();
    }
    assert_eq!(sum, 2);
}

fn count_matching<F: QueryFilter>(q: &mut nagara_ecs::Query<F>, world: &World) -> usize {
    q.iter::<Entity>(world).count()
}

#[test]
fn generic_query_filters_still_cross_the_crate_boundary() {
    let mut world = world();
    world.spawn_id((Value(1), Selected));
    world.spawn_id((Value(2),));
    let mut q = query::<With<Selected>>();
    assert_eq!(count_matching(&mut q, &world), 1);
}

#[test]
fn query_batches_add_set_and_delete_only_matching_entities() {
    let mut world = world();
    let existing = world.spawn_id((Value(7), Selected));
    let missing = world.spawn_id((Selected,));
    let outsider = world.spawn_id((Value(9),));
    let mut selected = query::<With<Selected>>();

    assert_eq!(selected.add_batch::<Value>(&mut world), 1);
    assert_eq!(selected.add_batch::<Value>(&mut world), 0);
    assert_eq!(world.entity(existing).unwrap().get::<Value>(), Some(&Value(7)));
    assert_eq!(world.entity(missing).unwrap().get::<Value>(), Some(&Value(0)));
    assert_eq!(selected.set_batch(&mut world, Value(42)), 2);
    assert_eq!(selected.iter::<&Value>(&world).map(|v| v.0).collect::<Vec<_>>(), [42, 42]);
    assert_eq!(world.entity(outsider).unwrap().get::<Value>(), Some(&Value(9)));
    assert_eq!(selected.delete_batch::<Selected>(&mut world), 2);
    assert_eq!(selected.delete_batch::<Value>(&mut world), 0);
    assert_eq!(world.len(), 3);
}

#[test]
fn query_batch_despawn_clears_full_and_partial_blocks_before_slot_reuse() {
    let mut world = world();
    let ids: Vec<_> = (0..192)
        .map(|index| {
            if index < 64 || index % 2 == 0 {
                world.spawn_id((Value(index), Selected))
            } else {
                world.spawn_id((Value(index),))
            }
        })
        .collect();
    let mut selected = query::<With<Selected>>();

    assert_eq!(selected.despawn_batch(&mut world), 128);
    assert_eq!(selected.despawn_batch(&mut world), 0);
    assert_eq!(world.len(), 64);
    for (index, &id) in ids.iter().enumerate() {
        if index < 64 || index % 2 == 0 {
            assert!(!world.is_alive(id));
        } else {
            assert_eq!(world.entity(id).unwrap().get::<Value>(), Some(&Value(index as i32)));
        }
    }
    let reused: Vec<_> = (0..128).map(|_| world.spawn_id(())).collect();
    assert_eq!(reused[0].local_index(), ids[0].local_index());
    assert!(!world.is_alive(ids[0]));
    for id in reused {
        let entity = world.entity(id).unwrap();
        assert!(!entity.has::<Value>());
        assert!(!entity.has::<Selected>());
    }
}

#[test]
fn query_batches_keep_tracking_and_do_not_pick_up_entities_spawned_by_hooks() {
    fn spawn_replacement(ctx: &mut HookContext<'_>) {
        ctx.spawn_id((Value(99), Selected));
    }

    let mut world = world();
    world.track::<Value>(TrackMask::CHANGED);
    let original = world.spawn_id((Value(1), Selected));
    let mut selected = query::<With<Selected>>();
    world.begin_step();
    assert_eq!(selected.set_batch(&mut world, Value(2)), 1);
    world.end_step();
    assert!(world.has_changed::<Value>(original));

    world.register_hooks::<Value>(ComponentHooks::new().on_remove(spawn_replacement));
    assert_eq!(selected.despawn_batch(&mut world), 1);
    assert!(!world.is_alive(original));
    let remaining: Vec<_> = selected.iter::<(Entity, &Value)>(&world).collect();
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].0, original);
    assert_eq!(remaining[0].1, &Value(99));
}

#[test]
fn v01_component_id_query_count_enum_tags_and_add_feature() {
    use nagara_ecs::{Feature, Schedule, StepInput, System, SystemContext, Tag};
    use std::time::Duration;

    enum Frozen {}
    impl Component for Frozen {}
    impl Tag for Frozen {}

    struct Undeclared;
    impl Component for Undeclared {}

    struct BumpFeature;
    struct BumpSystem;
    impl System for BumpSystem {
        fn update(&mut self, ctx: &mut SystemContext<'_>) {
            for v in query::<()>().iter_mut::<&mut Value>(ctx.world_mut()) {
                v.0 += 1;
            }
        }
    }
    impl Feature for BumpFeature {
        fn register(&mut self, schedule: &mut Schedule) {
            schedule.add_system(BumpSystem);
        }
    }

    let mut world = World::builder()
        .types::<Value>()
        .tags::<(Selected, Frozen)>()
        .build();
    assert!(world.component_id::<Value>().is_some());
    assert!(world.component_id::<Frozen>().is_some());
    assert!(world.component_id::<Undeclared>().is_none());

    let mut q_all = query::<()>();
    let mut q_frozen = query::<With<Frozen>>();
    assert_eq!(q_all.count(&world), 0);
    assert_eq!(q_frozen.count(&world), 0);

    let a = world.spawn((Value(1),)).id();
    let b = world.spawn((Value(2),)).id();
    world.entity_mut(a).unwrap().set_tag::<Frozen>();
    assert_eq!(q_all.count(&world), 2);
    assert_eq!(q_frozen.count(&world), 1);

    assert!(world.entity_mut(b).unwrap().toggle_tag::<Frozen>());
    assert_eq!(q_frozen.count(&world), 2);
    world.entity_mut(a).unwrap().apply_tag::<Frozen>(false);
    assert_eq!(q_frozen.count(&world), 1);

    let mut schedule = Schedule::new();
    schedule.add_feature(BumpFeature);
    schedule.initialize(&mut world).unwrap();
    schedule.run(&mut world, StepInput::new(Duration::from_millis(16)));
    assert_eq!(world.entity(a).unwrap().read::<Value>().0, 2);
    assert_eq!(world.entity(b).unwrap().read::<Value>().0, 3);
}
