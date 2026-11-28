mod allocator;
mod layout;
mod lifecycle;

#[cfg(test)]
mod tests;

pub(super) use allocator::EntityAllocator;
pub(crate) use layout::{EntityDirectory, Segment};
pub use lifecycle::WorldStats;
