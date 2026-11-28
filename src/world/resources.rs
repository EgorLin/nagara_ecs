use std::any::TypeId;

use crate::Resource;

use super::World;

impl World {
    /// Inserts or replaces a singleton resource, returning the previous value if present.
    pub fn insert_resource<R: Resource>(&mut self, resource: R) -> Option<R> {
        let old = self.resources_by_type.insert(TypeId::of::<R>(), Box::new(resource))?;
        old.downcast::<R>().ok().map(|boxed| *boxed)
    }

    /// Inserts `R::default()` if the resource is not already present.
    pub fn init_resource<R: Resource + Default>(&mut self) {
        self.resources_by_type
            .entry(TypeId::of::<R>())
            .or_insert_with(|| Box::new(R::default()));
    }

    /// Borrows a resource immutably, or returns `None` if absent.
    pub fn get_resource<R: Resource>(&self) -> Option<&R> {
        self.resources_by_type.get(&TypeId::of::<R>())?.downcast_ref::<R>()
    }

    /// Borrows a resource mutably, or returns `None` if absent.
    pub fn get_resource_mut<R: Resource>(&mut self) -> Option<&mut R> {
        self.resources_by_type.get_mut(&TypeId::of::<R>())?.downcast_mut::<R>()
    }

    /// Removes and returns a resource if present.
    pub fn remove_resource<R: Resource>(&mut self) -> Option<R> {
        self.resources_by_type
            .remove(&TypeId::of::<R>())?
            .downcast::<R>()
            .ok()
            .map(|boxed| *boxed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::World;
    use crate::Resource;

    #[derive(Debug, PartialEq)]
    struct Time {
        dt: f32,
        total: f32,
    }

    impl Resource for Time {}

    fn world() -> World {
        World::builder().build()
    }

    #[test]
    fn resource_insert_get_and_mutate() {
        let mut w = world();
        assert!(w.get_resource::<Time>().is_none());

        assert_eq!(w.insert_resource(Time { dt: 0.016, total: 0.0 }), None);
        assert_eq!(w.get_resource::<Time>().map(|t| t.dt), Some(0.016));

        let time = w.get_resource_mut::<Time>().unwrap();
        time.total += time.dt;
        assert_eq!(w.get_resource::<Time>().map(|t| t.total), Some(0.016));

        let old = w.insert_resource(Time { dt: 0.033, total: 1.0 });
        assert_eq!(old, Some(Time { dt: 0.016, total: 0.016 }));
    }

    #[test]
    fn default_resource_is_created_once() {
        #[derive(Debug, Default, PartialEq)]
        struct FrameCount(u64);
        impl Resource for FrameCount {}

        let mut w = world();
        w.init_resource::<FrameCount>();
        w.get_resource_mut::<FrameCount>().unwrap().0 += 1;
        w.init_resource::<FrameCount>(); // must NOT reset the existing value
        assert_eq!(w.get_resource::<FrameCount>(), Some(&FrameCount(1)));
    }

    #[test]
    fn remove_resource_returns_it() {
        let mut w = world();
        w.insert_resource(Time { dt: 0.5, total: 2.0 });
        assert_eq!(w.remove_resource::<Time>(), Some(Time { dt: 0.5, total: 2.0 }));
        assert!(w.get_resource::<Time>().is_none());
    }

    #[test]
    fn resources_are_independent_of_entities() {
        let mut w = world();
        w.insert_resource(Time { dt: 0.1, total: 0.0 });
        let a = w.spawn_id(());
        let b = w.spawn_id(());
        w.despawn(a);
        w.despawn(b);
        assert!(w.get_resource::<Time>().is_some());
    }
}
