/// Marker trait for singleton values stored on a [`World`](crate::World).
pub trait Resource: 'static + Send + Sync {}
