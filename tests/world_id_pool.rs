//! Process-global `WorldId` pool behaviour.
//!
//! This lives in its own test binary with a single test: exhausting the pool
//! makes `WorldBuilder::build` panic for every other caller, so the test must
//! not share the process with parallel `WorldBuilder::try_build` users. Cargo
//! runs test targets one at a time, so the library unit tests have finished by
//! the time this runs.
//! If that ever changes, run this target alone:
//!
//! ```sh
//! cargo test -p nagara_ecs --test world_id_pool -- --test-threads=1
//! ```

use nagara_ecs::{World, MAX_WORLDS};

#[test]
fn try_build_exhausts_at_max_worlds_and_drop_recycles_ids() {
    let mut live = Vec::new();
    while let Ok(world) = World::builder().try_build() {
        live.push(world);
    }

    assert_eq!(
        live.len(),
        MAX_WORLDS as usize,
        "the pool must hand out exactly MAX_WORLDS ids"
    );

    // Every id is distinct while all worlds are live.
    for (i, a) in live.iter().enumerate() {
        for b in &live[i + 1..] {
            assert_ne!(a.id(), b.id(), "two live worlds share a world id");
        }
    }

    // Releasing one id makes exactly that id available again.
    let released = live.pop().expect("at least one world").id();
    let recycled = World::builder().try_build().expect("one dropped world frees one id");
    assert_eq!(recycled.id(), released, "the freed id must be the one recycled");

    // The pool is exhausted again; releasing everything restores the full cap.
    drop(recycled);
    assert_eq!(
        World::builder().try_build().expect("the recycled id is free again").id(),
        released
    );
    // The temporary above is dropped immediately, but its id is reused below.
    drop(live);
    let after = World::builder().try_build().expect("all ids were released on drop");
    drop(after);
}
