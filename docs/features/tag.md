# Tag

A `Tag` is a zero-sized `Component` stored as presence bitmaps only — no data pages are allocated.

## Declaring & Setting Tags

Tags work with both unit structs and uninhabited `enum` markers:

```rust
use nagara_ecs::{Component, Tag, World};

struct Enemy;
impl Component for Enemy {}
impl Tag for Enemy {}

enum Frozen {}
impl Component for Frozen {}
impl Tag for Frozen {}

let mut world = World::builder()
    .tags::<(Enemy, Frozen)>()
    .build();

let mut e = world.spawn(());
e.set(Enemy);            // unit-struct tag
e.set_tag::<Frozen>();   // works for uninhabited enum tags too
e.toggle_tag::<Frozen>(); // returns true if added, false if removed
e.apply_tag::<Frozen>(true);
e.delete::<Enemy>();
```

Tags must be declared via `WorldBuilder::tags::<...>()` (not `types::<...>()`).

## Querying Tags

Tags are **filter-only**: use `With`, `Without`, `Any`, `And`, `Or`, `Added`, and `Deleted` to filter entities by tag presence:

```rust
for entity in query::<(With<Enemy>, Without<Frozen>)>().iter::<Entity>(&world) {
    // ...
}
```

Borrowing a tag as query data (`&Frozen`, `&mut Frozen`, `Option<&Frozen>`) is rejected in debug builds because tags have no payload storage.
