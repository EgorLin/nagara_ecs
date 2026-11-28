use crate::world_id::WorldId;

/// Maximum number of concurrent [`World`](crate::World) instances in a process.
pub const MAX_WORLDS: u32 = 256;
pub(crate) const WORLD_BITS: u32 = 8;
pub(crate) const LOCAL_BITS: u32 = 32 - WORLD_BITS;
pub(crate) const LOCAL_MASK: u32 = (1 << LOCAL_BITS) - 1;

/// World-tagged generational handle to an entity slot.
#[derive(Debug, Copy, Clone, PartialEq, Hash, Eq)]
pub struct Entity {
    index: u32,
    generation: u32
}

/// Returned when the entity index space has no free non-retired slot and no
/// chunk can be allocated.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct EntityIndexExhausted;

impl Entity {
    /// Builds an entity handle from a world id, 24-bit local index, and generation.
    pub fn new(world: WorldId, local_index: u32, generation: u32) -> Self {
        Entity {
            index: pack_index(world, local_index),
            generation,
        }
    }

    /// Builds an entity from a world id and local index the caller has already
    /// validated.
    ///
    /// Debug builds assert both bounds; release builds emit no checks.
    #[inline]
    pub(crate) fn new_unchecked(world: WorldId, local_index: u32, generation: u32) -> Self {
        debug_assert!(
            (world.raw() as u32) < MAX_WORLDS,
            "world id {} is out of range (max {})",
            world.raw(),
            MAX_WORLDS - 1
        );
        debug_assert!(
            local_index <= LOCAL_MASK,
            "local index {} exceeds LOCAL_MASK ({})",
            local_index,
            LOCAL_MASK
        );
        Entity {
            index: pack_index_unchecked(world, local_index),
            generation,
        }
    }

    /// Returns the world identifier encoded in this handle.
    pub fn world_id(self) -> WorldId {
        WorldId::from_raw((self.index >> LOCAL_BITS) as u16)
    }

    /// Returns the 24-bit local slot index within the owning world.
    pub fn local_index(self) -> u32 {
        self.index & LOCAL_MASK
    }

    /// Returns the 32-bit slot generation.
    pub fn generation(self) -> u32 {
        self.generation
    }

    /// Encodes this handle into a 64-bit integer.
    pub fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    /// Decodes a handle previously created by [`Entity::to_bits`].
    pub fn from_bits(bits: u64) -> Self {
        Entity {
            index: bits as u32,
            generation: (bits >> 32) as u32,
        }
    }
}

fn pack_index(world: WorldId, local_index: u32) -> u32 {
    assert!(
        (world.raw() as u32) < MAX_WORLDS,
        "world id {} is out of range (max {})",
        world.raw(),
        MAX_WORLDS - 1
    );
    assert!(
        local_index <= LOCAL_MASK,
        "local index {} exceeds LOCAL_MASK ({})",
        local_index,
        LOCAL_MASK
    );
    pack_index_unchecked(world, local_index)
}

#[inline]
fn pack_index_unchecked(world: WorldId, local_index: u32) -> u32 {
    ((world.raw() as u32) << LOCAL_BITS) | local_index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_handle_is_equal() {
        assert_eq!(
            Entity::new(WorldId::from_raw(0), 3, 1),
            Entity::new(WorldId::from_raw(0), 3, 1)
        );
    }

    #[test]
    fn different_generation_is_not_equal() {
        assert_ne!(
            Entity::new(WorldId::from_raw(0), 3, 1),
            Entity::new(WorldId::from_raw(0), 3, 2)
        );
    }

    #[test]
    fn different_index_is_not_equal() {
        assert_ne!(
            Entity::new(WorldId::from_raw(0), 3, 1),
            Entity::new(WorldId::from_raw(0), 4, 1)
        );
    }

    #[test]
    fn different_world_is_not_equal() {
        assert_ne!(
            Entity::new(WorldId::from_raw(0), 3, 1),
            Entity::new(WorldId::from_raw(1), 3, 1)
        );
    }

    #[test]
    fn entity_is_eight_bytes() {
        assert_eq!(std::mem::size_of::<Entity>(), 8);
    }

    #[test]
    fn world_id_is_two_bytes() {
        assert_eq!(std::mem::size_of::<WorldId>(), 2);
    }

    #[test]
    fn entity_bits_round_trip_for_boundary_values() {
        for world in [0u16, 1, 255] {
            let world = WorldId::from_raw(world);
            for local in [0, LOCAL_MASK] {
                for generation in [0, 1, u32::MAX] {
                    let entity = Entity::new(world, local, generation);
                    assert_eq!(entity.world_id(), world);
                    assert_eq!(entity.local_index(), local);
                    assert_eq!(entity.generation(), generation);
                    assert_eq!(Entity::from_bits(entity.to_bits()), entity);
                }
            }
        }
    }

    #[test]
    fn unchecked_matches_new_for_boundary_valid_inputs() {
        for world in [0u16, 1, MAX_WORLDS as u16 - 1] {
            let world = WorldId::from_raw(world);
            for local in [0, 1, LOCAL_MASK - 1, LOCAL_MASK] {
                for generation in [0, 1, u32::MAX] {
                    assert_eq!(
                        Entity::new_unchecked(world, local, generation),
                        Entity::new(world, local, generation)
                    );
                }
            }
        }
    }

    #[test]
    #[should_panic]
    fn local_index_above_mask_is_rejected() {
        Entity::new(WorldId::from_raw(0), LOCAL_MASK + 1, 0);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn world_index_at_max_worlds_is_rejected() {
        // `MAX_WORLDS` is the exclusive bound, not a valid world id.
        Entity::new(WorldId::from_raw(MAX_WORLDS as u16), 0, 0);
    }

    #[test]
    fn world_id_255_is_the_last_encodable_world() {
        let entity = Entity::new(WorldId::from_raw(255), LOCAL_MASK, u32::MAX);
        assert_eq!(entity.world_id(), WorldId::from_raw(255));
        assert_eq!(entity.local_index(), LOCAL_MASK);
        assert_eq!(entity.generation(), u32::MAX);
        assert_eq!(entity.to_bits(), u64::MAX);
        assert_eq!(Entity::from_bits(u64::MAX), entity);
    }
}
