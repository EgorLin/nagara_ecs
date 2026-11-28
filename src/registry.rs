use std::any::TypeId;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::tracking::TrackMask;

mod meta;

pub use meta::{ComponentMeta, StorageKind};

/// Marker trait for data stored per entity in a [`World`](crate::World).
pub trait Component: 'static + Send + Sync {}

/// A presence-only component: a tag stores a bit per entity and no value.
///
/// Declare a tag at build time with
/// [`WorldBuilder::tags`](crate::WorldBuilder::tags) before using it.
/// Tags are filter-only (`With`/`Without`/`Any`/`And`/`Or`).
pub trait Tag: Component {}

/// Dense identifier assigned to a registered [`Component`] or [`Tag`] within a world.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct ComponentId(u16);

impl ComponentId {
    /// Returns the dense zero-based index of this component id.
    pub fn index(self) -> usize {
        self.0 as usize
    }

    pub(crate) fn from_index(index: usize) -> Self {
        ComponentId(index as u16)
    }
}

#[derive(Debug, Default)]
pub struct Registry {
    component_ids_by_type: HashMap<TypeId, ComponentId, BuildHasherDefault<TypeIdHasher>>,
    metadata_by_id: Vec<ComponentMeta>,
    has_drop_components: bool,
    #[cfg(all(test, debug_assertions))]
    probe_count: std::sync::atomic::AtomicUsize,
}

impl Registry {
    pub fn new() -> Self {
        Registry {
            component_ids_by_type: HashMap::default(),
            metadata_by_id: Vec::new(),
            has_drop_components: false,
            #[cfg(all(test, debug_assertions))]
            probe_count: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn register<T: Component>(&mut self) -> ComponentId {
        #[cfg(all(test, debug_assertions))]
        self.probe_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(&id) = self.component_ids_by_type.get(&TypeId::of::<T>()) {
            return id;
        }

        assert!(
            self.metadata_by_id.len() <= u16::MAX as usize,
            "component registry exhausted: the u16 component id space is exhausted"
        );

        let id = ComponentId(self.metadata_by_id.len() as u16);
        self.component_ids_by_type.insert(TypeId::of::<T>(), id);
        if std::mem::needs_drop::<T>() {
            self.has_drop_components = true;
        }
        self.metadata_by_id.push(ComponentMeta {
            id,
            name: std::any::type_name::<T>(),
            size: std::mem::size_of::<T>(),
            storage: StorageKind::default(),
            tracked: TrackMask::EMPTY,
        });
        id
    }

    /// Registers a zero-sized tag and marks its storage as
    /// [`StorageKind::Tag`].
    ///
    /// Idempotent for the same type; a type that was already registered as an
    /// ordinary component keeps its id and is re-labelled as a tag. Call this
    /// in `init`/startup, before the type is used as a component or tag value.
    ///
    /// # Panics
    ///
    /// Panics when `size_of::<T>() != 0`.
    pub fn register_tag<T: Tag>(&mut self) -> ComponentId {
        assert_eq!(
            std::mem::size_of::<T>(),
            0,
            "register_tag requires a zero-sized type: {} is {} bytes",
            std::any::type_name::<T>(),
            std::mem::size_of::<T>()
        );
        let id = self.register::<T>();
        self.metadata_by_id[id.index()].storage = StorageKind::Tag;
        id
    }

    #[inline]
    pub fn id<T: Component>(&self) -> Option<ComponentId> {
        self.id_by_type(TypeId::of::<T>())
    }

    #[inline]
    pub(crate) fn id_by_type(&self, type_id: TypeId) -> Option<ComponentId> {
        #[cfg(all(test, debug_assertions))]
        self.probe_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.component_ids_by_type.get(&type_id).copied()
    }

    pub(crate) fn len(&self) -> usize {
        self.metadata_by_id.len()
    }

    #[inline]
    pub(crate) fn has_drop_components(&self) -> bool {
        self.has_drop_components
    }

    #[inline]
    pub fn meta(&self, id: ComponentId) -> &ComponentMeta {
        &self.metadata_by_id[id.index()]
    }

    pub(crate) fn set_tracked(&mut self, id: ComponentId, tracked: TrackMask) {
        self.metadata_by_id[id.index()].tracked = tracked;
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn probe_count(&self) -> usize {
        self.probe_count.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn reset_probe_count(&self) {
        self.probe_count
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Passthrough hasher for `TypeId` keys.
///
/// `TypeId` is already a high-quality hash, so the only work here is to keep the
/// low bits unchanged for hashbrown's bucket index and to mix the high bits for
/// its control bytes.
#[derive(Default)]
pub(crate) struct TypeIdHasher {
    hash: u64,
}

impl Hasher for TypeIdHasher {
    fn finish(&self) -> u64 {
        self.hash.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut hash = if self.hash == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.hash
        };
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.hash = hash;
    }

    fn write_u64(&mut self, n: u64) {
        self.hash = n;
    }

    fn write_u128(&mut self, n: u128) {
        self.hash = n as u64 ^ (n >> 64) as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Position;
    impl Component for Position {}

    struct Velocity;
    impl Component for Velocity {}

    #[test]
    fn component_ids_are_dense_and_stable() {
        let mut r = Registry::new();
        let p1 = r.register::<Position>();
        let v = r.register::<Velocity>();
        let p2 = r.register::<Position>();

        assert_eq!(p1, p2);
        assert_ne!(p1, v);
        assert_eq!(p1.index(), 0);
        assert_eq!(v.index(), 1);
    }

    struct Marker;
    impl Component for Marker {}
    impl crate::Tag for Marker {}

    #[allow(dead_code)] // only its size is under test
    struct NotZeroSized(u8);
    impl Component for NotZeroSized {}
    impl crate::Tag for NotZeroSized {}

    #[test]
    fn register_tag_is_idempotent_and_marks_tag_storage() {
        let mut r = Registry::new();
        let first = r.register_tag::<Marker>();
        let second = r.register_tag::<Marker>();

        assert_eq!(first, second);
        let meta = r.meta(first);
        assert_eq!(meta.storage, StorageKind::Tag);
        assert_eq!(meta.size, 0);
        assert_eq!(meta.name, std::any::type_name::<Marker>());
    }

    #[test]
    fn register_tag_upgrades_an_existing_component_registration() {
        let mut r = Registry::new();
        let component_id = r.register::<Marker>();
        assert_eq!(r.meta(component_id).storage, StorageKind::Ihb);

        let tag_id = r.register_tag::<Marker>();
        assert_eq!(tag_id, component_id);
        assert_eq!(r.meta(tag_id).storage, StorageKind::Tag);
    }

    #[test]
    fn register_keeps_a_plain_component_on_ihb_after_tag_registration() {
        let mut r = Registry::new();
        let marker = r.register_tag::<Marker>();
        let position = r.register::<Position>();

        assert_eq!(r.meta(marker).storage, StorageKind::Tag);
        assert_eq!(r.meta(position).storage, StorageKind::Ihb);
        assert_eq!(r.register::<Marker>(), marker, "register is still idempotent");
        assert_eq!(r.meta(marker).storage, StorageKind::Tag);
    }

    #[test]
    #[should_panic(expected = "register_tag requires a zero-sized type")]
    fn register_tag_rejects_a_non_zero_sized_type() {
        let mut r = Registry::new();
        r.register_tag::<NotZeroSized>();
    }

    #[test]
    fn tag_metadata_is_the_storage_kind_test() {
        let mut r = Registry::new();
        let tag = r.register_tag::<Marker>();
        let component = r.register::<Position>();

        assert_eq!(r.meta(tag).storage, StorageKind::Tag);
        assert_ne!(r.meta(component).storage, StorageKind::Tag);
    }

    #[test]
    fn registering_the_same_type_twice_is_idempotent() {
        let mut r = Registry::new();
        let first = r.register::<Position>();
        let second = r.register::<Position>();
        assert_eq!(first, second);

        let velocity = r.register::<Velocity>();
        assert_eq!(velocity.index(), first.index() + 1);
    }

    struct Tag<const N: usize>;

    fn type_id_hash(type_id: TypeId) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = TypeIdHasher::default();
        type_id.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn type_id_hashes_are_deterministic() {
        let position = TypeId::of::<Position>();
        let velocity = TypeId::of::<Velocity>();

        assert_eq!(type_id_hash(position), type_id_hash(position));
        assert_eq!(type_id_hash(velocity), type_id_hash(velocity));
    }

    #[test]
    fn distinct_type_ids_hash_distinctly() {
        let ids = [
            TypeId::of::<Tag<0>>(),
            TypeId::of::<Tag<1>>(),
            TypeId::of::<Tag<2>>(),
            TypeId::of::<Tag<3>>(),
            TypeId::of::<Tag<4>>(),
            TypeId::of::<Tag<5>>(),
            TypeId::of::<Tag<6>>(),
            TypeId::of::<Tag<7>>(),
        ];
        let mut seen = std::collections::HashSet::with_capacity(ids.len());
        for id in ids {
            assert!(seen.insert(type_id_hash(id)), "distinct TypeIds collided");
        }
        assert_eq!(seen.len(), ids.len());
    }

    #[test]
    fn hasher_accepts_non_type_id_writes() {
        use std::hash::Hasher;

        let mut hasher = TypeIdHasher::default();
        hasher.write_u8(7);
        hasher.write_u32(9);
        hasher.write(b"nagara");
        let _ = hasher.finish();
    }

    fn dummy_meta() -> ComponentMeta {
        ComponentMeta {
            id: ComponentId(0),
            name: "<dummy>",
            size: 0,
            storage: StorageKind::Ihb,
            tracked: TrackMask::EMPTY,
        }
    }

    #[test]
    #[should_panic(expected = "component registry exhausted")]
    fn registry_rejects_a_type_after_the_u16_id_space_is_full() {
        let mut r = Registry::new();
        // A full u16 id space: 65536 metadata rows (ids 0..=65535).
        r.metadata_by_id = vec![dummy_meta(); u16::MAX as usize + 1];
        r.register::<Position>();
    }

    #[test]
    fn registry_can_issue_component_id_u16_max() {
        let mut r = Registry::new();
        r.metadata_by_id = vec![dummy_meta(); u16::MAX as usize];

        let id = r.register::<Position>();
        assert_eq!(id.index(), u16::MAX as usize);
        assert_eq!(r.meta(id).id, id);
    }
}
