# Change Tracking

Change tracking is **opt-in per declared component or tag** and zero-cost for untracked types.

## Enabling Tracking

```rust
use nagara_ecs::{TrackMask, World};

world.track::<Position>(TrackMask::ADDED | TrackMask::CHANGED);
world.track_tag::<Enemy>(TrackMask::ADDED | TrackMask::DELETED);
```

- Tags support `ADDED` and `DELETED` only (`TrackMask::CHANGED` is rejected because tags have no payload).
- Query `world.is_tracked::<T>()`.

## Step Window (`begin_step` / `end_step`)

```rust
world.begin_step();
// writes here stamp the current change_tick
world.entity_mut(e).unwrap().write::<Position>().0 += 1.0;
world.end_step();

// Query filters observe (visible - 1, visible]
for pos in query::<Changed<Position>>().iter::<&Position>(&world) {
    // ...
}
```

- Calling `end_step()` commits the step's writes as visible.
- `Schedule::run` manages `begin_step()`, `end_step()`, and per-system `ChangeWindow` cursors automatically so each system observes every change since its previous run (even if disabled or skipped by `run_if` for several steps).

## Point Checks & Untracked Writes

- `world.has_added::<T>(entity)`, `world.has_changed::<T>(entity)`, `world.has_deleted::<T>(entity)`.
- Use `entity_mut.get_mut_untracked::<T>()`, `entity_mut.write_untracked::<T>()`, or query data `Unchanged<T>` to mutate a component **without** stamping `Changed`.
- Change history retains up to 64 ticks (`CHANGE_RETENTION`). `ChangeWindow::missed()` reports if an inactive reader fell behind the 64-tick window.
