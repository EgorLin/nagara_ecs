    use super::super::World;
    use crate::{
        ClusterId, Component, Entity, EntityIndexExhausted, EntityType, EntityTypeId, WorldConfig,
    };

    #[derive(Debug, PartialEq)]
    struct Position(f32);

    #[derive(Debug, PartialEq)]
    struct Velocity(f32);

    impl Component for Position {}
    impl Component for Velocity {}

    fn world() -> World {
        World::builder().types::<(Position, Velocity)>().build()
    }

    fn world_with(entity_capacity: usize) -> World {
        World::builder()
            .config(WorldConfig {
                entity_capacity,
                base_clusters: 1,
            })
            .types::<(Position, Velocity)>()
            .build()
    }

    struct ReusedType;
    impl EntityType for ReusedType {
        const ID: u8 = 1;
    }

    #[test]
    fn spawn_creates_alive_distinct_entities() {
        let mut w = world();
        let a = w.spawn_id(());
        let b = w.spawn_id(());
        assert_ne!(a, b);
        assert!(w.is_alive(a));
        assert!(w.is_alive(b));
    }

    #[test]
    fn len_and_capacity_track_live_and_allocated_slots() {
        let mut w = world();
        assert_eq!(w.len(), 0);
        assert!(w.is_empty());
        assert_eq!(w.capacity(), 0);
        assert_eq!(w.allocated_chunk_count(), 0);
        assert_eq!(w.assigned_slot_count(), 0);
        assert_eq!(w.retired_slot_count(), 0);
        assert_eq!(w.free_slot_count(), 0);
        assert_eq!(w.unassigned_slot_count(), 0);

        let a = w.spawn_id(());
        let b = w.spawn_id(());
        assert_eq!(w.len(), 2);
        assert_eq!(w.allocated_chunk_count(), 1);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.assigned_slot_count(), 256);
        assert_eq!(w.retired_slot_count(), 0);
        assert_eq!(w.free_slot_count(), 254);
        assert_eq!(w.unassigned_slot_count(), 4096 - 256);
        assert!(!w.is_empty());
        assert_eq!(
            w.len() + w.free_slot_count() + w.retired_slot_count(),
            w.assigned_slot_count()
        );

        assert!(w.despawn(a));
        assert_eq!(w.len(), 1);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.assigned_slot_count(), 256);
        assert_eq!(w.retired_slot_count(), 0);
        assert_eq!(w.free_slot_count(), 255);
        assert_eq!(
            w.len() + w.free_slot_count() + w.retired_slot_count(),
            w.assigned_slot_count()
        );
        assert!(w.assigned_slot_count() <= w.capacity());

        assert!(!w.despawn(a)); // stale: no change
        assert_eq!(w.len(), 1);

        let c = w.spawn_id(());
        assert_eq!(c.local_index(), a.local_index());
        assert_eq!(w.len(), 2);
        assert_eq!(w.assigned_slot_count(), 256);
        assert_eq!(w.free_slot_count(), 254);

        let d = w.spawn_id(());
        assert_eq!(w.len(), 3);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.assigned_slot_count(), 256);
        assert!(w.is_alive(b));
        assert!(w.is_alive(d));

        assert!(w.despawn(b));
        assert!(w.despawn(c));
        assert!(w.despawn(d));
        assert_eq!(w.len(), 0);
        assert!(w.is_empty());
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.retired_slot_count(), 0);
        assert_eq!(w.free_slot_count(), 256);
    }

    #[test]
    fn reuse_bumps_generation_and_kills_the_old_handle() {
        let mut w = world();
        let a = w.spawn_id(());
        assert!(w.despawn(a));
        assert!(!w.is_alive(a));

        let b = w.spawn_id(());
        assert_eq!(b.local_index(), a.local_index());
        assert_ne!(b.generation(), a.generation());
        assert!(w.is_alive(b));
        assert!(!w.is_alive(a));
    }

    #[test]
    fn a_slot_at_max_generation_is_retired() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set_generation(e, u32::MAX);
        let handle = Entity::new(w.id(), e.local_index(), u32::MAX);

        assert!(w.is_alive(handle));
        assert!(w.despawn(handle));

        assert!(!w.is_alive(handle));
        assert_eq!(w.resolve(handle), None);
        assert!(!w.allocator().is_free_slot(&w.entity_dir, e.local_index()));
        assert_eq!(w.len(), 0);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 255);

        for _ in 0..4 {
            assert_ne!(w.spawn_id(()).local_index(), e.local_index());
        }

        assert_eq!(w.len(), 4);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 251);
    }

    #[test]
    fn stale_and_out_of_range_handles_are_rejected() {
        let mut w = world();
        let a = w.spawn_id(());
        assert!(w.despawn(a));
        assert!(!w.despawn(a));
        assert!(!w.is_alive(Entity::new(w.id(), 999, 0)));
        assert!(!w.despawn(Entity::new(w.id(), 999, 0)));
    }

    #[test]
    fn entities_carry_the_world_id() {
        let mut w = world();
        let e = w.spawn_id(());
        assert_eq!(e.world_id(), w.id());
        assert_eq!(e.local_index(), 0);
    }

    #[test]
    fn resolve_rejects_stale_and_out_of_range_handles() {
        let mut w = world();
        let e = w.spawn_id(());

        assert_eq!(w.resolve(e), Some(e));
        assert!(w.despawn(e));
        assert_eq!(w.resolve(e), None);
        assert_eq!(w.resolve(Entity::new(w.id(), 999, 0)), None);
    }

    #[test]
    fn slot_at_max_generation_is_reused_once_then_retired() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set_generation(e, u32::MAX - 1);
        let near_max = Entity::new(w.id(), e.local_index(), u32::MAX - 1);

        assert!(w.is_alive(near_max));
        assert!(w.despawn(near_max));
        // MAX-1 -> MAX is still a valid generation, so the slot is recycled once.
        assert!(w.allocator().is_free_slot(&w.entity_dir, near_max.local_index()));

        let max = w.spawn_id(());
        assert_eq!(max.local_index(), near_max.local_index());
        assert_eq!(max.generation(), u32::MAX);
        assert!(w.is_alive(max));

        // Destroying the MAX-generation handle retires the slot for good.
        assert!(w.despawn(max));
        assert!(!w.is_alive(max));
        assert!(!w.allocator().is_free_slot(&w.entity_dir, max.local_index()));

        for _ in 0..8 {
            assert_ne!(w.spawn_id(()).local_index(), max.local_index());
        }
        assert_eq!(w.len(), 8);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 247);
    }

    #[test]
    fn try_spawn_empty_fails_with_a_retired_slot_below_capacity() {
        let mut w = world_with(4096);
        let entities: Vec<_> = (0..4096).map(|_| w.spawn_id(())).collect();

        let last = entities[4095];
        w.set_generation(last, u32::MAX);
        let retired = Entity::new(w.id(), last.local_index(), u32::MAX);
        assert!(w.despawn(retired));

        assert_eq!(w.len(), 4095);
        assert_eq!(w.capacity(), 4096);
        assert_eq!(w.assigned_slot_count(), 4096);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 0);
        assert_eq!(w.try_spawn_id(()), Err(EntityIndexExhausted));

        assert_eq!(w.len(), 4095);
        assert_eq!(
            w.len() + w.free_slot_count() + w.retired_slot_count(),
            w.assigned_slot_count()
        );
    }

    #[test]
    fn retired_slots_survive_segment_reassignment() {
        let mut w = world_with(4096);
        let entity_type = w.register_entity_type::<ReusedType>();
        let entities: Vec<_> = (0..256)
            .map(|_| w.spawn_id_in_type(ClusterId::DEFAULT, entity_type, ()))
            .collect();

        let last = entities[255];
        w.set_generation(last, u32::MAX);
        let retired = Entity::new(w.id(), last.local_index(), u32::MAX);
        assert!(w.despawn(retired));
        for &entity in &entities[..255] {
            assert!(w.despawn(entity));
        }

        assert_eq!(w.len(), 0);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 255);

        let reused = w.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
        assert_eq!(reused.local_index(), 0);
        assert_eq!(w.retired_slot_count(), 1);
        assert_eq!(w.free_slot_count(), 254);
        assert_eq!(
            w.len() + w.free_slot_count() + w.retired_slot_count(),
            w.assigned_slot_count()
        );

        for _ in 0..254 {
            w.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
        }
        let next_segment = w.spawn_id_in_type(ClusterId::DEFAULT, EntityTypeId::DEFAULT, ());
        assert_eq!(next_segment.local_index(), 256);
        assert_eq!(w.assigned_slot_count(), 512);
        assert_eq!(w.retired_slot_count(), 1);
    }

    #[test]
    fn segment_ref_exposes_alive_words_and_generations() {
        let mut w = world();
        let a = w.spawn_id(());
        let b = w.spawn_id(());

        let segment = w.entity_dir.segment_ref(0, 0).expect("segment 0 is assigned");
        assert_eq!(segment.alive_word(0), 0b11);
        assert_eq!(segment.generation_at(0), 0);
        assert_eq!(segment.generation_at(1), 0);
        assert_eq!(segment.generations().len(), 256);

        assert!(w.entity_dir.segment_ref(0, 1).is_none());
        assert!(w.entity_dir.segment_ref(1, 0).is_none());

        assert!(w.despawn(a));
        let segment = w.entity_dir.segment_ref(0, 0).expect("segment 0 is assigned");
        assert_eq!(segment.alive_word(0), 0b10);
        assert_eq!(segment.generation_at(0), 1);
        assert!(w.is_alive(b));
    }

    #[test]
    fn chunk_alive_not_empty_tracks_block_transitions() {
        let mut w = world();
        assert_eq!(w.entity_dir.chunk_alive_not_empty(0), 0);

        let first = w.spawn_id(());
        assert_eq!(w.entity_dir.chunk_alive_not_empty(0), 1);
        assert!(w.despawn(first));
        assert_eq!(w.entity_dir.chunk_alive_not_empty(0), 0);

        let entities: Vec<_> = (0..4096).map(|_| w.spawn_id(())).collect();
        assert_eq!(w.entity_dir.chunk_alive_not_empty(0), u64::MAX);

        for &entity in &entities[..64] {
            assert!(w.despawn(entity));
        }
        let summary = w.entity_dir.chunk_alive_not_empty(0);
        assert_eq!(summary, u64::MAX & !1);
        assert_ne!(summary & (1u64 << 1), 0);
        assert_ne!(summary & (1u64 << 63), 0);

        for &entity in &entities[64..] {
            assert!(w.despawn(entity));
        }
        assert_eq!(w.entity_dir.chunk_alive_not_empty(0), 0);
        assert_eq!(w.entity_dir.chunk_alive_not_empty(1), 0);

        let reused = w.spawn_id(());
        assert!(w.is_alive(reused));
        let summary = w.entity_dir.chunk_alive_not_empty(0);
        assert_ne!(summary, 0, "a recycled segment must mark its block alive");
        assert_eq!(summary.count_ones(), 1);
    }

    #[test]
    fn random_structural_ops_match_a_brute_force_model() {
        let mut w = world();
        // Model rows: entity plus the component values it should own.
        let mut model: Vec<(Entity, Option<f32>, Option<f32>)> = Vec::new();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;

        for step in 0..500usize {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = state;

            match r % 6 {
                0 | 1 => {
                    let e = w.spawn_id(());
                    assert!(w.is_alive(e));
                    model.push((e, None, None));
                }
                2 => {
                    if !model.is_empty() {
                        let i = ((r >> 8) as usize) % model.len();
                        let (e, _, _) = model.swap_remove(i);
                        assert!(w.despawn(e), "a model-live entity must destroy");
                        assert!(!w.is_alive(e));
                    }
                }
                3 => {
                    if !model.is_empty() {
                        let i = ((r >> 16) as usize) % model.len();
                        let e = model[i].0;
                        let value = (r % 101) as f32;
                        let replaced = w.set(e, Position(value)).map(|p| p.0);
                        assert_eq!(replaced, model[i].1);
                        model[i].1 = Some(value);
                    }
                }
                4 => {
                    if !model.is_empty() {
                        let i = ((r >> 24) as usize) % model.len();
                        let e = model[i].0;
                        let value = (r % 97) as f32;
                        let replaced = w.set(e, Velocity(value)).map(|v| v.0);
                        assert_eq!(replaced, model[i].2);
                        model[i].2 = Some(value);
                    }
                }
                _ => {
                    if !model.is_empty() {
                        let i = ((r >> 32) as usize) % model.len();
                        let e = model[i].0;
                        let removed = w.remove::<Position>(e).map(|p| p.0);
                        assert_eq!(removed, model[i].1);
                        model[i].1 = None;
                    }
                }
            }

            // Force some slots to the retire boundary so conservation includes
            // retired slots, not just live and free ones.
            if step % 37 == 0 && !model.is_empty() {
                let i = ((r >> 40) as usize) % model.len();
                let old = model[i].0;
                w.set_generation(old, u32::MAX);
                model[i].0 = Entity::new(w.id(), old.local_index(), u32::MAX);
            }

            assert_eq!(w.len(), model.len(), "len drifted at step {step}");

            // No slot is lost or double-counted.
            assert_eq!(
                w.len() + w.free_slot_count() + w.retired_slot_count(),
                w.assigned_slot_count(),
                "live + free + retired != assigned at step {step}"
            );
            assert!(
                w.assigned_slot_count() <= w.capacity(),
                "assigned exceeds capacity at step {step}"
            );

            let free_slots = w.allocator().free_slot_indices(&w.entity_dir);
            assert_eq!(
                free_slots.len(),
                w.free_slot_count(),
                "enumerated free slots disagree with the counter at step {step}"
            );
            for &slot in &free_slots {
                assert!((slot as usize) < w.capacity());
                assert!(w.allocator().is_free_slot(&w.entity_dir, slot));
            }
            for (e, _, _) in &model {
                assert!(w.is_alive(*e), "live model entity died at step {step}");
            }

            let mut expected: Vec<(Entity, f32, f32)> = model
                .iter()
                .filter_map(|(e, p, v)| match (p, v) {
                    (Some(p), Some(v)) => Some((*e, *p, *v)),
                    _ => None,
                })
                .collect();
            expected.sort_by_key(|(e, _, _)| e.local_index());
            let mut q = crate::query::<()>();
            let actual: Vec<(Entity, f32, f32)> = q
                .iter::<(Entity, &Position, &Velocity)>(&w)
                .map(|(e, p, v)| (e, p.0, v.0))
                .collect();
            assert_eq!(actual, expected, "tuple query mismatch at step {step}");

            let mut visited: Vec<(Entity, f32, f32)> = Vec::new();
            for (e, p, v) in q.iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w) {
                visited.push((e, p.0, v.0));
                p.0 += 1.0;
                v.0 += 1.0;
            }
            assert_eq!(visited, expected, "mutable tuple query mismatch at step {step}");
            for row in model.iter_mut() {
                if let (Some(p), Some(v)) = (row.1.as_mut(), row.2.as_mut()) {
                    *p += 1.0;
                    *v += 1.0;
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "present-component mask missing component id")]
    fn despawn_debug_asserts_the_present_mask_is_a_superset() {
        let mut w = world();
        let entity = w.spawn_id(());
        w.set(entity, Position(1.0));
        let id = w
            .component_registry
            .id::<Position>()
            .expect("Position is registered")
            .index();
        w.allocator_mut()
            .clear_present_component(entity.local_index() as usize, id);

        w.despawn(entity);
    }

    #[test]
    fn present_mask_grows_words_and_keeps_segments_separate() {
        let mut w = world();
        let mut last = w.spawn_id(());
        for _ in 0..256 {
            last = w.spawn_id(());
        }
        assert_eq!(last.local_index(), 256);

        w.allocator_mut().ensure_present_mask_capacity(64);
        w.allocator_mut().set_present_component(0, 0);
        w.allocator_mut().set_present_component(0, 63);
        w.allocator_mut().set_present_component(256, 0);
        w.allocator_mut().ensure_present_mask_capacity(65);
        w.allocator_mut().set_present_component(0, 64);

        assert_eq!(w.allocator().mask_words(), 2);
        let first: Vec<u64> = w.allocator().present_mask_words_for(0).collect();
        let second: Vec<u64> = w.allocator().present_mask_words_for(256).collect();
        assert_eq!(first, vec![(1u64 << 0) | (1u64 << 63), 1]);
        assert_eq!(second, vec![1, 0]);
    }

    fn wide_builder() -> crate::WorldBuilder {
        struct Padding<const INDEX: usize>;
        impl<const INDEX: usize> Component for Padding<INDEX> {}

        macro_rules! declare_padding {
            ($builder:expr; $($index:literal),+) => {
                $builder$(.types::<Padding<$index>>())+
            };
        }

        declare_padding!(World::builder();
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
            16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
            32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
            48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63
        )
    }

    #[test]
    fn filtered_batch_despawn_prunes_a_wide_block_without_touching_its_neighbor() {
        let mut w = wide_builder().types::<(Position, Velocity)>().build();
        let targets = w.spawn_batch((0..64).map(|_| (Position(1.0), Velocity(1.0))));
        let neighbor = w.spawn_id((Position(2.0),));
        let id = w.component_registry.id::<Position>().unwrap().index();
        assert_eq!(neighbor.local_index(), 64);

        assert_eq!(crate::query::<crate::With<Velocity>>().despawn_batch(&mut w), 64);
        assert!(targets.into_iter().all(|id| !w.is_alive(id)));
        assert!(!w.allocator().present_mask_bit(0, id));
        assert!(w.allocator().present_mask_bit(64, id));
        assert_eq!(w.get::<Position>(neighbor), Some(&Position(2.0)));
    }

    #[test]
    fn wide_despawn_prunes_only_empty_blocks_and_reinsertion_restores_the_bit() {
        let mut w = wide_builder().types::<Position>().build();
        let slots: Vec<_> = (0..257).map(|_| w.spawn_id(())).collect();
        let id = w.component_registry.id::<Position>().unwrap().index();
        assert_eq!(id, 64);
        let inserted = w.set_batch(
            [0, 2, 64, 256].map(|index| (slots[index], Position(index as f32))),
        );
        assert_eq!(inserted, [None, None, None, None]);
        let pages = w.allocated_page_count();

        assert!(w.despawn(slots[0]));
        assert!(w.allocator().present_mask_bit(0, id));
        assert!(w.despawn(slots[2]));
        assert!(!w.allocator().present_mask_bit(0, id));
        assert!(w.allocator().present_mask_bit(64, id));
        assert!(w.allocator().present_mask_bit(256, id));
        assert_eq!(w.allocated_page_count(), pages);

        assert!(w.set(slots[1], Position(1.0)).is_none());
        assert!(w.allocator().present_mask_bit(0, id));
        assert!(w.despawn(slots[1]));
        assert!(!w.allocator().present_mask_bit(0, id));
        assert!(w.despawn(slots[64]));
        assert!(!w.allocator().present_mask_bit(64, id));
        assert_eq!(w.get::<Position>(slots[256]), Some(&Position(256.0)));
    }

    #[test]
    fn wide_despawn_cleans_later_columns_when_a_payload_panics() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Panics;
        impl Component for Panics {}
        impl Drop for Panics {
            fn drop(&mut self) {
                panic!("payload drop");
            }
        }

        struct Counted(Arc<AtomicUsize>);
        impl Component for Counted {}
        impl Drop for Counted {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        struct Flag;
        impl Component for Flag {}
        impl crate::Tag for Flag {}

        for fallback in [false, true] {
            for hooks in [false, true] {
                let dropped = Arc::new(AtomicUsize::new(0));
                let mut w = wide_builder()
                    .types::<(Panics, Counted)>()
                    .tags::<Flag>()
                    .build();
                if hooks {
                    w.register_hooks::<Counted>(crate::ComponentHooks::new().on_remove(|_| {}));
                }
                let victim = w.spawn_id((Panics, Counted(dropped.clone())));
                assert!(w.set_tag::<Flag>(victim));
                if fallback {
                    w.allocator_mut().ensure_present_mask_capacity(129);
                }
                let result = catch_unwind(AssertUnwindSafe(|| w.despawn(victim)));
                assert!(result.is_err());
                assert!(!w.is_alive(victim));
                assert_eq!(dropped.load(Ordering::Relaxed), 1);
                let replacement = w.spawn_id(());
                assert_eq!(replacement.local_index(), victim.local_index());
                assert_ne!(replacement.generation(), victim.generation());
                assert!(!w.has::<Panics>(replacement));
                assert!(!w.has::<Counted>(replacement));
                assert!(!w.has::<Flag>(replacement));
                assert!(w.despawn(replacement));
                assert_eq!(dropped.load(Ordering::Relaxed), 1);
            }
        }
    }

    #[test]
    fn despawn_full_scan_fallback_clears_a_missing_mask_bit() {
        let mut w = world();
        let entity = w.spawn_id(());
        w.set(entity, Position(1.0));
        let id = w
            .component_registry
            .id::<Position>()
            .expect("Position is registered")
            .index();

        // Widen the allocator past what the registry needs. `despawn` must
        // reject the mask and fall back to the full scan.
        w.allocator_mut().ensure_present_mask_capacity(65);
        w.allocator_mut()
            .clear_present_component(entity.local_index() as usize, id);

        assert!(w.despawn(entity));
        let reused = w.spawn_id(());
        assert_eq!(reused.local_index(), entity.local_index());
        assert!(
            w.get::<Position>(reused).is_none(),
            "the full-scan fallback left the value behind"
        );
    }

    #[test]
    fn despawn_revision_matches_between_masked_and_full_scan() {
        fn deltas(full_scan: bool) -> [u64; 3] {
            let mut w = world();
            let entities: Vec<Entity> = (0..65).map(|_| w.spawn_id(())).collect();
            for &entity in &entities[..64] {
                assert!(w.set(entity, Position(1.0)).is_none());
            }
            if full_scan {
                w.allocator_mut().ensure_present_mask_capacity(65);
            }

            let mut deltas = [0u64; 3];
            let mut before = w.structural_revision();
            assert!(w.despawn(entities[7]));
            deltas[0] = w.structural_revision() - before;

            // A stale mask bit with no value at the slot must not add a bump.
            assert!(w.remove::<Position>(entities[8]).is_some());
            before = w.structural_revision();
            assert!(w.despawn(entities[8]));
            deltas[1] = w.structural_revision() - before;

            // A component-less entity must not add a bump either.
            before = w.structural_revision();
            assert!(w.despawn(entities[64]));
            deltas[2] = w.structural_revision() - before;
            deltas
        }

        assert_eq!(
            deltas(false),
            deltas(true),
            "masked and full-scan despawn must bump the revision identically"
        );
        assert_eq!(
            deltas(false),
            [1, 0, 0],
            "full -> non-full bumps once; stale bits and empty slots do not"
        );
    }

    #[test]
    fn despawn_bumps_the_revision_when_a_block_leaves_the_full_state() {
        let mut w = world();
        let entities: Vec<Entity> = (0..64).map(|_| w.spawn_id(())).collect();
        for &entity in &entities {
            assert!(w.set(entity, Position(1.0)).is_none());
        }

        let before = w.structural_revision();
        assert!(w.despawn(entities[7]));
        assert_eq!(
            w.structural_revision() - before,
            1,
            "a full -> non-full block transition must bump the revision"
        );

        // A stale mask bit with no value at the slot must not bump it again.
        let stale = entities[8];
        assert!(w.remove::<Position>(stale).is_some());
        let before = w.structural_revision();
        assert!(w.despawn(stale));
        assert_eq!(
            w.structural_revision() - before,
            0,
            "a stale bit with no present value must not bump the revision"
        );
    }

    #[test]
    fn segment_assignment_clears_the_present_mask() {
        let mut w = world();
        let entities: Vec<Entity> = (0..256).map(|_| w.spawn_id((Position(1.0),))).collect();
        let position_id = w
            .component_registry
            .id::<Position>()
            .expect("Position is registered")
            .index();
        assert!(
            w.allocator().present_mask_bit(0, position_id),
            "fixture must set the Position bit in segment 0"
        );

        for &entity in &entities {
            assert!(w.despawn(entity));
        }
        assert!(
            w.allocator().present_mask_bit(0, position_id),
            "release keeps the bit; clearing on release is not required"
        );

        let recycled = w.spawn_id((Velocity(2.0),));
        assert_eq!(recycled.local_index(), 0, "the segment must be recycled");
        let velocity_id = w
            .component_registry
            .id::<Velocity>()
            .expect("Velocity is registered")
            .index();
        assert!(
            !w.allocator().present_mask_bit(0, position_id),
            "segment assignment must clear the previous tenant's mask"
        );
        assert!(
            w.allocator().present_mask_bit(0, velocity_id),
            "the new tenant's bit must be set after assignment"
        );
    }

    fn release_test_slot(w: &mut World, local_index: u32, deferred: bool) {
        let dir = &w.entity_dir;
        w.entities.release_slot(dir, local_index, deferred);
    }

    fn alloc_test_slot(w: &mut World) -> Option<(u32, u32)> {
        let dir = &w.entity_dir;
        w.entities
            .try_allocate_slot(dir, ClusterId::DEFAULT, EntityTypeId::DEFAULT)
    }

    fn flush_test_deferred(w: &mut World) {
        let dir = &w.entity_dir;
        w.entities.flush_deferred_reuse(dir);
    }

    #[test]
    fn slot_freed_while_deferred_is_not_reused_until_flush() {
        let mut w = world();
        let a = w.spawn_id(());
        let b = w.spawn_id(());
        assert_eq!(a.local_index(), 0);
        assert_eq!(b.local_index(), 1);
        let generation = a.generation();

        release_test_slot(&mut w, a.local_index(), true);
        assert_eq!(w.allocator().deferred_segment_count(), 0);

        let (deferred_choice, _) = alloc_test_slot(&mut w).expect("a free slot exists");
        assert_ne!(
            deferred_choice, a.local_index(),
            "a deferred slot must not be handed out before the flush"
        );
        assert_eq!(deferred_choice, 2);

        flush_test_deferred(&mut w);
        let (reused, reused_generation) =
            alloc_test_slot(&mut w).expect("the deferred slot is free after the flush");
        assert_eq!(reused, a.local_index());
        assert_eq!(reused_generation, generation + 1);
    }

    #[test]
    fn segment_emptied_while_deferred_is_parked_and_reused_after_flush() {
        let mut w = world();
        let entities: Vec<_> = (0..256).map(|_| w.spawn_id(())).collect();
        assert_eq!(entities[255].local_index(), 255);

        for &entity in entities.iter().rev() {
            release_test_slot(&mut w, entity.local_index(), true);
        }

        assert_eq!(w.allocator().deferred_segment_count(), 1);
        assert!(
            !w.allocator()
                .free_segments(ClusterId::DEFAULT)
                .contains(&0),
            "an emptied segment must stay out of free_segments while deferred"
        );
        assert!(w.entity_dir.segment_ref(0, 0).is_some());

        let (other, _) = alloc_test_slot(&mut w).expect("spare segments are available");
        assert!(
            other >= 256,
            "the parked segment was handed out before the flush: slot {other}"
        );

        release_test_slot(&mut w, other, false);
        flush_test_deferred(&mut w);
        assert_eq!(w.allocator().deferred_segment_count(), 0);
        assert!(
            w.allocator()
                .free_segments(ClusterId::DEFAULT)
                .contains(&0),
            "the flush must return the parked segment to free_segments"
        );

        let (reused, _) = alloc_test_slot(&mut w).expect("the flushed segment is available");
        assert_eq!(reused, 0);
    }

    #[test]
    fn deferred_generation_still_bumps_immediately() {
        let mut w = world();
        let entity = w.spawn_id(());
        let generation = entity.generation();

        release_test_slot(&mut w, entity.local_index(), true);

        assert!(!w.is_alive(entity), "a deferred release is still a release");
        assert_eq!(w.resolve(entity), None);
        let segment = w.entity_dir.segment_ref(0, 0).expect("segment 0 exists");
        assert_eq!(segment.generation_at(0), generation + 1);
    }

    #[test]
    fn flush_reclaims_segments_in_ascending_order() {
        let mut w = world();
        let entities: Vec<_> = (0..512).map(|_| w.spawn_id(())).collect();
        assert_eq!(entities[511].local_index(), 511);

        for &entity in entities.iter().rev() {
            release_test_slot(&mut w, entity.local_index(), true);
        }
        assert_eq!(w.allocator().deferred_segment_count(), 2);

        flush_test_deferred(&mut w);
        assert_eq!(
            w.allocator().free_segments(ClusterId::DEFAULT),
            &[0, 1],
            "parked segments must be reclaimed in ascending segment order"
        );
    }

    #[test]
    fn clean_world_keeps_the_immediate_reuse_path() {
        let mut w = world();
        let a = w.spawn_id(());
        let b = w.spawn_id(());

        assert!(w.despawn(a));
        assert!(w.allocator().free_segments(ClusterId::DEFAULT).is_empty());
        let reused = w.spawn_id(());
        assert_eq!(reused.local_index(), a.local_index());

        assert!(w.despawn(b));
        assert!(w.despawn(reused));
        assert_eq!(
            w.allocator().free_segments(ClusterId::DEFAULT),
            &[0],
            "with no query active an emptied segment is freed immediately"
        );
        let again = w.spawn_id(());
        assert_eq!(again.local_index(), 0);
    }

    #[test]
    fn world_spawn_flushes_deferred_reuse() {
        let mut w = world();
        let a = w.spawn_id(());
        assert!(w.is_alive(a));
        release_test_slot(&mut w, a.local_index(), true);
        assert!(!w.is_alive(a));

        let reused = w.spawn_id(());
        assert_eq!(
            reused.local_index(),
            a.local_index(),
            "a spawn must flush the deferred slot before allocating"
        );
        assert_ne!(reused.generation(), a.generation());
    }

    #[test]
    fn begin_step_flushes_deferred_reuse() {
        let mut w = world();
        let a = w.spawn_id(());
        let b = w.spawn_id(());
        release_test_slot(&mut w, a.local_index(), true);

        w.begin_step();
        let (local, _) = alloc_test_slot(&mut w).expect("the flushed slot is available");
        assert_eq!(local, a.local_index());
        assert!(w.is_alive(b));
    }
