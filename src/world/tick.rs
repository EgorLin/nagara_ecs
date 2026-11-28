/// Simulation step index owned by a [`crate::World`].
///
/// The tick is read-only to systems and advances once at the start of each
/// fixed step. It is not a change age and never replaces `World::instance_id` or
/// `World::structural_revision`.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Tick(u64);

impl Tick {
    /// The authored state before the first step.
    pub const ZERO: Tick = Tick(0);

    /// Raw step index.
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }

    pub(super) fn next(self) -> Tick {
        Tick(
            self.0
                .checked_add(1)
                .expect("simulation tick overflowed u64"),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::Tick;

    #[test]
    fn tick_defaults_to_zero_and_exposes_its_step() {
        assert_eq!(Tick::default(), Tick::ZERO);
        assert_eq!(Tick::ZERO.get(), 0);
        assert_eq!(Tick(7).get(), 7);
    }

    #[test]
    fn tick_is_copy_ord_hash_and_eight_bytes() {
        fn assert_traits<T: Copy + Eq + Ord + std::hash::Hash + Default>() {}

        assert_traits::<Tick>();
        assert_eq!(std::mem::size_of::<Tick>(), 8);

        let tick = Tick(1);
        let copy = tick;
        assert_eq!(tick, copy);
        assert_eq!(Tick(1).cmp(&Tick(2)), Ordering::Less);
    }
}
