//! `nagara_ecs` — a zero-dependency inverted-hierarchical-bitmap (IBH) ECS.
//!
//! Features fixed-slot 256-entry component pages, 64-slot block and dense-slice
//! iteration, parallel queries over a persistent worker pool, opt-in change
//! tracking, synchronous lifecycle hooks, placement clustering, and
//! deterministic scheduling.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

mod bundle;
mod entity;
mod parallel;
mod placement;
mod registry;
mod resource;
mod schedule;
mod storage;
mod system;
mod tracking;
mod world;
mod world_id;

pub(crate) mod sealed {
    pub trait QueryData {}
    pub trait RunData {}
    pub trait QueryFilter {}
    pub trait FilterList {}
    pub trait ComponentSet {}
    pub trait TagSet {}
}

pub use bundle::{Bundle, BundleTarget};
pub use entity::{Entity, EntityIndexExhausted, MAX_WORLDS};
pub use placement::{ClusterId, EntityType, EntityTypeId};
pub use registry::{Component, ComponentId, Tag};
pub use resource::Resource;
pub use schedule::{Feature, Schedule, ScheduleError, SetId, SystemConfig, SystemId, SystemSet};
pub use system::{StepInput, System, SystemContext};
pub use tracking::{ChangeTick, ChangeWindow, TrackMask};
pub use world::{
    Added, And, Any, BlockItems, BlockIter, BlockView, Changed, ComponentHook, ComponentHooks,
    ComponentSet, Deleted, DenseIter, Entities, EntityMut, EntityRef, FilterList, HookContext,
    Nothing, Or, ParBlockIter, ParBlockIterMut, ParDenseIter, ParDenseIterMut, ParQueryIter,
    ParQueryIterMut, Query, QueryData, QueryFilter, QueryIter, RunData, RunMeta, TagSet, Tick,
    Unchanged, With, Without, World, WorldBuilder, WorldConfig, WorldStats, query,
};
pub use world_id::{WorldId, WorldIdExhausted};

#[cfg(test)]
extern crate self as nagara_ecs;

#[cfg(test)]
mod regression;
