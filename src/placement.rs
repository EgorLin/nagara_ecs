use std::any::TypeId;
use std::collections::HashMap;

/// A user-defined entity type placed in a cluster segment.
pub trait EntityType: 'static {
    /// Stable id in `1..=255`; id `0` is reserved for the default type.
    const ID: u8;
}

/// Opaque entity-type handle. Id `0` is the default/untyped type.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct EntityTypeId(u8);

impl EntityTypeId {
    /// Default entity type (`0`).
    pub const DEFAULT: EntityTypeId = EntityTypeId(0);

    pub(crate) const fn from_raw(raw: u8) -> Self {
        EntityTypeId(raw)
    }

    pub(crate) const fn raw(self) -> u8 {
        self.0
    }
}

/// Opaque cluster handle. Cluster `0` is registered for every world.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct ClusterId(u16);

impl ClusterId {
    /// Default cluster (`0`).
    pub const DEFAULT: ClusterId = ClusterId(0);

    pub(crate) const fn from_raw(raw: u16) -> Self {
        ClusterId(raw)
    }

    pub(crate) const fn raw(self) -> u16 {
        self.0
    }

    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

pub(crate) struct EntityTypeRegistry {
    ids_by_type: HashMap<TypeId, EntityTypeId>,
    types_by_id: [Option<TypeId>; 256],
}

impl EntityTypeRegistry {
    pub(crate) fn new() -> Self {
        EntityTypeRegistry {
            ids_by_type: HashMap::new(),
            types_by_id: std::array::from_fn(|_| None),
        }
    }

    /// Resolves the id for `T` and validates zero/duplicate rules without
    /// mutating the registry.
    pub(crate) fn resolve<T: EntityType>(&self) -> EntityTypeId {
        let type_id = TypeId::of::<T>();
        if let Some(&id) = self.ids_by_type.get(&type_id) {
            return id;
        }

        let id = T::ID;
        assert!(id != 0, "entity type id 0 is reserved for the default type");
        assert!(
            self.types_by_id[id as usize].is_none(),
            "duplicate entity type id {id}"
        );

        EntityTypeId(id)
    }

    pub(crate) fn register<T: EntityType>(&mut self) -> EntityTypeId {
        let type_id = TypeId::of::<T>();
        if let Some(&id) = self.ids_by_type.get(&type_id) {
            return id;
        }

        let id = self.resolve::<T>();
        self.types_by_id[id.raw() as usize] = Some(type_id);
        self.ids_by_type.insert(type_id, id);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Player;
    impl EntityType for Player {
        const ID: u8 = 1;
    }

    struct Enemy;
    impl EntityType for Enemy {
        const ID: u8 = 2;
    }

    #[test]
    fn registration_is_idempotent_and_ids_are_distinct() {
        let mut registry = EntityTypeRegistry::new();
        let player = registry.register::<Player>();
        let enemy = registry.register::<Enemy>();

        assert_eq!(player, EntityTypeId::from_raw(1));
        assert_eq!(enemy, EntityTypeId::from_raw(2));
        assert_eq!(registry.register::<Player>(), player);
    }

    #[test]
    #[should_panic(expected = "duplicate entity type id 7")]
    fn duplicate_ids_are_rejected() {
        struct First;
        impl EntityType for First {
            const ID: u8 = 7;
        }

        struct Second;
        impl EntityType for Second {
            const ID: u8 = 7;
        }

        let mut registry = EntityTypeRegistry::new();
        registry.register::<First>();
        registry.register::<Second>();
    }

    #[test]
    #[should_panic(expected = "entity type id 0 is reserved")]
    fn zero_is_reserved_for_the_default_type() {
        struct Untyped;
        impl EntityType for Untyped {
            const ID: u8 = 0;
        }

        EntityTypeRegistry::new().register::<Untyped>();
    }
}
