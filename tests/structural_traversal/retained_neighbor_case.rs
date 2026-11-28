use nagara_ecs::With;

#[test]
#[allow(unused_mut)] // The production World fixture still uses exclusive creation.
fn same_block_destroy_and_create_preserve_a_live_neighbor_loan() {
    let mut world = fixture::world();
    let first_id = world.create((Position(10), Active)).id();
    let victim_id = world.create((Position(20), Active)).id();
    assert_eq!(first_id.local_index() / 64, victim_id.local_index() / 64);

    let mut snapshot = world.entities().with_filter::<With<Active>>();
    let mut first = snapshot.next().unwrap();
    assert_eq!(first.id(), first_id);
    let held: &mut Position = first.get_mut::<Position>();

    let mut visited = Vec::new();
    let mut created_ids = None;
    for victim in snapshot {
        visited.push(victim.id());
        assert_eq!(victim.id(), victim_id);
        assert!(victim.despawn());
        assert!(!world.is_alive(victim_id));

        let replacement_id = {
            let replacement = world.create((Position(30), Active));
            assert_eq!(replacement.read::<Position>().0, 30);
            replacement.id()
        };
        assert_eq!(replacement_id.local_index(), victim_id.local_index());
        assert_ne!(replacement_id.generation(), victim_id.generation());
        assert!(world.is_alive(replacement_id));
        assert!(!world.is_alive(victim_id));

        // A matching birth ahead of the cursor distinguishes a snapshot from
        // a live scan that just happens to have passed the reused slot.
        let ahead_id = world.create((Position(40), Active)).id();
        assert!(ahead_id.local_index() > victim_id.local_index());
        assert!(world.is_alive(ahead_id));
        created_ids = Some((replacement_id, ahead_id));

        assert_eq!(held.0, 10);
        held.0 += 1;
    }
    assert_eq!(visited, [victim_id]);
    let (replacement_id, ahead_id) = created_ids.unwrap();

    // The loan has ended, but the entity still owns its slot guard.
    drop(first);
    let observed: Vec<_> = world
        .entities()
        .with_filter::<With<Active>>()
        .map(|entity| (entity.id(), entity.read::<Position>().0))
        .collect();
    assert_eq!(observed, [(first_id, 11), (replacement_id, 30), (ahead_id, 40)]);
}
