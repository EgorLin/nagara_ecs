//! Component lifecycle hooks through the public API.
//!
//! Hooks are `fn` pointers, so each test records into a thread-local log. The
//! test harness gives every test its own thread, which keeps the logs isolated.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

use nagara_ecs::{Bundle, BundleTarget, Component, ComponentHooks, Entity, HookContext, Tag, World};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Event {
    component: u8,
    kind: u8,
    local: u32,
    generation: u32,
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

const ADD: u8 = 0;
const REPLACE: u8 = 1;
const REMOVE: u8 = 2;

fn log(component: u8, kind: u8, entity: Entity) {
    EVENTS.with(|events| {
        events.borrow_mut().push(Event {
            component,
            kind,
            local: entity.local_index(),
            generation: entity.generation(),
        })
    });
}

fn events() -> Vec<Event> {
    EVENTS.with(|events| events.borrow().clone())
}

fn clear_events() {
    EVENTS.with(|events| events.borrow_mut().clear());
}

fn kinds(component: u8) -> Vec<u8> {
    events()
        .into_iter()
        .filter(|event| event.component == component)
        .map(|event| event.kind)
        .collect()
}

macro_rules! recording_hooks {
    ($add:ident, $replace:ident, $remove:ident, $component:expr) => {
        fn $add(ctx: &mut HookContext<'_>) {
            log($component, ADD, ctx.id());
        }
        fn $replace(ctx: &mut HookContext<'_>) {
            log($component, REPLACE, ctx.id());
        }
        fn $remove(ctx: &mut HookContext<'_>) {
            log($component, REMOVE, ctx.id());
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct A(i32);
impl Component for A {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct B(i32);
impl Component for B {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Plain(i32);
impl Component for Plain {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HookedTag;
impl Component for HookedTag {}
impl Tag for HookedTag {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlainTag;
impl Component for PlainTag {}
impl Tag for PlainTag {}

#[derive(Debug)]
struct PanicComponent;
impl Component for PanicComponent {}

#[derive(Debug)]
struct Recursive;
impl Component for Recursive {}

recording_hooks!(add_a, replace_a, remove_a, 1);
recording_hooks!(add_b, replace_b, remove_b, 2);
recording_hooks!(add_tag, replace_tag, remove_tag, 3);

fn register_a(world: &mut World) {
    world.register_hooks::<A>(
        ComponentHooks::new()
            .on_add(add_a)
            .on_replace(replace_a)
            .on_remove(remove_a),
    );
}

fn register_b(world: &mut World) {
    world.register_hooks::<B>(
        ComponentHooks::new()
            .on_add(add_b)
            .on_replace(replace_b)
            .on_remove(remove_b),
    );
}

fn register_tag_hooks(world: &mut World) {
    world.register_tag::<HookedTag>();
    world.register_hooks::<HookedTag>(
        ComponentHooks::new()
            .on_add(add_tag)
            .on_replace(replace_tag)
            .on_remove(remove_tag),
    );
}

struct CustomBundle(i32);

impl Bundle for CustomBundle {
    fn spawn_into(self, target: &mut BundleTarget<'_>) {
        target.set(A(self.0));
    }
}

fn world() -> World {
    World::builder()
        .types::<(A, B, Plain, PanicComponent, Recursive)>()
        .tags::<(HookedTag, PlainTag)>()
        .build()
}

#[test]
fn set_distinguishes_add_from_replace_and_direct_writes_are_silent() {
    clear_events();
    let mut world = world();
    register_a(&mut world);
    let entity = world.spawn_id(());

    world.set(entity, A(1));
    assert_eq!(kinds(1), vec![ADD]);

    clear_events();
    assert_eq!(world.set(entity, A(2)), Some(A(1)));
    assert_eq!(kinds(1), vec![REPLACE]);

    clear_events();
    world.get_mut::<A>(entity).expect("present").0 = 3;
    assert!(events().is_empty(), "a &mut T write is unobserved");

    clear_events();
    assert_eq!(world.remove::<A>(entity), Some(A(3)));
    assert_eq!(kinds(1), vec![REMOVE]);

    clear_events();
    assert_eq!(world.remove::<A>(entity), None);
    assert!(events().is_empty(), "removing an absent component fires nothing");
}

#[test]
fn fused_spawn_fires_add_once_per_component() {
    clear_events();
    let mut world = world();
    register_a(&mut world);
    register_b(&mut world);

    let both = world.spawn_id((A(1), B(2)));
    assert_eq!(
        events(),
        vec![
            Event { component: 1, kind: ADD, local: both.local_index(), generation: both.generation() },
            Event { component: 2, kind: ADD, local: both.local_index(), generation: both.generation() },
        ]
    );

    clear_events();
    let one = world.spawn_id((A(3),));
    assert_eq!(kinds(1), vec![ADD]);
    assert_eq!(world.get::<A>(one).as_deref().as_deref(), Some(&A(3)));

    clear_events();
    let empty = world.spawn_id(());
    assert!(events().is_empty(), "an empty bundle fires nothing");
    assert!(world.is_alive(empty));
}

#[test]
fn despawn_fires_remove_once_per_present_component_at_clear() {
    clear_events();
    let mut world = world();
    register_a(&mut world);
    register_b(&mut world);
    let entity = world.spawn_id((A(1), B(2)));

    clear_events();
    assert!(world.despawn(entity));
    assert_eq!(
        events(),
        vec![
            Event { component: 1, kind: REMOVE, local: entity.local_index(), generation: entity.generation() },
            Event { component: 2, kind: REMOVE, local: entity.local_index(), generation: entity.generation() },
        ]
    );

    clear_events();
    let reused = world.spawn_id(());
    assert_eq!(reused.local_index(), entity.local_index());
    assert_ne!(reused.generation(), entity.generation());
    assert!(events().is_empty(), "the slot was already cleared before reuse");
}

#[test]
fn root_set_and_remove_keep_operation_order() {
    clear_events();
    let mut world = world();
    world.register::<B>();
    register_b(&mut world);
    let entities: Vec<Entity> = (0..4).map(|_| world.spawn_id((A(0),))).collect();
    world.set(entities[2], B(99));
    clear_events();

    let selected: Vec<Entity> = {
        let mut q = nagara_ecs::query::<()>();
        let mut query = q.iter::<(Entity, &A)>(&world);
        let selected = query.by_ref().map(|(entity, _)| entity).collect();
        assert!(
            events().is_empty(),
            "read-only iteration does not run a hook"
        );
        selected
    };
    for entity in selected {
        if entity == entities[1] {
            world.set(entity, B(10));
            world.remove::<B>(entity);
        } else {
            world.set(entity, B(entity.local_index() as i32));
        }
    }

    let seen: Vec<(u8, u32)> = events()
        .iter()
        .filter(|event| event.component == 2)
        .map(|event| (event.kind, event.local))
        .collect();
    assert_eq!(
        seen,
        vec![
            (ADD, entities[0].local_index()),
            (ADD, entities[1].local_index()),
            (REMOVE, entities[1].local_index()),
            (REPLACE, entities[2].local_index()),
            (ADD, entities[3].local_index()),
        ],
        "set then remove on the same entity keeps operation order"
    );
}

#[test]
fn root_set_after_query_capture_fires_add_in_entity_order() {
    clear_events();
    let mut world = world();
    world.register::<B>();
    register_b(&mut world);
    let entities: Vec<Entity> = (0..3).map(|_| world.spawn_id((A(0),))).collect();

    let selected: Vec<Entity> = {
        let mut q = nagara_ecs::query::<()>();
        let mut query = q.iter::<(Entity, &A)>(&world);
        let selected = query.by_ref().map(|(entity, _)| entity).collect();
        assert!(events().is_empty(), "read-only capture runs no hook");
        selected
    };
    for entity in selected {
        world.set(entity, B(entity.local_index() as i32));
    }

    assert_eq!(kinds(2), vec![ADD, ADD, ADD]);
    let logged: Vec<u32> = events().iter().map(|event| event.local).collect();
    let expected: Vec<u32> = entities.iter().map(|entity| entity.local_index()).collect();
    assert_eq!(logged, expected);
}

#[test]
fn set_batch_matches_the_per_entity_path() {
    let mut batched = world();
    let mut single = world();
    register_a(&mut batched);
    register_a(&mut single);
    let batch_entities: Vec<Entity> = (0..5).map(|_| batched.spawn_id(())).collect();
    let single_entities: Vec<Entity> = (0..5).map(|_| single.spawn_id(())).collect();

    clear_events();
    batched.set_batch(
        batch_entities
            .iter()
            .enumerate()
            .map(|(index, &entity)| (entity, A(index as i32))),
    );
    let batch_add = events();
    clear_events();
    for (index, &entity) in single_entities.iter().enumerate() {
        single.set(entity, A(index as i32));
    }
    assert_eq!(batch_add, events());

    clear_events();
    batched.set_batch(
        batch_entities
            .iter()
            .map(|&entity| (entity, A(-1))),
    );
    let batch_replace = events();
    clear_events();
    for &entity in &single_entities {
        single.set(entity, A(-1));
    }
    assert_eq!(batch_replace, events());
    assert!(batch_replace.iter().all(|event| event.kind == REPLACE));

    let batch_duplicate_entity = batched.spawn_id(());
    let single_duplicate_entity = single.spawn_id(());
    clear_events();
    batched.set_batch([
        (batch_duplicate_entity, A(7)),
        (batch_duplicate_entity, A(8)),
    ]);
    let batch_duplicate = events();
    clear_events();
    single.set(single_duplicate_entity, A(7));
    single.set(single_duplicate_entity, A(8));
    assert_eq!(batch_duplicate, events());
    assert_eq!(
        batch_duplicate.iter().map(|event| event.kind).collect::<Vec<_>>(),
        vec![ADD, REPLACE]
    );

    clear_events();
    let batch_removed = batched.delete_batch::<A>(batch_entities.iter().copied());
    let batch_remove = events();
    clear_events();
    let single_removed = single.delete_batch::<A>(single_entities.iter().copied());
    assert_eq!(batch_removed, single_removed);
    assert_eq!(batch_remove, events());

    clear_events();
    assert_eq!(batched.despawn_batch(batch_entities.iter().copied()), 5);
    let batch_despawn = events();
    clear_events();
    assert_eq!(single.despawn_batch(single_entities.iter().copied()), 5);
    assert_eq!(batch_despawn, events());
}

#[test]
fn spawn_batch_matches_per_entity_and_fallback_paths() {
    clear_events();
    let mut batched = world();
    let mut single = world();
    register_a(&mut batched);
    register_b(&mut batched);
    register_a(&mut single);
    register_b(&mut single);

    let batch_entities = batched.spawn_batch((0..6).map(|index| (A(index), B(index))));
    let batch_events = events();
    clear_events();
    let single_entities: Vec<Entity> = (0..6).map(|index| single.spawn_id((A(index), B(index)))).collect();
    assert_eq!(batch_events, events(), "fused batch spawn matches per entity");
    assert_eq!(
        batch_entities.iter().map(|entity| entity.local_index()).collect::<Vec<_>>(),
        single_entities.iter().map(|entity| entity.local_index()).collect::<Vec<_>>()
    );

    clear_events();
    let _ = batched.spawn_batch((0..4).map(|index| CustomBundle(index)));
    let batch_fallback = events();
    clear_events();
    for index in 0..4 {
        let _ = single.spawn_id(CustomBundle(index));
    }
    assert_eq!(batch_fallback, events(), "fallback batch spawn matches per entity");
}

#[test]
fn tag_hooks_fire_add_and_remove_but_never_replace() {
    clear_events();
    let mut world = world();
    register_tag_hooks(&mut world);
    let entity = world.spawn_id(());

    assert!(world.set_tag::<HookedTag>(entity));
    assert!(!world.set_tag::<HookedTag>(entity));
    assert_eq!(kinds(3), vec![ADD], "an already-present tag does not replace");
    assert_eq!(world.allocated_page_count(), 0, "a tag owns no data page");

    assert_eq!(world.set(entity, HookedTag), None);
    assert_eq!(kinds(3), vec![ADD], "generic set on a present tag is silent");

    clear_events();
    assert!(world.delete_tag::<HookedTag>(entity));
    assert!(!world.delete_tag::<HookedTag>(entity));
    assert_eq!(kinds(3), vec![REMOVE]);

    clear_events();
    assert!(world.toggle_tag::<HookedTag>(entity));
    assert!(!world.toggle_tag::<HookedTag>(entity));
    assert_eq!(kinds(3), vec![ADD, REMOVE]);
    assert!(
        events().iter().all(|event| event.component != 3 || event.kind != REPLACE),
        "tags never fire on_replace"
    );
    assert_eq!(world.allocated_page_count(), 0);
}

#[test]
fn tag_batch_and_spawn_paths_agree() {
    clear_events();
    let mut world = world();
    register_tag_hooks(&mut world);

    let spawned = world.spawn_id((HookedTag,));
    assert_eq!(kinds(3), vec![ADD]);

    clear_events();
    let batched = world.spawn_batch((0..4).map(|_| (HookedTag,)));
    assert_eq!(kinds(3), vec![ADD, ADD, ADD, ADD]);

    clear_events();
    let present = world.set_batch(batched.iter().copied().map(|entity| (entity, HookedTag)));
    assert!(present.iter().all(Option::is_none));
    assert!(events().is_empty(), "already-present tags are not re-added");
    assert!(world.has::<HookedTag>(spawned));

    clear_events();
    let removed = world.delete_batch::<HookedTag>(batched.iter().copied());
    assert!(removed.iter().all(Option::is_none));
    assert_eq!(kinds(3), vec![REMOVE, REMOVE, REMOVE, REMOVE]);
}

#[test]
fn unhooked_components_tags_and_queries_are_unchanged() {
    clear_events();
    let mut world = world();
    register_a(&mut world);
    world.register_tag::<PlainTag>();
    let entity = world.spawn_id((Plain(1),));

    world.set(entity, Plain(2));
    world.set_tag::<PlainTag>(entity);
    world.delete_tag::<PlainTag>(entity);
    world.remove::<Plain>(entity);
    assert!(events().is_empty(), "unhooked paths fire nothing");

    clear_events();
    let hooked = world.spawn_id((A(1),));
    clear_events();
    let sum: i32 = nagara_ecs::query::<()>().iter::<&A>(&world).map(|a| a.0).sum();
    assert_eq!(sum, 1);
    assert!(events().is_empty(), "a read-only query fires nothing");
    assert!(world.is_alive(hooked));
}

#[test]
fn hooks_are_isolated_per_world() {
    clear_events();
    let mut hooked = world();
    let mut plain = world();
    register_a(&mut hooked);
    let hooked_entity = hooked.spawn_id((A(1),));
    let plain_entity = plain.spawn_id((A(1),));
    hooked.set(hooked_entity, A(2));
    plain.set(plain_entity, A(2));
    hooked.remove::<A>(hooked_entity);
    plain.remove::<A>(plain_entity);

    let logged: Vec<u32> = events().iter().map(|event| event.local).collect();
    assert_eq!(logged, vec![hooked_entity.local_index(); 3]);
    assert!(events().iter().all(|event| event.component == 1));
}

#[test]
fn nested_mutations_from_a_hook_are_recursed() {
    fn add_a_then_set_b(ctx: &mut HookContext<'_>) {
        log(1, ADD, ctx.id());
        ctx.set(B(9));
    }

    clear_events();
    let mut world = world();
    world.register_hooks::<A>(ComponentHooks::new().on_add(add_a_then_set_b));
    register_b(&mut world);
    let entity = world.spawn_id(());

    world.set(entity, A(1));
    assert_eq!(world.get::<B>(entity).as_deref().as_deref(), Some(&B(9)));
    assert_eq!(kinds(1), vec![ADD]);
    assert_eq!(kinds(2), vec![ADD]);
    assert_eq!(
        events().iter().map(|event| event.component).collect::<Vec<_>>(),
        vec![1, 2],
        "the nested hook runs after the one that caused it"
    );
}

#[test]
fn a_panicking_hook_propagates() {
    fn panic_hook(_ctx: &mut HookContext<'_>) {
        panic!("hook boom");
    }

    clear_events();
    let mut world = world();
    world.register_hooks::<PanicComponent>(ComponentHooks::new().on_add(panic_hook));
    let entity = world.spawn_id(());

    let payload = catch_unwind(AssertUnwindSafe(|| world.set(entity, PanicComponent)))
        .expect_err("the hook panic must propagate");
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("<non-string panic payload>");
    assert!(message.contains("hook boom"), "unexpected panic: {message}");
}

#[cfg(debug_assertions)]
#[test]
fn recursive_hooks_hit_the_debug_depth_limit() {
    fn recurse(ctx: &mut HookContext<'_>) {
        ctx.set(Recursive);
    }

    clear_events();
    let mut world = world();
    world.register_hooks::<Recursive>(
        ComponentHooks::new().on_add(recurse).on_replace(recurse),
    );
    let entity = world.spawn_id(());

    let payload = catch_unwind(AssertUnwindSafe(|| world.set(entity, Recursive)))
        .expect_err("unbounded recursion must stop in debug");
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("<non-string panic payload>");
    assert!(
        message.contains("recursion depth exceeded"),
        "unexpected panic: {message}"
    );
}

#[test]
fn registering_hooks_replaces_and_returns_the_component_id() {
    let mut world = world();
    let first = world.register_hooks::<A>(ComponentHooks::new().on_add(add_a));
    let second = world.register_hooks::<A>(ComponentHooks::new().on_remove(remove_a));
    assert_eq!(first, second);
    assert_eq!(second.index(), 0);

    let entity = world.spawn_id(());
    clear_events();
    world.set(entity, A(1));
    assert!(events().is_empty(), "the add hook was replaced away");
    world.remove::<A>(entity);
    assert_eq!(kinds(1), vec![REMOVE]);
}
