use std::any::TypeId;

use crate::{Component, Entity, World};

/// Components written to a single entity during creation.
pub trait Bundle {
    /// Populates the entity being created. Tuples may delegate to this method.
    fn spawn_into(self, target: &mut BundleTarget<'_>);

    /// Spawn-only fast path: resolves the bundle's component ids once per
    /// bundle type per world and writes values into a slot known to be empty.
    ///
    /// Custom bundles use the default fallback to [`Bundle::spawn_into`].
    #[doc(hidden)]
    fn spawn_fused(self, BundleFusedTarget(mut target): BundleFusedTarget<'_>)
    where
        Self: Sized,
    {
        self.spawn_into(&mut target)
    }

    /// Batch spawn fast path: writes one bundle into each entity and returns
    /// the number of shape transitions.
    ///
    /// `None` means this bundle must use the per-entity fallback, either
    /// because it is an external impl or because it repeats a component type.
    #[doc(hidden)]
    fn spawn_batch_fused(
        _target: BundleBatchTarget<'_>,
        _bundles: &mut Vec<Self>,
    ) -> Option<u64>
    where
        Self: Sized,
    {
        None
    }
}

/// The write-only target of a bundle. It cannot open other entities or the world.
///
/// ```compile_fail,E0599
/// # use nagara_ecs::{Bundle, BundleTarget};
/// struct Invalid;
/// impl Bundle for Invalid {
///     fn spawn_into(self, target: &mut BundleTarget<'_>) {
///         target.spawn_id(());
///     }
/// }
/// ```
pub struct BundleTarget<'a> {
    world: &'a mut World,
    entity: Entity,
}

impl<'a> BundleTarget<'a> {
    /// Sets a declared component or tag on the entity being created.
    pub fn set<T: Component>(&mut self, value: T) {
        self.world.set(self.entity, value);
    }
}

/// Internal capability to fill an entity whose components are known absent.
#[doc(hidden)]
pub struct BundleFusedTarget<'a>(BundleTarget<'a>);

impl<'a> BundleFusedTarget<'a> {
    pub(crate) fn new(world: &'a mut World, entity: Entity) -> Self {
        Self(BundleTarget { world, entity })
    }
}

/// Internal capability for crate-provided fused tuple implementations.
#[doc(hidden)]
pub struct BundleBatchTarget<'a> {
    world: &'a mut World,
    entities: &'a [Entity],
}

impl<'a> BundleBatchTarget<'a> {
    pub(crate) fn new(world: &'a mut World, entities: &'a [Entity]) -> Self {
        Self { world, entities }
    }
}

impl Bundle for () {
    fn spawn_into(self, _target: &mut BundleTarget<'_>) {}

    fn spawn_batch_fused(
        BundleBatchTarget { entities, .. }: BundleBatchTarget<'_>,
        bundles: &mut Vec<Self>,
    ) -> Option<u64> {
        debug_assert_eq!(entities.len(), bundles.len(), "batch bundle count");
        bundles.clear();
        Some(0)
    }
}

// The 1-tuple keeps the per-entity set bypass: `spawn_fused` must not be
// overridden, so `spawn_id((A,))` stays on `spawn_into` -> `set`.
impl<A: Component> Bundle for (A,) {
    fn spawn_into(self, target: &mut BundleTarget<'_>) {
        target.set(self.0);
    }

    fn spawn_batch_fused(
        BundleBatchTarget { world, entities }: BundleBatchTarget<'_>,
        bundles: &mut Vec<Self>,
    ) -> Option<u64> {
        let [id] = world.cached_bundle_ids(TypeId::of::<Self>(), |world| {
            Some([world.resolve_component::<A>("spawn_batch")?])
        })?;
        debug_assert_eq!(entities.len(), bundles.len(), "batch bundle count");
        let values: Vec<A> = bundles.drain(..).map(|bundle| bundle.0).collect();
        Some(world.insert_known_absent_run::<A>(id, entities, values))
    }
}

macro_rules! impl_bundle {
    ($($component:ident => $value:ident),+ $(,)?) => {
        impl<$($component: Component),+> Bundle for ($($component,)+) {
            #[allow(non_snake_case)]
            fn spawn_into(self, target: &mut BundleTarget<'_>) {
                let ($($component,)+) = self;
                $(target.set($component);)+
            }

            #[allow(non_snake_case)]
            fn spawn_fused(
                self,
                BundleFusedTarget(target): BundleFusedTarget<'_>,
            ) {
                let BundleTarget { world, entity } = target;
                debug_assert_eq!(
                    entity.world_id(),
                    world.id(),
                    "bundle creation: entity belongs to another world"
                );
                debug_assert!(world.is_alive(entity), "bundle creation: entity is not alive");

                let ($($component,)+) = self;
                let Some(ids) = world.cached_bundle_ids(TypeId::of::<Self>(), |world| {
                    Some([$(world.resolve_component::<$component>("spawn_id")?),+])
                }) else {
                    // A repeated component type cannot use the known-absent path.
                    $(world.set(entity, $component);)+
                    return;
                };

                let mut shape_changes = 0u64;
                let mut iter = ids.into_iter();
                $(
                    shape_changes += world.insert_known_absent_unmasked(
                        iter.next().expect("bundle id count"),
                        entity,
                        $component,
                    );
                )+
                world.set_present_components(entity.local_index() as usize, &ids);
                world.bump_structural_revision_mut(shape_changes);
            }

            #[allow(non_snake_case)]
            fn spawn_batch_fused(
                BundleBatchTarget { world, entities }: BundleBatchTarget<'_>,
                bundles: &mut Vec<Self>,
            ) -> Option<u64> {
                let ids = world.cached_bundle_ids(TypeId::of::<Self>(), |world| {
                    Some([$(world.resolve_component::<$component>("spawn_batch")?),+])
                })?;
                debug_assert_eq!(entities.len(), bundles.len(), "batch bundle count");

                $(let mut $value: Vec<$component> = Vec::with_capacity(entities.len());)+
                for bundle in bundles.drain(..) {
                    let ($($component,)+) = bundle;
                    $($value.push($component);)+
                }

                let mut ids = ids.into_iter();
                let mut shape_changes = 0u64;
                $(
                    shape_changes += world.insert_known_absent_run::<$component>(
                        ids.next().expect("bundle id count"),
                        entities,
                        std::mem::take(&mut $value),
                    );
                )+
                Some(shape_changes)
            }
        }
    };
}

impl_bundle!(A => a, B => b);
impl_bundle!(A => a, B => b, C => c);
impl_bundle!(A => a, B => b, C => c, D => d);
impl_bundle!(A => a, B => b, C => c, D => d, E => e);
impl_bundle!(A => a, B => b, C => c, D => d, E => e, F => f);
impl_bundle!(A => a, B => b, C => c, D => d, E => e, F => f, G => g);
impl_bundle!(A => a, B => b, C => c, D => d, E => e, F => f, G => g, H => h);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k, L => l,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k, L => l,
    M => m,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k, L => l,
    M => m, N => n,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k, L => l,
    M => m, N => n, O => o,
);
impl_bundle!(
    A => a, B => b, C => c, D => d,
    E => e, F => f, G => g, H => h,
    I => i, J => j, K => k, L => l,
    M => m, N => n, O => o, P => p,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Position(f32);

    #[derive(Debug, PartialEq)]
    struct Velocity(f32);

    impl Component for Position {}
    impl Component for Velocity {}

    #[test]
    fn bundles_set_every_component() {
        let mut world = world();
        let entity = world.spawn_id((Position(1.0), Velocity(2.0)));

        assert_eq!(world.get::<Position>(entity).as_deref(), Some(&Position(1.0)));
        assert_eq!(world.get::<Velocity>(entity).as_deref(), Some(&Velocity(2.0)));
    }

    #[test]
    fn empty_bundle_spawns_an_empty_entity() {
        let mut world = world();
        let entity = world.spawn_id(());

        assert!(world.is_alive(entity));
        assert_eq!(world.len(), 1);
    }

    macro_rules! component {
        ($($name:ident),+) => {
            $(
                #[derive(Debug, PartialEq)]
                struct $name(u32);
                impl Component for $name {}
            )+
        };
    }

    component!(C0, C1, C2, C3, C4, C5, C6, C7);

    fn world() -> World {
        World::builder()
            .types::<(Position, Velocity, C0, C1, C2, C3, C4, C5, C6, C7)>()
            .build()
    }

    #[test]
    fn bundles_set_every_component_across_arities() {
        let mut world = world();

        let c1 = world.spawn_id((C0(1),));
        let c2 = world.spawn_id((C0(2), C1(3)));
        let c4 = world.spawn_id((C0(4), C1(5), C2(6), C3(7)));
        let c8 = world.spawn_id((
            C0(8),
            C1(9),
            C2(10),
            C3(11),
            C4(12),
            C5(13),
            C6(14),
            C7(15),
        ));

        for entity in [c1, c2, c4, c8] {
            assert!(world.is_alive(entity));
        }

        assert_eq!(world.get::<C0>(c1).as_deref(), Some(&C0(1)));
        assert_eq!(world.get::<C0>(c2).as_deref(), Some(&C0(2)));
        assert_eq!(world.get::<C1>(c2).as_deref(), Some(&C1(3)));
        assert_eq!(world.get::<C0>(c4).as_deref(), Some(&C0(4)));
        assert_eq!(world.get::<C1>(c4).as_deref(), Some(&C1(5)));
        assert_eq!(world.get::<C2>(c4).as_deref(), Some(&C2(6)));
        assert_eq!(world.get::<C3>(c4).as_deref(), Some(&C3(7)));
        assert_eq!(world.get::<C0>(c8).as_deref(), Some(&C0(8)));
        assert_eq!(world.get::<C1>(c8).as_deref(), Some(&C1(9)));
        assert_eq!(world.get::<C2>(c8).as_deref(), Some(&C2(10)));
        assert_eq!(world.get::<C3>(c8).as_deref(), Some(&C3(11)));
        assert_eq!(world.get::<C4>(c8).as_deref(), Some(&C4(12)));
        assert_eq!(world.get::<C5>(c8).as_deref(), Some(&C5(13)));
        assert_eq!(world.get::<C6>(c8).as_deref(), Some(&C6(14)));
        assert_eq!(world.get::<C7>(c8).as_deref(), Some(&C7(15)));
    }

    #[cfg(all(test, debug_assertions))]
    #[test]
    fn repeated_spawns_reuse_the_bundle_id_cache() {
        let mut world = world();
        let _first = world.spawn_id((Position(1.0), Velocity(2.0)));

        world.reset_registry_probe_count();
        let second = world.spawn_id((Position(3.0), Velocity(4.0)));

        assert_eq!(world.registry_probe_count(), 0);
        assert_eq!(world.get::<Position>(second).as_deref(), Some(&Position(3.0)));
        assert_eq!(world.get::<Velocity>(second).as_deref(), Some(&Velocity(4.0)));
    }

    #[cfg(all(test, debug_assertions))]
    #[test]
    fn one_tuple_spawn_keeps_the_per_entity_set_bypass() {
        let mut world = world();
        let _ = world.spawn_id((Position(1.0),));
        let _ = world.spawn_id((Position(2.0), Velocity(3.0)));

        world.reset_registry_probe_count();
        let one = world.spawn_id((Position(4.0),));
        assert_eq!(
            world.registry_probe_count(),
            1,
            "1-tuple spawn must use the per-entity set path"
        );
        assert_eq!(world.get::<Position>(one).as_deref(), Some(&Position(4.0)));

        world.reset_registry_probe_count();
        let two = world.spawn_id((Position(5.0), Velocity(6.0)));
        assert_eq!(
            world.registry_probe_count(),
            0,
            "warm 2-tuple spawn must use the fused bundle-id cache"
        );
        assert_eq!(world.get::<Velocity>(two).as_deref(), Some(&Velocity(6.0)));
    }

    #[cfg(all(test, debug_assertions))]
    #[test]
    fn bundle_id_cache_handles_switching_and_duplicate_type_bundles() {
        let mut world = world();
        let _ = world.spawn_id((Position(1.0), Velocity(2.0)));
        let _ = world.spawn_id((C0(1), C1(2), C2(3)));
        let dup = world.spawn_id((Position(3.0), Position(4.0)));
        assert_eq!(world.get::<Position>(dup).as_deref(), Some(&Position(4.0)));

        world.reset_registry_probe_count();
        let a = world.spawn_id((Position(5.0), Velocity(6.0)));
        let b = world.spawn_id((C0(7), C1(8), C2(9)));
        let c = world.spawn_id((C0(10), C1(11), C2(12)));
        assert_eq!(world.registry_probe_count(), 0);
        assert_eq!(world.get::<Position>(a).as_deref(), Some(&Position(5.0)));
        assert_eq!(world.get::<C2>(b).as_deref(), Some(&C2(9)));
        assert_eq!(world.get::<C0>(c).as_deref(), Some(&C0(10)));
    }
}
