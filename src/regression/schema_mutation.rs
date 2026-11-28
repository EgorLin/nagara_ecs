use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use nagara_ecs::{Component, ComponentHooks, HookContext, Tag, TrackMask, World, query};

static DEFAULTS: AtomicUsize = AtomicUsize::new(0);
static ADDS: AtomicUsize = AtomicUsize::new(0);
static REPLACES: AtomicUsize = AtomicUsize::new(0);
static REMOVES: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, PartialEq)]
struct Value(i32);
impl Component for Value {}
impl Default for Value {
    fn default() -> Self {
        DEFAULTS.fetch_add(1, Ordering::SeqCst);
        Value(42)
    }
}

#[derive(Debug, PartialEq)]
struct Other(i32);
impl Component for Other {}

struct Selected;
impl Component for Selected {}
impl Tag for Selected {}

fn world() -> World {
    World::builder().types::<(Other, Value)>().tags::<Selected>().build()
}

struct FailingDefault;
impl Component for FailingDefault {}
impl Default for FailingDefault {
    fn default() -> Self {
        panic!("default failed");
    }
}

struct DropValue {
    drops: Arc<AtomicUsize>,
    panic: Arc<AtomicBool>,
}
impl Component for DropValue {}
impl Drop for DropValue {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panic.swap(false, Ordering::SeqCst), "drop failed");
    }
}

#[test]
fn spawn_set_delete_and_despawn_form_one_entity_centric_path() {
    let mut world = world();
    let id;
    {
        let mut entity = world.spawn(());
        id = entity.id();
        entity.set(Value(1)).set(Other(2)).set(Selected);
        assert!(entity.has::<Value>());
        assert!(entity.has::<Selected>());
        assert_eq!(entity.read::<Value>(), &Value(1));
        entity.write_untracked::<Value>().0 += 10;
        entity.set(Value(20));
        assert_eq!(entity.read::<Value>(), &Value(20));
        assert!(entity.delete::<Value>());
        assert!(!entity.delete::<Value>());
        assert!(entity.delete::<Selected>());
        assert!(!entity.delete::<Selected>());
        assert_eq!(entity.read::<Other>(), &Other(2));
        assert!(entity.despawn());
    }
    assert!(!world.is_alive(id));
    let reused = world.spawn((Value(9),));
    assert_eq!(reused.id().local_index(), id.local_index());
    assert_ne!(reused.id(), id);
    assert!(!reused.has::<Other>());
}

#[test]
fn add_defaults_only_when_absent_preserves_values_and_tracks_mutable_access() {
    DEFAULTS.store(0, Ordering::SeqCst);
    ADDS.store(0, Ordering::SeqCst);
    REPLACES.store(0, Ordering::SeqCst);
    REMOVES.store(0, Ordering::SeqCst);
    fn on_add(_ctx: &mut HookContext<'_>) {
        ADDS.fetch_add(1, Ordering::SeqCst);
    }
    fn on_replace(_ctx: &mut HookContext<'_>) {
        REPLACES.fetch_add(1, Ordering::SeqCst);
    }
    fn on_remove(_ctx: &mut HookContext<'_>) {
        REMOVES.fetch_add(1, Ordering::SeqCst);
    }
    let mut world = world();
    world.track::<Value>(TrackMask::ADDED | TrackMask::CHANGED | TrackMask::DELETED);
    world.register_hooks::<Value>(
        ComponentHooks::new().on_add(on_add).on_replace(on_replace).on_remove(on_remove),
    );
    world.begin_step();
    let id;
    {
        let mut entity = world.spawn(());
        id = entity.id();
        assert_eq!(entity.add::<Value>(), &Value(42));
        entity.add::<Value>().0 = 90;
        assert_eq!(entity.add::<Value>(), &Value(90));
        assert_eq!(DEFAULTS.load(Ordering::SeqCst), 1);
        assert_eq!(ADDS.load(Ordering::SeqCst), 1);
        assert_eq!(REPLACES.load(Ordering::SeqCst), 0);
    }
    world.end_step();
    assert!(world.has_added::<Value>(id));
    assert!(world.has_changed::<Value>(id));
    world.begin_step();
    {
        let mut entity = world.entity_mut(id).unwrap();
        assert_eq!(entity.add::<Value>(), &Value(90));
    }
    world.end_step();
    assert!(world.has_changed::<Value>(id));
    assert!(!world.has_added::<Value>(id));
    world.begin_step();
    {
        let mut entity = world.entity_mut(id).unwrap();
        entity.set(Value(100));
        assert!(entity.delete::<Value>());
    }
    world.end_step();
    assert_eq!(REPLACES.load(Ordering::SeqCst), 1);
    assert_eq!(REMOVES.load(Ordering::SeqCst), 1);
    assert!(world.has_deleted::<Value>(id));
}

#[test]
fn non_default_components_can_be_spawned_set_read_and_deleted() {
    let mut world = world();
    let mut entity = world.spawn((Other(3),));
    entity.set(Other(4));
    assert_eq!(entity.read::<Other>(), &Other(4));
    assert!(entity.delete::<Other>());
}

#[test]
fn a_hook_destroying_and_reusing_the_target_cannot_redirect_root_access() {
    fn recycle(ctx: &mut HookContext<'_>) {
        let old = ctx.id();
        assert!(ctx.despawn());
        let replacement = ctx.spawn_id((Other(999),));
        assert_eq!(replacement.local_index(), old.local_index());
        assert_ne!(replacement, old);
        assert_eq!(ctx.id(), old);
        assert!(!ctx.is_alive());
        assert!(!ctx.has::<Other>());
        assert!(!ctx.despawn());
    }
    let mut world = world();
    let id = world.spawn_id(());
    world.register_hooks::<Value>(ComponentHooks::new().on_add(recycle));
    let mut entity = world.entity_mut(id).unwrap();
    entity.set(Value(1));
    assert!(!entity.has::<Other>());
    assert!(!entity.delete::<Other>());
    assert!(catch_unwind(AssertUnwindSafe(|| {
        entity.write_untracked::<Other>().0 = 0;
    })).is_err());
    assert!(!entity.despawn());
    drop(entity);
    assert_eq!(query::<()>().iter::<&Other>(&world).next().unwrap(), &Other(999));
}

#[test]
fn missing_payload_panics_without_tracking_or_implicit_add() {
    let mut world = world();
    world.track::<Value>(TrackMask::CHANGED);
    world.begin_step();
    let id = world.spawn(()).id();
    assert!(catch_unwind(AssertUnwindSafe(|| {
        world.entity_mut(id).unwrap().write::<Value>();
    })).is_err());
    world.end_step();
    assert!(!world.has::<Value>(id));
    assert!(!world.has_changed::<Value>(id));
}

#[test]
fn panicking_default_leaves_the_entity_and_existing_payload_unchanged() {
    let mut world = World::builder().types::<(FailingDefault, DropValue, Other)>().build();
    let mut entity = world.spawn((Other(9),));
    assert!(catch_unwind(AssertUnwindSafe(|| {
        entity.add::<FailingDefault>();
    })).is_err());
    assert!(!entity.has::<FailingDefault>());
    assert_eq!(entity.read::<Other>(), &Other(9));
    assert!(entity.despawn());
}

#[test]
fn delete_removes_presence_before_a_drop_panic_and_never_double_drops() {
    let drops = Arc::new(AtomicUsize::new(0));
    let panic = Arc::new(AtomicBool::new(true));
    let mut world = World::builder().types::<(FailingDefault, DropValue, Other)>().build();
    let mut entity = world.spawn((
        DropValue { drops: drops.clone(), panic: panic.clone() },
        Other(9),
    ));
    assert!(catch_unwind(AssertUnwindSafe(|| entity.delete::<DropValue>())).is_err());
    assert!(!entity.has::<DropValue>());
    assert!(!entity.delete::<DropValue>());
    assert_eq!(entity.read::<Other>(), &Other(9));
    entity.set(DropValue { drops: drops.clone(), panic });
    assert!(entity.despawn());
    drop(entity);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
    drop(world);
    assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn spawn_rejects_an_identity_destroyed_by_its_add_hook() {
    fn kill(ctx: &mut HookContext<'_>) {
        ctx.despawn();
    }
    let mut world = world();
    world.register_hooks::<Value>(ComponentHooks::new().on_add(kill));
    assert!(catch_unwind(AssertUnwindSafe(|| {
        world.spawn((Value(1),));
    })).is_err());
    assert_eq!(world.len(), 0);
}

#[test]
fn tag_and_payload_deletion_preserve_tracking_and_noop_revisions() {
    let mut world = world();
    world.track::<Other>(TrackMask::DELETED);
    world.track_tag::<Selected>(TrackMask::ADDED | TrackMask::DELETED);
    let id = world.spawn((Other(9),)).id();
    world.begin_step();
    {
        let mut entity = world.entity_mut(id).unwrap();
        entity.set(Selected);
        assert!(entity.has::<Selected>());
    }
    world.end_step();
    assert!(world.has_added::<Selected>(id));
    world.begin_step();
    {
        let mut entity = world.entity_mut(id).unwrap();
        assert!(entity.delete::<Selected>());
        assert!(entity.delete::<Other>());
    }
    world.end_step();
    assert!(world.has_deleted::<Selected>(id));
    assert!(world.has_deleted::<Other>(id));
    let before = world.structural_revision();
    {
        let mut entity = world.entity_mut(id).unwrap();
        assert!(!entity.delete::<Selected>());
        assert!(!entity.delete::<Other>());
    }
    assert_eq!(world.structural_revision(), before);
}

#[test]
#[should_panic(expected = "cannot hold multiple EntityMut")]
fn entities_rejects_holding_two_entity_mut_handles_at_once() {
    let mut world = world();
    world.spawn_id((Value(1),));
    world.spawn_id((Value(2),));
    let mut q = query::<()>();
    let mut it = q.entities(&mut world);
    let _first = it.next().unwrap();
    let _second = it.next();
}
