use std::sync::{Mutex, OnceLock};
#[cfg(test)]
use std::sync::MutexGuard;

use crate::entity::MAX_WORLDS;

/// Compact identifier for a live [`World`](crate::World) instance.
#[repr(transparent)]
#[derive(Debug, Copy, Clone, PartialEq, Hash, Eq)]
pub struct WorldId(u16);

impl WorldId {
    pub(crate) const fn from_raw(id: u16) -> Self {
        WorldId(id)
    }

    pub(crate) const fn raw(self) -> u16 {
        self.0
    }
}

/// Returned by [`WorldBuilder::try_build`](crate::WorldBuilder::try_build) when all
/// [`MAX_WORLDS`](crate::MAX_WORLDS) ids are live.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct WorldIdExhausted;

pub(crate) fn acquire_world_id() -> Option<WorldId> {
    world_id_pool()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .alloc()
}

pub(crate) fn release_world_id(id: WorldId) {
    world_id_pool()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .release(id);
}

/// Serializes world-id acquisition in test builds.
///
/// Tests that recycle a specific id hold this across the release/re-acquire
/// window so a concurrent world build cannot pop it first.
#[cfg(test)]
pub(crate) fn lock_world_id_acquisition() -> MutexGuard<'static, ()> {
    static ACQUISITION_LOCK: Mutex<()> = Mutex::new(());
    ACQUISITION_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
pub(crate) fn reserve_world_id(id: WorldId) -> bool {
    world_id_pool()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .reserve(id)
}

/// Allocates runtime world-id slots.
///
/// This is an id allocator, not a world registry: it never stores a `World`.
/// A leaked `World` leaks its id; only `Drop` returns it.
pub(crate) struct WorldIdPool {
    free: Vec<u16>,
}

impl WorldIdPool {
    pub(crate) fn new() -> Self {
        WorldIdPool {
            free: (0..MAX_WORLDS as u16).rev().collect(),
        }
    }

    pub(crate) fn alloc(&mut self) -> Option<WorldId> {
        self.free.pop().map(WorldId::from_raw)
    }

    pub(crate) fn release(&mut self, id: WorldId) {
        debug_assert!(!self.free.contains(&id.raw()), "world id released twice");
        self.free.push(id.raw());
    }

    #[cfg(test)]
    pub(crate) fn reserve(&mut self, id: WorldId) -> bool {
        match self.free.iter().position(|&free| free == id.raw()) {
            Some(index) => {
                self.free.swap_remove(index);
                true
            }
            None => false,
        }
    }
}

static WORLD_ID_POOL: OnceLock<Mutex<WorldIdPool>> = OnceLock::new();

fn world_id_pool() -> &'static Mutex<WorldIdPool> {
    WORLD_ID_POOL.get_or_init(|| Mutex::new(WorldIdPool::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_id_pool_caps_at_max_worlds() {
        let mut pool = WorldIdPool::new();
        let mut seen = [false; MAX_WORLDS as usize];

        for _ in 0..MAX_WORLDS {
            let id = pool.alloc().expect("an id below the cap");
            let raw = id.raw() as usize;
            assert!(!seen[raw], "id {raw} was allocated twice");
            seen[raw] = true;
        }

        assert!(pool.alloc().is_none(), "the 257th allocation must fail");
    }

    #[test]
    fn world_id_pool_recycles_released_ids() {
        let mut pool = WorldIdPool::new();
        let id = pool.alloc().expect("an id");
        let raw = id.raw();
        pool.release(id);
        assert_eq!(pool.alloc(), Some(WorldId::from_raw(raw)));
    }

    #[test]
    fn world_id_pool_reserve_is_unique() {
        let mut pool = WorldIdPool::new();
        let id = WorldId::from_raw(7);
        assert!(pool.reserve(id));
        assert!(!pool.reserve(id));
        pool.release(id);
        assert!(pool.reserve(id));
    }
}
