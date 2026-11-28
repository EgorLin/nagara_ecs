use std::any::{TypeId, type_name};

use crate::registry::Registry;
use crate::{Component, Tag, WorldIdExhausted};

use super::{World, WorldConfig};

/// A single component type or a tuple of component types declared by
/// [`WorldBuilder::types`].
pub trait ComponentSet: crate::sealed::ComponentSet {
    #[doc(hidden)]
    fn declare(builder: &mut WorldBuilder);
}

impl<T: Component> crate::sealed::ComponentSet for T {}
impl<T: Component> ComponentSet for T {
    fn declare(builder: &mut WorldBuilder) {
        builder.declare_component::<T>();
    }
}

/// A single tag type or a tuple of tag types declared by
/// [`WorldBuilder::tags`].
pub trait TagSet: crate::sealed::TagSet {
    #[doc(hidden)]
    fn declare(builder: &mut WorldBuilder);
}

impl<T: Tag> crate::sealed::TagSet for T {}
impl<T: Tag> TagSet for T {
    fn declare(builder: &mut WorldBuilder) {
        builder.declare_tag::<T>();
    }
}

macro_rules! impl_component_set {
    ($($name:ident),+) => {
        impl<$($name: Component),+> crate::sealed::ComponentSet for ($($name,)+) {}
        impl<$($name: Component),+> ComponentSet for ($($name,)+) {
            fn declare(builder: &mut WorldBuilder) {
                $(<$name as ComponentSet>::declare(builder);)+
            }
        }
    };
}

macro_rules! impl_tag_set {
    ($($name:ident),+) => {
        impl<$($name: Tag),+> crate::sealed::TagSet for ($($name,)+) {}
        impl<$($name: Tag),+> TagSet for ($($name,)+) {
            fn declare(builder: &mut WorldBuilder) {
                $(<$name as TagSet>::declare(builder);)+
            }
        }
    };
}

impl_component_set!(A);
impl_component_set!(A, B);
impl_component_set!(A, B, C);
impl_component_set!(A, B, C, D);
impl_component_set!(A, B, C, D, E);
impl_component_set!(A, B, C, D, E, F);
impl_component_set!(A, B, C, D, E, F, G);
impl_component_set!(A, B, C, D, E, F, G, H);
impl_component_set!(A, B, C, D, E, F, G, H, I);
impl_component_set!(A, B, C, D, E, F, G, H, I, J);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K, L);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K, L, M);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
impl_component_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

impl_tag_set!(A);
impl_tag_set!(A, B);
impl_tag_set!(A, B, C);
impl_tag_set!(A, B, C, D);
impl_tag_set!(A, B, C, D, E);
impl_tag_set!(A, B, C, D, E, F);
impl_tag_set!(A, B, C, D, E, F, G);
impl_tag_set!(A, B, C, D, E, F, G, H);
impl_tag_set!(A, B, C, D, E, F, G, H, I);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K, L);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K, L, M);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O);
impl_tag_set!(A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P);

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum DeclarationKind {
    Types,
    Tags,
}

impl DeclarationKind {
    fn as_str(self) -> &'static str {
        match self {
            DeclarationKind::Types => "types",
            DeclarationKind::Tags => "tags",
        }
    }
}

#[derive(Debug, Copy, Clone)]
struct Declaration {
    type_id: TypeId,
    name: &'static str,
    kind: DeclarationKind,
}

/// Builds a [`World`] with a fixed component and tag type set.
///
/// Types and tags are appended in call order, and each tuple appends in tuple
/// order. A single component and tag id space is assigned in that order, so the
/// ids are dense and deterministic.
///
/// # Panics
///
/// [`WorldBuilder::build`] panics when a type is declared twice (including once
/// through [`WorldBuilder::types`] and once through [`WorldBuilder::tags`]) or
/// when [`WorldConfig`] is invalid.
#[derive(Debug)]
pub struct WorldBuilder {
    config: WorldConfig,
    registry: Registry,
    declarations: Vec<Declaration>,
}

impl Default for WorldBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldBuilder {
    /// Creates a builder with the default [`WorldConfig`] and no declared types.
    pub fn new() -> Self {
        WorldBuilder {
            config: WorldConfig::default(),
            registry: Registry::new(),
            declarations: Vec::new(),
        }
    }

    /// Sets the entity index and cluster configuration.
    pub fn config(mut self, config: WorldConfig) -> Self {
        self.config = config;
        self
    }

    /// Declares component types in tuple order.
    pub fn types<T: ComponentSet>(mut self) -> Self {
        T::declare(&mut self);
        self
    }

    /// Declares presence-only tag types in tuple order.
    pub fn tags<T: TagSet>(mut self) -> Self {
        T::declare(&mut self);
        self
    }

    /// Builds the world with a sealed, declaration-order type set.
    ///
    /// The registry is populated, the component-column vector and every entity
    /// present-mask width are sized before any chunk exists, and tracking and
    /// hooks start empty.
    ///
    /// # Panics
    ///
    /// Panics on a duplicate declaration or an invalid config, and when all
    /// world ids are live.
    pub fn build(self) -> World {
        self.try_build()
            .expect("world id pool exhausted: no live world id available")
    }

    /// Tries to build the world with a sealed, declaration-order type set.
    ///
    /// Returns [`WorldIdExhausted`] when all world ids are live. A duplicate
    /// declaration or an invalid config still panics.
    ///
    /// # Panics
    ///
    /// Panics on a duplicate declaration or an invalid config.
    pub fn try_build(self) -> Result<World, WorldIdExhausted> {
        self.check_duplicates();
        self.config.validate();
        #[cfg(test)]
        let _acquisition = crate::world_id::lock_world_id_acquisition();
        let id = crate::world_id::acquire_world_id().ok_or(WorldIdExhausted)?;
        Ok(World::from_sealed_parts(id, self.config, self.registry))
    }

    fn declare_component<T: Component>(&mut self) {
        self.registry.register::<T>();
        self.declarations.push(Declaration {
            type_id: TypeId::of::<T>(),
            name: type_name::<T>(),
            kind: DeclarationKind::Types,
        });
    }

    fn declare_tag<T: Tag>(&mut self) {
        self.registry.register_tag::<T>();
        self.declarations.push(Declaration {
            type_id: TypeId::of::<T>(),
            name: type_name::<T>(),
            kind: DeclarationKind::Tags,
        });
    }

    fn check_duplicates(&self) {
        for (index, declaration) in self.declarations.iter().enumerate() {
            for (earlier_index, earlier) in self.declarations[..index].iter().enumerate() {
                if declaration.type_id == earlier.type_id {
                    panic!(
                        "duplicate type {} in WorldBuilder: {} at position {} and {} at position {}",
                        declaration.name,
                        earlier.kind.as_str(),
                        earlier_index,
                        declaration.kind.as_str(),
                        index
                    );
                }
            }
        }
    }
}

impl World {
    /// Creates a builder for a world with a fixed component and tag type set.
    ///
    /// ```
    /// # use nagara_ecs::{Component, World};
    /// # struct Position;
    /// # impl Component for Position {}
    /// let world = World::builder().types::<Position>().build();
    /// ```
    pub fn builder() -> WorldBuilder {
        WorldBuilder::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Component, Tag};

    #[derive(Debug)]
    struct Position;
    impl Component for Position {}

    #[derive(Debug)]
    struct Velocity;
    impl Component for Velocity {}

    #[derive(Debug)]
    struct Health;
    impl Component for Health {}

    #[derive(Debug)]
    struct Player;
    impl Component for Player {}
    impl Tag for Player {}

    #[test]
    fn build_sizes_columns_and_present_masks_before_chunks() {
        let mut world = World::builder()
            .types::<(Position, Velocity, Health)>()
            .tags::<Player>()
            .build();

        assert_eq!(world.component_registry.len(), 4);
        assert_eq!(world.component_columns.len(), 4);
        assert!(world.component_columns.iter().all(|column| column.get().is_none()));
        assert_eq!(world.allocator().mask_words(), 1);
        assert_eq!(world.allocated_chunk_count(), 0);

        let entity = world.spawn_id(());
        assert!(world.is_alive(entity));
        assert_eq!(
            world.allocator().mask_words(),
            1,
            "the first chunk must not resize the present masks"
        );
        assert_eq!(world.allocator().present_mask_words_for(0).count(), 1);
        assert_eq!(world.component_columns.len(), 4);
    }

    #[test]
    fn empty_build_has_no_columns_or_mask_words() {
        let world = World::builder().build();

        assert_eq!(world.component_registry.len(), 0);
        assert_eq!(world.component_columns.len(), 0);
        assert_eq!(world.allocator().mask_words(), 0);
        assert_eq!(world.allocated_chunk_count(), 0);
    }
}
