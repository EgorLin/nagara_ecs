//! Documented leak behaviour of the process-global `WorldId` pool:
//! "a leaked `World` leaks its id; only `Drop` returns it."
//!
//! Own test binary: after the leak, the pool permanently has `MAX_WORLDS - 1`
//! usable ids, so no other test in this process may assume the full cap.

use nagara_ecs::{World, MAX_WORLDS};

#[test]
fn a_leaked_world_never_returns_its_id() {
    let leaked = World::builder().build();
    let leaked_id = leaked.id();
    std::mem::forget(leaked);

    let mut live = Vec::new();
    while let Ok(world) = World::builder().try_build() {
        live.push(world);
    }
    assert_eq!(
        live.len(),
        MAX_WORLDS as usize - 1,
        "forgetting a world must remove exactly one id from the pool"
    );
    assert!(
        live.iter().all(|world| world.id() != leaked_id),
        "the leaked id must not be handed out while the leak persists"
    );

    // Dropping every world we can still get does not recover the leaked id.
    drop(live);
    let mut again = Vec::new();
    while let Ok(world) = World::builder().try_build() {
        again.push(world);
    }
    assert_eq!(
        again.len(),
        MAX_WORLDS as usize - 1,
        "the leaked id stays lost for the life of the process"
    );
    assert!(again.iter().all(|world| world.id() != leaked_id));
}
