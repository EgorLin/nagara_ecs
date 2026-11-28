# Performance

## Iteration Hierarchy (Fastest to Most Flexible)

1. **`Query::blocks` / `Query::blocks_mut`:** operates directly on 64-slot block masks with `BlockView::for_each` or `runs()`. Zero per-entity branch overhead.
2. **`Query::dense` / `Query::dense_mut`:** yields contiguous `&[T]` / `&mut [T]` slices (`RunData`) per occupied run without crossing holes, ideal for auto-vectorized loops.
3. **`Query::par_*` (`par_dense*`, `par_blocks*`, `par_iter*`):** multi-threaded dispatch over the persistent `std` worker pool with zero timed allocations on `par_*` calls and deterministic `.fold(...)`.
4. **`Query::iter` / `Query::iter_mut`:** ergonomic per-entity iterator supporting `Option<&T>`, `Option<&mut T>`, `Unchanged<T>`, and `Entity`.
5. **`Query::entities`:** exclusive structural traversal yielding birth-fenced `EntityMut` handles (zero heap allocations) when you need to `spawn`/`despawn`/`add`/`delete` mid-loop.

## Fast Queries & Batch Operations

- **Counting matches:** prefer `query::<F>().count(&world)` (`O(blocks)` popcnt) or `query::<F>().exists(&world)` over `iter::<Entity>(&world).count()`.
- **Bulk despawn:** prefer `query::<F>().despawn_batch(&mut world)` over collecting IDs and calling `world.despawn(id)` in a loop — when hooks, tracking, and `Drop` payloads are absent, it clears up to 64 entities per candidate column in one bitwise operation.
- **Prepared `Query<F>` reuse:** bind `let mut q = query::<F>();` across frames (or inside a `System` struct) so resolved component IDs and filter state stay cached.

## Memory & Placement

- **Placement locality:** group entities with different lifecycles or roles into `EntityType`s and `ClusterId`s so queries only touch segments holding relevant entities.
- **Capacity sizing:** set `WorldConfig::entity_capacity` to a multiple of `4096` matching your expected peak entity count to avoid chunk growth churn.
- **Zero-cost untracked types:** change tracking allocates rings only for types opted in via `World::track` / `World::track_tag`.
