use crate::tracking::{ChangeBand, ChangeTick, ChangeWindow, TrackMask};
use crate::registry::StorageKind;
use crate::{Component, ComponentId, Entity, Tag};

use super::World;

fn band_name(band: ChangeBand) -> &'static str {
    match band {
        ChangeBand::Added => "Added",
        ChangeBand::Changed => "Changed",
        ChangeBand::Deleted => "Deleted",
    }
}

impl World {
    /// Opts a declared component type into runtime change tracking.
    ///
    /// Stores `mask` in `T`'s component tracking metadata. Changing the mask
    /// clears the type's retained marks; passing [`TrackMask::EMPTY`] removes
    /// tracking. Call this before the first tracked write.
    ///
    /// # Panics
    ///
    /// Panics when `T` was not declared at build time, or when `T` is a tag
    /// and `mask` contains [`TrackMask::CHANGED`].
    pub fn track<T: Component>(&mut self, mask: TrackMask) -> ComponentId {
        self.debug_assert_query_idle();
        let id = self.register::<T>();
        self.apply_tracking_mask(id, mask);
        id
    }

    /// Opts a declared presence-only tag into runtime change tracking.
    ///
    /// Only [`TrackMask::ADDED`] and [`TrackMask::DELETED`] are meaningful;
    /// `Changed` is rejected because a tag has no value to observe.
    ///
    /// # Panics
    ///
    /// Panics when `mask` contains [`TrackMask::CHANGED`], when `T` was not
    /// declared as a tag at build time, or when `T` is not zero-sized.
    pub fn track_tag<T: Tag>(&mut self, mask: TrackMask) -> ComponentId {
        assert!(
            !mask.contains(TrackMask::CHANGED),
            "track_tag: Changed cannot track tag {} because tags have no value to observe",
            std::any::type_name::<T>()
        );
        let id = self.register_tag::<T>();
        self.apply_tracking_mask(id, mask);
        id
    }

    /// Returns `true` when `T` is registered and has a non-empty tracking mask.
    pub fn is_tracked<T: Component>(&self) -> bool {
        self.component_registry
            .id::<T>()
            .is_some_and(|id| !self.component_registry.meta(id).tracked.is_empty())
    }

    /// The change write counter.
    ///
    /// It advances once at [`World::begin_step`]; writes made during a step
    /// stamp this value. It is a separate counter from [`World::tick`] and
    /// [`Tick`](crate::Tick).
    #[inline]
    pub fn change_tick(&self) -> ChangeTick {
        self.tracking.write_tick()
    }

    /// The last committed change tick.
    ///
    /// [`World::end_step`] commits the write counter here, and
    /// [`World::begin_step`] also commits it idempotently before advancing. A
    /// query outside a step sees changes from the most recently committed step.
    #[inline]
    pub fn visible_change_tick(&self) -> ChangeTick {
        self.tracking.visible_tick()
    }

    /// The ambient change window queries currently observe.
    ///
    /// Outside a scope this is the most recently committed step,
    /// `(visible - 1, visible]`. During a [`Schedule`](crate::Schedule) run,
    /// each system's per-system change scope overrides it.
    #[inline]
    pub fn change_window(&self) -> ChangeWindow {
        if let Some(window) = self.change_scopes.last() {
            return *window;
        }
        let visible = self.visible_change_tick();
        ChangeWindow::new(visible.saturating_sub(1), visible)
    }

    /// Number of older change ticks dropped from the ambient window.
    #[inline]
    pub fn change_gap(&self) -> u64 {
        self.change_window().missed()
    }

    /// Enters an explicit change scope for subsequent queries.
    ///
    /// The window is clamped to the retained ring when it is built. Scopes
    /// nest: an inner scope overrides the outer one until it leaves. Kept
    /// `pub(crate)` because `Schedule` manages per-system scopes internally.
    #[allow(dead_code)]
    pub(crate) fn enter_change_scope(&mut self, from: ChangeTick, to: ChangeTick) {
        self.change_scopes.push(ChangeWindow::new(from, to));
    }

    /// Leaves the innermost change scope.
    ///
    /// # Panics
    ///
    /// Panics when no scope is active.
    #[allow(dead_code)]
    pub(crate) fn leave_change_scope(&mut self) {
        self.change_scopes
            .pop()
            .expect("leave_change_scope without a matching enter_change_scope");
    }

    /// Returns `true` when `T` was added in the ambient window.
    ///
    /// A dead or foreign entity is `false`. An untracked type debug-asserts
    /// and returns `false`; the release path stays empty.
    pub fn has_added<T: Component>(&self, entity: Entity) -> bool {
        self.has_change::<T>(entity, ChangeBand::Added)
    }

    /// Returns `true` when `T` changed in the ambient window.
    ///
    /// A dead or foreign entity is `false`. Tags have no value to observe, so
    /// `Changed<Tag>` is rejected in debug and returns `false` in release; an
    /// untracked type debug-asserts and returns `false`.
    pub fn has_changed<T: Component>(&self, entity: Entity) -> bool {
        self.has_change::<T>(entity, ChangeBand::Changed)
    }

    /// Returns `true` when `T` was removed while the entity stayed alive in
    /// the ambient window.
    ///
    /// Current presence is not required, so a component that was removed and
    /// re-added still reports `true`. A despawn is never a `Deleted` match. A
    /// dead or foreign entity is `false`; an untracked type debug-asserts and
    /// returns `false`.
    pub fn has_deleted<T: Component>(&self, entity: Entity) -> bool {
        self.has_change::<T>(entity, ChangeBand::Deleted)
    }

    fn has_change<T: Component>(&self, entity: Entity, band: ChangeBand) -> bool {
        if !self.is_alive(entity) {
            return false;
        }
        let Some(id) = self.component_registry.id::<T>() else {
            debug_assert!(
                false,
                "{}<{}> requires an opted-in tracked type; call World::track or World::track_tag",
                band_name(band),
                std::any::type_name::<T>()
            );
            return false;
        };
        let meta = *self.component_registry.meta(id);
        if band == ChangeBand::Changed && meta.storage == StorageKind::Tag {
            debug_assert!(
                false,
                "has_changed::<{}> is invalid for a tag: tags have no value to observe",
                std::any::type_name::<T>()
            );
            return false;
        }
        if !meta.tracked.contains(band.mask()) {
            debug_assert!(
                false,
                "{}<{}> requires the type to be tracked with that band",
                band_name(band),
                std::any::type_name::<T>()
            );
            return false;
        }
        if band != ChangeBand::Deleted && !self.has::<T>(entity) {
            return false;
        }
        self.tracking.window_has(
            id,
            entity.local_index() as usize,
            self.change_window(),
            band,
        )
    }

    /// Marks one slot in one change band at the current write tick.
    #[inline]
    pub(super) fn mark_change(&self, id: ComponentId, slot: usize, band: ChangeBand) {
        if !self.tracking.is_active() {
            return;
        }
        if !self.component_registry.meta(id).tracked.contains(band.mask()) {
            return;
        }
        self.tracking.mark(id, slot, band);
    }

    /// Marks one written value: an absent insert marks Added and Changed, a
    /// present replacement marks Changed only.
    #[inline]
    pub(super) fn mark_value_write(&self, id: ComponentId, slot: usize, was_present: bool) {
        if !self.tracking.is_active() {
            return;
        }
        let mask = self.component_registry.meta(id).tracked;
        if !was_present && mask.contains(TrackMask::ADDED) {
            self.tracking.mark(id, slot, ChangeBand::Added);
        }
        if mask.contains(TrackMask::CHANGED) {
            self.tracking.mark(id, slot, ChangeBand::Changed);
        }
    }

    /// Marks every slot of the 64-slot block that owns `slot`.
    ///
    /// This is the `&mut T` policy: one mark covers the whole block.
    #[inline]
    pub(super) fn mark_block_change(&self, id: ComponentId, slot: usize, band: ChangeBand) {
        if !self.tracking.is_active() {
            return;
        }
        if !self.component_registry.meta(id).tracked.contains(band.mask()) {
            return;
        }
        self.tracking.mark_block(id, slot, band);
    }

    /// The tracking mask of a registered type.
    pub(super) fn tracking_mask(&self, id: ComponentId) -> TrackMask {
        self.component_registry.meta(id).tracked
    }

    /// Clears every retained mark for `slot` with exclusive world access.
    #[inline]
    pub(super) fn clear_slot_changes_mut(&mut self, slot: usize) {
        if !self.tracking.is_active_mut() {
            return;
        }
        self.tracking.exclusive().clear_slot(slot);
    }

    fn apply_tracking_mask(&mut self, id: ComponentId, mask: TrackMask) {
        let meta = *self.component_registry.meta(id);
        if meta.storage == StorageKind::Tag {
            assert!(
                !mask.contains(TrackMask::CHANGED),
                "track: Changed cannot track tag {} because tags have no value to observe",
                meta.name
            );
        }
        if meta.tracked == mask {
            return;
        }
        self.component_registry.set_tracked(id, mask);
        self.tracking.set_mask(id, mask);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use crate::registry::StorageKind;
    use crate::tracking::{CHANGE_RETENTION, ChangeBand, ChangeTick};
    use crate::{
        ChangeWindow, Changed, Component, ComponentHooks, ComponentId, Entity, HookContext,
        Query, Tag, TrackMask, World, query,
    };

    #[derive(Debug, PartialEq)]
    struct Position(f32);

    impl Component for Position {}

    #[derive(Debug, PartialEq)]
    struct Velocity(f32);

    impl Component for Velocity {}

    struct Sleeping;

    impl Component for Sleeping {}
    impl Tag for Sleeping {}

    fn world() -> World {
        World::builder()
            .types::<(Position, Velocity)>()
            .tags::<Sleeping>()
            .build()
    }

    fn mask_all() -> TrackMask {
        TrackMask::ADDED | TrackMask::CHANGED | TrackMask::DELETED
    }

    #[test]
    fn metadata_starts_untracked_and_opt_in_stores_the_mask() {
        let mut world = world();
        let entity = world.spawn_id(());
        world.set(entity, Position(1.0));

        let id = world.component_registry.id::<Position>().unwrap();
        assert!(world.component_registry.meta(id).tracked.is_empty());
        assert!(!world.is_tracked::<Position>());
        assert!(!world.is_tracked::<Velocity>());

        let tracked_id = world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);

        assert_eq!(tracked_id, id, "track keeps the registered id");
        let tracked = world.component_registry.meta(id).tracked;
        assert!(tracked.contains(TrackMask::ADDED));
        assert!(tracked.contains(TrackMask::CHANGED));
        assert!(!tracked.contains(TrackMask::DELETED));
        assert!(world.is_tracked::<Position>());
        assert!(!world.is_tracked::<Velocity>());
    }

    #[test]
    #[should_panic(expected = "was not declared at build")]
    fn track_rejects_an_undeclared_type() {
        let mut world = World::builder().types::<Position>().build();
        assert!(world.component_registry.id::<Velocity>().is_none());

        world.track::<Velocity>(TrackMask::CHANGED);
    }

    #[test]
    fn track_with_an_empty_mask_is_untracked() {
        let mut world = world();
        world.track::<Position>(TrackMask::ADDED);
        assert!(world.is_tracked::<Position>());

        world.track::<Position>(TrackMask::EMPTY);

        assert!(!world.is_tracked::<Position>());
        let id = world.component_registry.id::<Position>().unwrap();
        assert!(world.component_registry.meta(id).tracked.is_empty());
    }

    #[test]
    fn track_tag_accepts_added_and_deleted() {
        let mut world = world();
        let id = world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::DELETED);

        assert_eq!(
            world.component_registry.meta(id).storage,
            StorageKind::Tag
        );
        assert!(world.is_tracked::<Sleeping>());
        assert!(
            world
                .component_registry
                .meta(id)
                .tracked
                .contains(TrackMask::DELETED)
        );
    }

    #[test]
    #[should_panic(expected = "Changed cannot track tag")]
    fn track_tag_rejects_changed() {
        let mut world = world();
        world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::CHANGED);
    }

    #[test]
    #[should_panic(expected = "Changed cannot track tag")]
    fn track_rejects_changed_for_a_registered_tag() {
        let mut world = world();
        world.register_tag::<Sleeping>();
        world.track::<Sleeping>(TrackMask::CHANGED);
    }

    #[test]
    fn repeating_the_same_mask_keeps_marks_and_a_new_mask_clears_them() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        world.begin_step();
        let tick = world.change_tick();
        world.mark_change(id, 4, ChangeBand::Changed);
        assert!(world.tracking.is_marked(id, 4, tick, ChangeBand::Changed));

        world.track::<Position>(TrackMask::CHANGED);
        assert!(
            world.tracking.is_marked(id, 4, tick, ChangeBand::Changed),
            "an identical mask is idempotent"
        );

        world.track::<Position>(TrackMask::ADDED);
        assert!(!world.tracking.is_marked(id, 4, tick, ChangeBand::Changed));
    }

    #[test]
    fn change_ticks_commit_at_step_boundaries_and_never_run_ahead() {
        let mut world = world();
        assert_eq!(world.change_tick().get(), 0);
        assert_eq!(world.visible_change_tick().get(), 0);

        world.end_step();
        assert_eq!(world.change_tick().get(), 0);
        assert_eq!(
            world.visible_change_tick().get(),
            0,
            "end_step without a step is a no-op"
        );

        world.begin_step();
        assert_eq!(world.change_tick().get(), 1);
        assert_eq!(
            world.visible_change_tick().get(),
            0,
            "a same-step write must not be visible yet"
        );

        world.end_step();
        assert_eq!(world.visible_change_tick().get(), 1);

        world.end_step();
        assert_eq!(
            world.visible_change_tick().get(),
            1,
            "commit is idempotent"
        );

        world.begin_step();
        assert_eq!(world.change_tick().get(), 2);
        assert_eq!(world.visible_change_tick().get(), 1);

        world.begin_step();
        assert_eq!(
            world.visible_change_tick().get(),
            2,
            "begin_step commits the unended previous step"
        );
        assert_eq!(world.change_tick().get(), 3);
    }

    #[test]
    fn marks_are_stamped_with_the_write_tick_and_masked_after_retention() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);

        world.begin_step();
        let stale = world.change_tick();
        world.mark_change(id, 3, ChangeBand::Changed);
        world.end_step();
        assert!(world.tracking.is_marked(id, 3, stale, ChangeBand::Changed));

        for _ in 0..CHANGE_RETENTION - 1 {
            world.begin_step();
            world.end_step();
        }

        world.begin_step();
        let wrapped = world.change_tick();
        assert_eq!(
            stale.get() % CHANGE_RETENTION as u64,
            wrapped.get() % CHANGE_RETENTION as u64
        );
        world.mark_change(id, 3, ChangeBand::Changed);
        world.end_step();

        assert!(
            !world.tracking.is_marked(id, 3, stale, ChangeBand::Changed),
            "a wrapped tick slot must not expose older marks"
        );
        assert!(world.tracking.is_marked(id, 3, wrapped, ChangeBand::Changed));
    }

    #[test]
    fn block_mark_or_all_sixty_four_bits_for_one_type() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        world.begin_step();
        let tick = world.change_tick();

        world.mark_block_change(id, 0, ChangeBand::Changed);

        assert_eq!(
            world.tracking.block_word(id, 0, tick, ChangeBand::Changed),
            u64::MAX
        );
        for slot in 0..64 {
            assert!(world.tracking.is_marked(id, slot, tick, ChangeBand::Changed));
        }
        assert!(!world.tracking.is_marked(id, 64, tick, ChangeBand::Changed));
    }

    #[test]
    fn despawn_clears_every_retained_mark_for_every_type_and_band() {
        let mut world = world();
        let position_id = world.track::<Position>(mask_all());
        let velocity_id = world.track::<Velocity>(mask_all());
        let entity = world.spawn_id(());
        world.set(entity, Position(1.0));
        world.set(entity, Velocity(2.0));
        let slot = entity.local_index() as usize;

        let mut ticks = Vec::new();
        for _ in 0..CHANGE_RETENTION {
            world.begin_step();
            let tick = world.change_tick();
            ticks.push(tick);
            for band in [ChangeBand::Added, ChangeBand::Changed, ChangeBand::Deleted] {
                world.mark_change(position_id, slot, band);
                world.mark_change(velocity_id, slot, band);
            }
            world.end_step();
        }

        assert!(world.despawn(entity));

        for tick in ticks {
            for band in [ChangeBand::Added, ChangeBand::Changed, ChangeBand::Deleted] {
                assert!(!world.tracking.is_marked(position_id, slot, tick, band));
                assert!(!world.tracking.is_marked(velocity_id, slot, tick, band));
            }
        }
    }

    #[test]
    fn despawn_clears_marks_and_reuse_does_not_inherit_them() {
        let mut world = world();
        let id = world.track::<Position>(mask_all());
        let entity = world.spawn_id((Position(1.0),));
        let slot = entity.local_index() as usize;
        let tick = world.change_tick();
        world.mark_change(id, slot, ChangeBand::Added);
        world.mark_change(id, slot, ChangeBand::Changed);

        assert!(world.despawn(entity));

        assert!(!world.is_alive(entity));
        for band in [ChangeBand::Added, ChangeBand::Changed, ChangeBand::Deleted] {
            assert!(
                !world.tracking.is_marked(id, slot, tick, band),
                "despawn must clear retained marks"
            );
        }

        world.begin_step();
        let reuse_tick = world.change_tick();
        let reused = world.spawn_id((Position(3.0),));
        assert_eq!(reused.local_index(), entity.local_index());
        assert_ne!(reused, entity);
        for band in [ChangeBand::Added, ChangeBand::Changed, ChangeBand::Deleted] {
            assert!(
                !world.tracking.is_marked(id, slot, tick, band),
                "a reused slot must not inherit marks from the previous occupant"
            );
        }
        assert!(
            world
                .tracking
                .is_marked(id, slot, reuse_tick, ChangeBand::Added),
            "the new occupant's spawn marks at the current write tick"
        );
        assert!(
            world
                .tracking
                .is_marked(id, slot, reuse_tick, ChangeBand::Changed),
        );
    }

    #[test]
    fn sets_are_isolated_between_worlds() {
        let mut first = world();
        let mut second = world();
        let first_id = first.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let second_id = second.track::<Position>(TrackMask::DELETED);

        first.begin_step();
        first.end_step();
        let tick = first.change_tick();
        first.mark_change(first_id, 0, ChangeBand::Added);

        assert_eq!(first.change_tick().get(), 1);
        assert_eq!(second.change_tick().get(), 0);
        assert_eq!(second.visible_change_tick().get(), 0);
        assert!(first.tracking.is_marked(first_id, 0, tick, ChangeBand::Added));
        assert!(
            !second
                .tracking
                .is_marked(second_id, 0, tick, ChangeBand::Added),
            "the second world's same component id has an independent ring"
        );
    }

    #[test]
    fn tracking_keeps_segment_allocation_lazy() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::ADDED);
        world.begin_step();
        assert_eq!(world.tracking.allocated_segment_count(id), 0);

        world.mark_change(id, 0, ChangeBand::Added);
        assert_eq!(world.tracking.allocated_segment_count(id), 1);

        world.mark_change(id, 4096, ChangeBand::Added);
        assert_eq!(world.tracking.segment_vec_len(id), 17);
        assert_eq!(world.tracking.allocated_segment_count(id), 2);
    }
    fn is_marked(world: &World, id: ComponentId, entity: Entity, band: ChangeBand) -> bool {
        world.tracking.is_marked(
            id,
            entity.local_index() as usize,
            world.change_tick(),
            band,
        )
    }

    fn slot_marked(world: &World, id: ComponentId, slot: usize, band: ChangeBand) -> bool {
        world
            .tracking
            .is_marked(id, slot, world.change_tick(), band)
    }

    #[test]
    fn set_marks_added_and_changed_on_insert_and_changed_only_on_replace() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let entity = world.spawn_id(());
        world.begin_step();

        assert_eq!(world.set(entity, Position(1.0)), None);
        assert!(slot_marked(&world, id, entity.local_index() as usize, ChangeBand::Added));
        assert!(slot_marked(
            &world,
            id,
            entity.local_index() as usize,
            ChangeBand::Changed
        ));

        world.begin_step();
        assert_eq!(world.set(entity, Position(2.0)), Some(Position(1.0)));
        assert!(!is_marked(&world, id, entity, ChangeBand::Added));
        assert!(is_marked(&world, id, entity, ChangeBand::Changed));
    }

    static HOOK_SAW_MARK: AtomicBool = AtomicBool::new(false);

    fn add_hook_sees_mark(ctx: &mut HookContext<'_>) {
        HOOK_SAW_MARK.store(
            ctx.has_write_mark::<Position>(ChangeBand::Added)
                && ctx.has_write_mark::<Position>(ChangeBand::Changed),
            Ordering::SeqCst,
        );
    }

    #[test]
    fn add_hook_observes_the_change_mark() {
        HOOK_SAW_MARK.store(false, Ordering::SeqCst);
        let mut world = world();
        world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        world.register_hooks::<Position>(ComponentHooks::new().on_add(add_hook_sees_mark));
        let entity = world.spawn_id(());
        world.begin_step();

        world.set(entity, Position(1.0));

        assert!(HOOK_SAW_MARK.load(Ordering::SeqCst));
    }

    #[test]
    fn direct_set_add_and_replace_keep_distinct_tracking_bands() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let entity = world.spawn_id(());
        world.begin_step();

        assert!(world.set(entity, Position(1.0)).is_none());
        assert!(is_marked(&world, id, entity, ChangeBand::Added));
        assert!(is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        assert_eq!(
            world.set(entity, Position(2.0)),
            Some(Position(1.0))
        );
        assert!(!is_marked(&world, id, entity, ChangeBand::Added));
        assert!(is_marked(&world, id, entity, ChangeBand::Changed));
    }

    #[test]
    fn spawn_and_bundle_mark_added_and_changed_components_and_tags() {
        let mut world = world();
        let position = world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let velocity = world.track::<Velocity>(TrackMask::ADDED | TrackMask::CHANGED);
        let sleeping = world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::DELETED);
        world.begin_step();

        let entity = world.spawn_id((Position(1.0), Velocity(2.0), Sleeping));
        for id in [position, velocity] {
            assert!(is_marked(&world, id, entity, ChangeBand::Added));
            assert!(is_marked(&world, id, entity, ChangeBand::Changed));
        }
        assert!(is_marked(&world, sleeping, entity, ChangeBand::Added));
        assert!(!is_marked(&world, sleeping, entity, ChangeBand::Changed));

        let batch = world.spawn_batch([(Position(3.0),), (Position(4.0),)]);
        for entity in batch {
            assert!(is_marked(&world, position, entity, ChangeBand::Added));
            assert!(is_marked(&world, position, entity, ChangeBand::Changed));
        }
    }

    #[test]
    fn remove_marks_deleted_only_when_present_and_alive() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::DELETED);
        let entity = world.spawn_id((Position(1.0),));
        let absent = world.spawn_id(());
        world.begin_step();

        assert_eq!(world.remove::<Position>(entity), Some(Position(1.0)));
        assert!(is_marked(&world, id, entity, ChangeBand::Deleted));

        world.begin_step();
        assert_eq!(world.remove::<Position>(absent), None);
        assert!(!is_marked(&world, id, absent, ChangeBand::Deleted));

        let doomed = world.spawn_id((Position(2.0),));
        world.begin_step();
        let despawn_tick = world.change_tick();
        assert!(world.despawn(doomed));
        assert!(!world.tracking.is_marked(
            id,
            doomed.local_index() as usize,
            despawn_tick,
            ChangeBand::Deleted
        ));
    }

    static HOOK_LOG: Mutex<Vec<(u32, u8)>> = Mutex::new(Vec::new());

    fn log_add(ctx: &mut HookContext<'_>) {
        HOOK_LOG.lock().unwrap().push((ctx.id().local_index(), 0));
    }

    fn log_replace(ctx: &mut HookContext<'_>) {
        HOOK_LOG.lock().unwrap().push((ctx.id().local_index(), 1));
    }

    fn install_order_hooks(world: &mut World) {
        world.register_hooks::<Velocity>(
            ComponentHooks::new()
                .on_add(log_add)
                .on_replace(log_replace),
        );
    }

    #[test]
    fn set_batch_marks_each_item_and_keeps_per_entity_hook_order() {
        let mut batch_world = world();
        batch_world.track::<Velocity>(TrackMask::ADDED | TrackMask::CHANGED);
        install_order_hooks(&mut batch_world);
        let batch_replace = batch_world.spawn_id(());
        let batch_add = batch_world.spawn_id(());
        batch_world.set(batch_replace, Velocity(1.0));

        let mut serial_world = world();
        serial_world.track::<Velocity>(TrackMask::ADDED | TrackMask::CHANGED);
        install_order_hooks(&mut serial_world);
        let serial_replace = serial_world.spawn_id(());
        let serial_add = serial_world.spawn_id(());
        serial_world.set(serial_replace, Velocity(1.0));

        batch_world.begin_step();
        serial_world.begin_step();
        let velocity = batch_world.component_registry.id::<Velocity>().unwrap();

        HOOK_LOG.lock().unwrap().clear();
        batch_world.set_batch([
            (batch_replace, Velocity(10.0)),
            (batch_add, Velocity(20.0)),
        ]);
        let batch_hooks = std::mem::take(&mut *HOOK_LOG.lock().unwrap());

        HOOK_LOG.lock().unwrap().clear();
        serial_world.set(serial_replace, Velocity(10.0));
        serial_world.set(serial_add, Velocity(20.0));
        let serial_hooks = std::mem::take(&mut *HOOK_LOG.lock().unwrap());

        assert_eq!(batch_hooks, serial_hooks);
        assert_eq!(batch_hooks.len(), 2);
        assert!(!is_marked(
            &batch_world,
            velocity,
            batch_replace,
            ChangeBand::Added
        ));
        assert!(is_marked(
            &batch_world,
            velocity,
            batch_replace,
            ChangeBand::Changed
        ));
        assert!(is_marked(
            &batch_world,
            velocity,
            batch_add,
            ChangeBand::Added
        ));
        assert!(is_marked(
            &batch_world,
            velocity,
            batch_add,
            ChangeBand::Changed
        ));
    }

    #[test]
    fn remove_batch_marks_deleted_per_present_item() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::DELETED);
        let present = world.spawn_id((Position(1.0),));
        let absent = world.spawn_id(());
        world.begin_step();

        let removed = world.delete_batch([present, absent]);

        assert_eq!(removed, vec![Some(Position(1.0)), None]);
        assert!(is_marked(&world, id, present, ChangeBand::Deleted));
        assert!(!is_marked(&world, id, absent, ChangeBand::Deleted));
    }

    #[test]
    fn tag_mutations_mark_the_presence_change_once_without_changed() {
        let mut world = world();
        let id = world.track_tag::<Sleeping>(TrackMask::ADDED | TrackMask::DELETED);
        let entity = world.spawn_id(());
        let other = world.spawn_id(());
        world.begin_step();

        assert!(world.set_tag::<Sleeping>(entity));
        assert!(is_marked(&world, id, entity, ChangeBand::Added));
        assert!(!is_marked(&world, id, entity, ChangeBand::Deleted));
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        assert!(!world.set_tag::<Sleeping>(entity));
        assert!(!is_marked(&world, id, entity, ChangeBand::Added));

        assert!(world.delete_tag::<Sleeping>(entity));
        assert!(is_marked(&world, id, entity, ChangeBand::Deleted));
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        assert!(!world.delete_tag::<Sleeping>(entity));
        assert!(!is_marked(&world, id, entity, ChangeBand::Deleted));

        world.begin_step();
        assert!(world.toggle_tag::<Sleeping>(entity));
        assert!(is_marked(&world, id, entity, ChangeBand::Added));

        world.begin_step();
        assert!(!world.toggle_tag::<Sleeping>(entity));
        assert!(is_marked(&world, id, entity, ChangeBand::Deleted));

        world.begin_step();
        world.apply_tag::<Sleeping>(other, true);
        assert!(is_marked(&world, id, other, ChangeBand::Added));

        world.begin_step();
        world.apply_tag::<Sleeping>(other, false);
        assert!(is_marked(&world, id, other, ChangeBand::Deleted));
    }

    #[test]
    fn set_batch_tag_marks_added_only_for_the_absent_tag() {
        let mut world = world();
        let id = world.track_tag::<Sleeping>(TrackMask::ADDED);
        let present = world.spawn_id((Sleeping,));
        let absent = world.spawn_id(());
        world.begin_step();

        let previous = world.set_batch([(present, Sleeping), (absent, Sleeping)]);

        assert!(previous.iter().all(Option::is_none));
        assert!(!is_marked(&world, id, present, ChangeBand::Added));
        assert!(is_marked(&world, id, absent, ChangeBand::Added));
    }

    #[test]
    fn get_mut_marks_the_exact_slot_and_the_untracked_variant_does_not() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        let first = world.spawn_id((Position(1.0),));
        let second = world.spawn_id((Position(2.0),));
        assert_eq!(first.local_index() / 64, second.local_index() / 64);
        world.begin_step();

        world.get_mut::<Position>(first).unwrap().0 = 5.0;
        assert!(is_marked(&world, id, first, ChangeBand::Changed));
        assert!(!is_marked(&world, id, second, ChangeBand::Changed));

        world.begin_step();
        world.get_mut_untracked::<Position>(first).unwrap().0 = 6.0;
        assert!(!is_marked(&world, id, first, ChangeBand::Changed));
        assert_eq!(world.get::<Position>(first).map(|p| p.0), Some(6.0));
    }

    #[test]
    fn exact_root_marking_survives_handle_retirement() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        let first = world.spawn_id((Position(1.0),));
        let second = world.spawn_id((Position(2.0),));
        world.begin_step();

        world.get_mut::<Position>(first).expect("present").0 = 5.0;
        assert!(is_marked(&world, id, first, ChangeBand::Changed));
        assert!(!is_marked(&world, id, second, ChangeBand::Changed));

        world.begin_step();
        world.get_mut_untracked::<Position>(first).expect("present").0 = 7.0;
        assert!(!is_marked(&world, id, first, ChangeBand::Changed));
        assert_eq!(world.get::<Position>(first).map(|p| p.0), Some(7.0));
    }

    #[test]
    fn mutable_queries_mark_the_whole_block_and_read_queries_do_not() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        let entity = world.spawn_id((Position(1.0),));
        let slot = entity.local_index() as usize;
        world.begin_step();

        let mut q = query::<()>();
        for position in q.iter_mut::<&mut Position>(&mut world) {
            position.0 += 1.0;
        }

        let tick = world.change_tick();
        assert_eq!(
            world.tracking.block_word(id, slot, tick, ChangeBand::Changed),
            u64::MAX
        );
        for neighbour in 0..64 {
            assert!(
                world
                    .tracking
                    .is_marked(id, neighbour, tick, ChangeBand::Changed),
                "slot {neighbour} in the same block"
            );
        }
        assert!(!world.tracking.is_marked(id, 64, tick, ChangeBand::Changed));

        world.begin_step();
        let read_tick = world.change_tick();
        let mut seen = 0;
        for _position in q.iter::<&Position>(&world) {
            seen += 1;
        }
        assert_eq!(seen, 1);
        for neighbour in 0..64 {
            assert!(!world.tracking.is_marked(
                id,
                neighbour,
                read_tick,
                ChangeBand::Changed
            ));
        }
    }

    #[test]
    fn block_and_run_iteration_mark_the_visited_block() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        let entity = world.spawn_id((Position(1.0),));
        let slot = entity.local_index() as usize;
        world.begin_step();

        let mut q = query::<()>();
        for mut block in q.blocks_mut::<&mut Position>(&mut world) {
            block.for_each(|position| position.0 += 1.0);
        }
        let tick = world.change_tick();
        assert_eq!(
            world.tracking.block_word(id, slot, tick, ChangeBand::Changed),
            u64::MAX
        );
        assert!(!world.tracking.is_marked(id, 64, tick, ChangeBand::Changed));

        world.begin_step();
        for (_meta, run) in q.dense_mut::<&mut Position>(&mut world) {
            for position in run {
                position.0 += 1.0;
            }
        }
        let run_tick = world.change_tick();
        assert_eq!(
            world.tracking.block_word(id, slot, run_tick, ChangeBand::Changed),
            u64::MAX
        );
    }

    #[test]
    fn tuple_and_option_mutable_queries_mark_each_tracked_term() {
        let mut world = world();
        let position = world.track::<Position>(TrackMask::CHANGED);
        let velocity = world.track::<Velocity>(TrackMask::CHANGED);
        let both = world.spawn_id((Position(1.0), Velocity(2.0)));
        let only_position = world.spawn_id((Position(3.0),));
        let block_slot = both.local_index() as usize;
        assert_eq!(only_position.local_index() / 64, both.local_index() / 64);
        world.begin_step();

        for (position, velocity) in query::<()>().iter_mut::<(&mut Position, Option<&mut Velocity>)>(&mut world) {
            position.0 += 1.0;
            if let Some(velocity) = velocity {
                velocity.0 += 1.0;
            }
        }

        let tick = world.change_tick();
        assert_eq!(
            world.tracking.block_word(position, block_slot, tick, ChangeBand::Changed),
            u64::MAX
        );
        assert_eq!(
            world.tracking.block_word(velocity, block_slot, tick, ChangeBand::Changed),
            u64::MAX,
            "Option<&mut T> marks the block even where T is absent"
        );
    }

    #[test]
    fn unchanged_query_writes_without_a_mark_in_plain_tuple_option_and_run_form() {
        let mut world = world();
        let id = world.track::<Position>(TrackMask::CHANGED);
        let entity = world.spawn_id((Position(1.0),));
        world.begin_step();

        let mut q = query::<()>();
        for position in q.iter_mut::<crate::Unchanged<Position>>(&mut world) {
            position.0 = 2.0;
        }
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        for (_entity, position) in
            q.iter_mut::<(Entity, crate::Unchanged<Position>)>(&mut world)
        {
            position.0 += 1.0;
        }
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        for position in q.iter_mut::<Option<crate::Unchanged<Position>>>(&mut world) {
            if let Some(position) = position {
                position.0 += 1.0;
            }
        }
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));

        world.begin_step();
        for (_meta, run) in q.dense_mut::<crate::Unchanged<Position>>(&mut world) {
            for position in run {
                position.0 += 1.0;
            }
        }
        assert!(!is_marked(&world, id, entity, ChangeBand::Changed));
        assert_eq!(world.get::<Position>(entity).map(|p| p.0), Some(5.0));
    }

    #[test]
    fn direct_operations_mark_only_their_current_write_tick() {
        let mut world = world();
        let id = world.track::<Position>(
            TrackMask::ADDED | TrackMask::CHANGED | TrackMask::DELETED,
        );
        let entity = world.spawn_id(());
        world.begin_step();
        let earlier_tick = world.change_tick();
        assert!(!is_marked(&world, id, entity, ChangeBand::Added));

        world.begin_step();
        world.set(entity, Position(1.0));
        assert!(is_marked(&world, id, entity, ChangeBand::Added));
        assert!(is_marked(&world, id, entity, ChangeBand::Changed));
        assert!(!world.tracking.is_marked(
            id,
            entity.local_index() as usize,
            earlier_tick,
            ChangeBand::Added
        ));

        world.begin_step();
        world.remove::<Position>(entity);
        assert!(is_marked(&world, id, entity, ChangeBand::Deleted));

        world.begin_step();
        let spawned = world.spawn_id((Position(2.0),));
        assert!(is_marked(&world, id, spawned, ChangeBand::Added));
        assert!(is_marked(&world, id, spawned, ChangeBand::Changed));
    }

    #[test]
    fn spawn_and_remove_mark_at_the_current_write_tick() {
        let mut world = world();
        let id = world.track::<Position>(
            TrackMask::ADDED | TrackMask::CHANGED | TrackMask::DELETED,
        );
        let target = world.spawn_id((Position(1.0),));
        world.begin_step();

        let spawned = world.spawn_id((Position(2.0),));
        assert_eq!(
            world.remove::<Position>(target),
            Some(Position(1.0))
        );

        assert!(is_marked(&world, id, spawned, ChangeBand::Added));
        assert!(is_marked(&world, id, spawned, ChangeBand::Changed));
        assert!(is_marked(&world, id, target, ChangeBand::Deleted));
    }

    #[test]
    fn untracked_types_never_allocate_a_tracking_ring() {
        let mut world = world();
        world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let velocity = world.register::<Velocity>();
        let entity = world.spawn_id((Velocity(1.0),));
        world.begin_step();

        world.set(entity, Velocity(2.0));
        world.get_mut::<Velocity>(entity).unwrap().0 = 3.0;
        world.get_mut_untracked::<Velocity>(entity).unwrap().0 = 4.0;
        for _velocity in query::<()>().iter_mut::<&mut Velocity>(&mut world) {}
        world.remove::<Velocity>(entity);

        assert_eq!(world.tracking.allocated_segment_count(velocity), 0);
        assert_eq!(world.tracking.segment_vec_len(velocity), 0);
    }

    #[test]
    fn marks_are_isolated_between_worlds() {
        let mut first = world();
        let mut second = world();
        let first_id = first.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let second_id = second.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
        let first_entity = first.spawn_id(());
        let second_entity = second.spawn_id(());
        first.begin_step();
        second.begin_step();

        first.set(first_entity, Position(1.0));
        let second_tick = second.change_tick();
        assert!(is_marked(
            &first,
            first_id,
            first_entity,
            ChangeBand::Added
        ));
        assert!(!second.tracking.is_marked(
            second_id,
            second_entity.local_index() as usize,
            second_tick,
            ChangeBand::Added
        ));

        second.set(second_entity, Position(2.0));
        assert!(is_marked(
            &second,
            second_id,
            second_entity,
            ChangeBand::Added
        ));
        assert_eq!(
            first.tracking.allocated_segment_count(first_id),
            1,
            "the first world keeps its own ring"
        );
    }

    #[test]
    fn nested_change_scopes_override_and_restore_the_ambient_window() {
        let mut world = world();
        world.track::<Position>(mask_all());
        let entity = world.spawn_id(());

        world.begin_step();
        let first_tick = world.change_tick();
        world.set(entity, Position(1.0));
        world.end_step();

        world.begin_step();
        let second_tick = world.change_tick();
        world.set(entity, Position(2.0));
        world.end_step();

        assert_eq!(world.change_window().from(), second_tick.saturating_sub(1));
        assert_eq!(world.change_window().to(), second_tick);

        world.enter_change_scope(ChangeTick::ZERO, first_tick);
        assert_eq!(world.change_window().from(), ChangeTick::ZERO);
        assert_eq!(world.change_window().to(), first_tick);
        assert!(world.has_changed::<Position>(entity));

        world.enter_change_scope(first_tick, second_tick);
        assert_eq!(world.change_window().from(), first_tick);
        assert_eq!(world.change_window().to(), second_tick);

        world.leave_change_scope();
        assert_eq!(world.change_window().to(), first_tick);
        world.leave_change_scope();
        assert_eq!(world.change_window().to(), second_tick);
        assert_eq!(world.change_window().from(), second_tick.saturating_sub(1));
    }

    #[test]
    fn an_empty_scope_hides_marks_and_restores_after_leave() {
        let mut world = world();
        world.track::<Position>(mask_all());
        let entity = world.spawn_id(());

        world.begin_step();
        world.set(entity, Position(1.0));
        world.end_step();
        assert!(world.has_added::<Position>(entity));

        world.enter_change_scope(ChangeTick::ZERO, ChangeTick::ZERO);
        assert!(world.change_window().is_empty());
        assert!(!world.has_added::<Position>(entity));
        assert!(!world.has_changed::<Position>(entity));
        assert!(!world.has_deleted::<Position>(entity));

        world.leave_change_scope();
        assert!(world.has_added::<Position>(entity));
    }

    #[test]
    fn query_state_rebuilds_after_a_manual_scope_change() {
        let mut world = world();
        world.track::<Position>(mask_all());
        let entity = world.spawn_id(());

        world.begin_step();
        let first_tick = world.change_tick();
        world.set(entity, Position(1.0));
        world.end_step();

        world.begin_step();
        let second_tick = world.change_tick();
        world.set(entity, Position(2.0));
        world.end_step();

        let mut q: Query<Changed<Position>> = query();
        assert_eq!(q.iter::<Entity>(&world).count(), 1);

        world.enter_change_scope(ChangeTick::ZERO, first_tick);
        assert_eq!(q.iter::<Entity>(&world).count(), 1);

        world.enter_change_scope(ChangeTick::ZERO, ChangeTick::ZERO);
        assert_eq!(q.iter::<Entity>(&world).count(), 0);

        world.leave_change_scope();
        world.leave_change_scope();
        assert_eq!(q.iter::<Entity>(&world).count(), 1);
        assert_eq!(world.change_window().to(), second_tick);
    }

    #[test]
    fn an_overflowing_scope_clamps_to_retention_and_reports_the_gap() {
        let mut world = world();
        world.track::<Position>(mask_all());
        for _ in 0..CHANGE_RETENTION + 4 {
            world.begin_step();
            world.end_step();
        }

        let visible = world.visible_change_tick();
        assert_eq!(visible.get(), (CHANGE_RETENTION + 4) as u64);

        world.enter_change_scope(ChangeTick::ZERO, visible);
        let window = world.change_window();
        assert_eq!(window.to(), visible);
        assert_eq!(
            window.from().get(),
            visible.get() - CHANGE_RETENTION as u64
        );
        assert_eq!(
            window.missed(),
            visible.get() - CHANGE_RETENTION as u64
        );
        assert_eq!(world.change_gap(), window.missed());

        let explicit = ChangeWindow::new(ChangeTick::ZERO, visible);
        assert_eq!(explicit, window);
    }

    #[test]
    fn a_change_window_covering_exactly_retention_has_no_gap() {
        let visible = ChangeTick::ZERO;
        let window = ChangeWindow::new(visible, visible);
        assert!(window.is_empty());
        assert_eq!(window.missed(), 0);
    }
}
