//! Internal primitive oracles, retained without exposing scalar World access.
//!
//! Public gameplay and extension contracts run separately in `tests/public_api.rs`;
//! world-id exhaustion/leak checks retain their own process isolation.

#![allow(dead_code)] // Private fixture schemas deliberately exercise API subsets.

mod allocator;
mod allocator_edge_cases;
mod batch;
mod block_view;
mod builder;
mod canonical_storage;
mod change_filters;
mod change_tracking;
mod dense_iter;
mod determinism;
mod direct_mutation;
mod entity_identity;
mod hooks;
mod placement;
mod present_mask;
mod present_mask_edge_cases;
mod query_cache;
mod query_filters;
mod query_modifiers;
mod query_mut;
mod query_read;
mod schedule_change_window;
mod schedule_conditions;
mod schedule_executor;
mod schedule_graph;
mod schema_mutation;
mod shape_revision;
mod storage;
mod structural_edits;
mod tags;
mod tick;
