# Changelog

All notable changes to `nagara_ecs` are documented in this file.

## [0.1.0] - 2026-11-28

Initial public release of `nagara_ecs` — a zero-dependency inverted-hierarchical-bitmap (IBH) Entity Component System.

### Highlights
- **Fixed-slot IBH storage:** 4,096-slot chunks, 256-slot immovable `MaybeUninit<T>` pages, 64-slot blocks, lock-free atomic directory lookups, and zero-payload `Tag` bitmaps.
- **Builder-sealed `World`:** type-safe declaration via `WorldBuilder::{types, tags}`, runtime `World::component_id::<T>()`, and `World::stats() -> WorldStats`.
- **Entity-centric access:** 8-byte world-tagged generational `Entity`, `EntityRef`, `EntityMut` (including `set_tag`/`toggle_tag`/`apply_tag` for uninhabited `enum` tags), and birth-fenced `Entities` traversal.
- **Unified `Query<F>`:** per-entity (`iter`/`iter_mut`), contiguous dense slice (`dense`/`dense_mut`), 64-slot block (`blocks`/`blocks_mut`), `exists`, and `O(blocks)` `count`.
- **Parallel queries:** `par_iter*`, `par_dense*`, and `par_blocks*` with `.threads(n)`, `.min_chunks(n)`, `.for_each`, `.for_each_batch`, and deterministic `.fold` over a persistent `std` worker pool.
- **Filter-driven batch operations:** `Query::despawn_batch`, `delete_batch`, `add_batch`, and `set_batch`, with a 64-slot block-mask fast path on `despawn_batch` when hooks, tracking, and `Drop` payloads are absent.
- **Opt-in change tracking:** `TrackMask::{ADDED, CHANGED, DELETED}` with `Added<T>`, `Changed<T>`, `Deleted<T>`, `Unchanged<T>`, `get_mut_untracked`/`write_untracked`, and per-system change windows.
- **Lifecycle & scheduling:** synchronous `ComponentHooks` (`on_add`, `on_replace`, `on_remove`), placement clustering (`ClusterId`, `EntityType`), singleton `Resource`s, and deterministic `Schedule` with `SystemSet`s, `Feature` (`Schedule::add_feature`), and `run_if` conditions.
- **Safety & verification:** sealed internal query/builder traits, `#![deny(unsafe_op_in_unsafe_fn)]`, `#![warn(missing_docs)]`, and Miri-verified unsafe boundaries.
