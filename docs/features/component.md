# Component & Lifecycle Hooks

## Defining Components

Any `'static + Send + Sync` type can implement `Component`:

```rust
use nagara_ecs::Component;

#[derive(Debug, Clone, Copy)]
struct Health(i32);
impl Component for Health {}
```

Components are stored in immovable 256-slot pages (`Page<T>`). A component never moves in memory when other components are added or removed.

## Bundles

Tuples up to 12 elements implement `Bundle` automatically. For larger or custom compound types, implement `Bundle` using `BundleTarget`:

```rust
use nagara_ecs::{Bundle, BundleTarget};

struct ActorBundle {
    pos: Position,
    hp: Health,
}

impl Bundle for ActorBundle {
    fn write(self, target: &mut BundleTarget<'_>) {
        target.set(self.pos);
        target.set(self.hp);
    }
}
```

`BundleTarget` restricts custom bundles to writing only the newly created entity.

## Synchronous Lifecycle Hooks

Register `ComponentHooks` on a declared component type to react to additions, replacements, and removals:

```rust
use nagara_ecs::{ComponentHooks, HookContext};

fn on_add(ctx: &mut HookContext<'_>) {
    let hp = ctx.read::<Health>().0;
    println!("spawned with hp={hp} on {:?}", ctx.id());
}

fn on_replace(ctx: &mut HookContext<'_>) {
    println!("replacing Health on {:?}", ctx.id());
}

fn on_remove(ctx: &mut HookContext<'_>) {
    // Note: on_remove runs after the payload has been cleared.
    println!("removed Health from {:?}", ctx.id());
}

world.register_hooks::<Health>(
    ComponentHooks::new()
        .on_add(on_add)
        .on_replace(on_replace)
        .on_remove(on_remove),
);
```

`HookContext` provides restricted synchronous access to the event entity (`id`, `is_alive`, `has`, `get`, `read`, `set`, `delete`, `despawn`) plus `spawn_id`, without exposing `&mut World` or arbitrary neighbor entities.

> [!NOTE]
> `on_remove` runs after the slot's component value has been dropped/cleared, so `ctx.get::<T>()` returns `None` for the removed component inside `on_remove`.

## `Drop` & Unwind Safety

Components with `Drop` are dropped exactly once on removal, replacement, despawn, or `World::drop`. If a `Drop` implementation panics during `despawn`, `nagara_ecs` ensures the slot is released and remaining columns are still cleaned up before unwinding continues.
