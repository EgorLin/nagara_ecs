mod data;
mod filter;
mod iter;
mod parallel;
mod state;

pub use data::{QueryData, RunData, RunMeta, Unchanged};
pub use filter::{
    Added, And, Any, Changed, Deleted, FilterList, Nothing, Or, QueryFilter, With, Without,
};
pub use iter::{BlockItems, BlockIter, BlockView, DenseIter, QueryIter};
pub use parallel::{
    ParBlockIter, ParBlockIterMut, ParDenseIter, ParDenseIterMut, ParQueryIter, ParQueryIterMut,
};
pub use state::{Query, query};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Component, Entity, World, WorldConfig};

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Position(f32);

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Velocity(f32);

    impl Component for Position {}
    impl Component for Velocity {}

    fn world() -> World {
        World::builder()
            .config(WorldConfig {
                entity_capacity: 4096,
                base_clusters: 1,
            })
            .types::<(Position, Velocity)>()
            .build()
    }

    #[test]
    fn tuple_query_matches_entities_with_both_components() {
        let mut w = world();
        let a = w.spawn_id(());
        w.set(a, Position(1.0));
        w.set(a, Velocity(2.0));

        let b = w.spawn_id(());
        w.set(b, Position(3.0));

        let c = w.spawn_id(());
        w.set(c, Velocity(4.0));

        let mut q = query::<()>();
        let items: Vec<(Entity, f32, f32)> = q
            .iter::<(Entity, &Position, &Velocity)>(&w)
            .map(|(e, p, v)| (e, p.0, v.0))
            .collect();
        assert_eq!(items, vec![(a, 1.0, 2.0)]);
    }

    #[test]
    fn tuple_query_excludes_destroyed_entities() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(1.0));
        w.set(e, Velocity(2.0));
        let mut q = query::<()>();
        assert_eq!(q.iter::<(Entity, &Position, &Velocity)>(&w).count(), 1);

        assert!(w.despawn(e));
        assert_eq!(q.iter::<(Entity, &Position, &Velocity)>(&w).count(), 0);
    }

    #[test]
    fn tuple_query_with_unregistered_type_is_empty() {
        let w = World::builder().build();
        let mut q = query::<()>();
        assert_eq!(q.iter::<(Entity, &Position, &Velocity)>(&w).count(), 0);
    }

    #[test]
    fn tuple_query_sees_mutations() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(1.0));
        w.set(e, Velocity(2.0));
        w.get_mut::<Position>(e).unwrap().0 += 10.0;

        let mut q = query::<()>();
        let (_, p, _v) = q.iter::<(Entity, &Position, &Velocity)>(&w).next().unwrap();
        assert_eq!(p.0, 11.0);
    }

    #[test]
    fn tuple_query_updates_both_components() {
        let mut w = world();
        let a = w.spawn_id(());
        w.set(a, Position(1.0));
        w.set(a, Velocity(2.0));

        let b = w.spawn_id(());
        w.set(b, Position(10.0)); // no Velocity → skipped

        let mut q = query::<()>();
        for (_e, p, v) in q.iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w) {
            p.0 += v.0;
            v.0 *= 2.0;
        }

        assert_eq!(w.get::<Position>(a).map(|p| p.0), Some(3.0));
        assert_eq!(w.get::<Velocity>(a).map(|v| v.0), Some(4.0));
        assert_eq!(w.get::<Position>(b).map(|p| p.0), Some(10.0));
    }

    #[test]
    fn mutable_tuple_query_skips_dead_entities() {
        let mut w = world();
        let e = w.spawn_id(());
        w.set(e, Position(1.0));
        w.set(e, Velocity(1.0));
        assert!(w.despawn(e));

        let mut calls = 0;
        let mut q = query::<()>();
        for _ in q.iter_mut::<(Entity, &mut Position, &mut Velocity)>(&mut w) {
            calls += 1;
        }
        assert_eq!(calls, 0);
    }

    #[test]
    fn tuple_query_visits_pairs_when_the_lower_id_is_the_second_argument() {
        let mut w = world();
        let e = w.spawn_id(());
        // Declaration order must not constrain mutable tuple order.
        w.set(e, Position(1.0));
        w.set(e, Velocity(2.0));

        let mut q = query::<()>();
        for (_, v, p) in q.iter_mut::<(Entity, &mut Velocity, &mut Position)>(&mut w) {
            v.0 += 10.0;
            p.0 += 100.0;
        }

        assert_eq!(w.get::<Velocity>(e).map(|v| v.0), Some(12.0));
        assert_eq!(w.get::<Position>(e).map(|p| p.0), Some(101.0));
    }
}
