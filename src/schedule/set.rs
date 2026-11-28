use super::Schedule;

/// Marker trait for a typed, schedule-local grouping of systems.
pub trait SystemSet: 'static + Send + Sync {}

/// A module that registers its systems, sets, and edges into a schedule.
pub trait Feature {
    /// Registers this feature's content.
    fn register(&mut self, schedule: &mut Schedule);
}
