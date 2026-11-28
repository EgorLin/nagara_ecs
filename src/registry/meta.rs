use crate::tracking::TrackMask;

use super::ComponentId;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Default)]
pub enum StorageKind {
    #[default]
    Ihb,
    /// Presence bits only: no data page and no per-slot value.
    Tag,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ComponentMeta {
    pub id: ComponentId,
    pub name: &'static str,
    pub size: usize,
    pub storage: StorageKind,
    /// Change bands selected by [`crate::World::track`] or
    /// [`crate::World::track_tag`]; empty when the type is untracked.
    pub tracked: TrackMask,
}

#[cfg(test)]
mod tests {
    use super::StorageKind;
    use crate::TrackMask;
    use crate::registry::{Component, Registry};

    struct Velocity;
    impl Component for Velocity {}

    #[test]
    fn component_meta_matches_the_type() {
        let mut r = Registry::new();
        let id = r.register::<Velocity>();
        let meta = r.meta(id);

        assert_eq!(meta.id, id);
        assert_eq!(meta.name, std::any::type_name::<Velocity>());
        assert_eq!(meta.size, std::mem::size_of::<Velocity>());
        assert_eq!(meta.storage, StorageKind::Ihb);
        assert!(meta.tracked.is_empty(), "new metadata starts untracked");
        assert_eq!(meta.tracked, TrackMask::empty());
    }

    #[derive(Debug)]
    #[allow(dead_code)] // only its size/name are under test
    struct Transform {
        position: [f32; 3],
        scale: [f32; 3],
    }
    impl Component for Transform {}

    #[test]
    fn component_meta_reports_a_non_zst_size() {
        let mut r = Registry::new();
        let id = r.register::<Transform>();
        let meta = r.meta(id);

        assert_eq!(meta.id, id);
        assert_eq!(meta.name, std::any::type_name::<Transform>());
        assert_eq!(meta.size, std::mem::size_of::<Transform>());
        assert_eq!(meta.size, 24);
        assert_eq!(meta.storage, StorageKind::Ihb);
    }

    #[test]
    fn default_storage_is_ihb() {
        assert_eq!(StorageKind::default(), StorageKind::Ihb);
    }
}
