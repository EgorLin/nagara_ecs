# Features

| Feature | Summary | Guide |
|---|---|---|
| **World** | Builder-sealed world instances, config, steps, `WorldStats` | [World](features/world.md) |
| **Entity** | 8-byte world-tagged generational `Entity`, `EntityRef`/`EntityMut`, birth-fenced `Entities` | [Entity](features/entity.md) |
| **Component** | `Component`, `Bundle`, custom `BundleTarget`, synchronous `ComponentHooks` | [Component](features/component.md) |
| **Tag** | Zero-payload presence bitmaps including uninhabited `enum` tags | [Tag](features/tag.md) |
| **Query** | `With`/`Without`/`Any`/`And`/`Or`, `iter`/`dense`/`blocks`/`par_*`, filter-driven batch ops | [Query](features/query.md) |
| **Change Tracking** | Opt-in `TrackMask`, `Added`/`Changed`/`Deleted`/`Unchanged`, `ChangeWindow` | [Change Tracking](features/tracking.md) |
| **Placement** | `ClusterId` and `EntityType` segment partitioning | [Placement](features/placement.md) |
| **Resources** | Typed singleton values on `World` | [Resources](features/resources.md) |
| **Schedule** | Deterministic DAG `Schedule`, `System`, `SystemSet`, `Feature`, `run_if` | [Schedule](features/schedule.md) |
