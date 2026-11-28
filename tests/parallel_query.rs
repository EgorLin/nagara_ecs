use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagara_ecs::{
    Added, Any, Changed, Component, Entity, TrackMask, With, Without, World, WorldConfig, query,
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pos(f32);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Vel(f32);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Marker;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Frozen;

impl Component for Pos {}
impl Component for Vel {}
impl Component for Marker {}
impl Component for Frozen {}

fn multi_chunk_world(chunks: usize) -> World {
    let capacity = (chunks.max(1)) * 4096;
    World::builder()
        .config(WorldConfig {
            entity_capacity: capacity,
            base_clusters: 1,
        })
        .types::<(Pos, Vel, Marker, Frozen)>()
        .build()
}

fn populate_chunks(chunks: usize, with_holes: bool) -> (World, Vec<Entity>) {
    let mut world = multi_chunk_world(chunks);
    let total = chunks * 4096;
    let mut entities = Vec::with_capacity(total);
    for i in 0..total {
        let pos = Pos(i as f32);
        let vel = Vel((i % 17) as f32 + 1.0);
        let e = match (i % 3 == 0, i % 5 == 0) {
            (true, true) => world.spawn_id((pos, vel, Marker, Frozen)),
            (true, false) => world.spawn_id((pos, vel, Marker)),
            (false, true) => world.spawn_id((pos, vel, Frozen)),
            (false, false) => world.spawn_id((pos, vel)),
        };
        entities.push(e);
    }
    if with_holes {
        for (i, &e) in entities.iter().enumerate() {
            if i % 4 == 1 {
                assert!(world.despawn(e));
            }
        }
    }
    (world, entities)
}

#[test]
fn empty_and_single_chunk_worlds_match_sequential() {
    let mut empty = multi_chunk_world(1);
    let mut q = query::<()>();
    let count = AtomicUsize::new(0);
    q.par_iter::<(&Pos, &Vel)>(&empty).for_each(|_| {
        count.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert_eq!(
        q.par_iter::<(&Pos, &Vel)>(&empty)
            .fold(|| 7usize, |acc, (p, _)| acc + p.0 as usize, |a, b| a + b),
        7
    );
    q.par_dense_mut::<(&mut Pos, &Vel)>(&mut empty)
        .for_each(|_meta, (ps, vs)| {
            for (p, v) in ps.iter_mut().zip(vs) {
                p.0 += v.0;
            }
        });
    assert_eq!(
        q.par_blocks::<&Pos>(&empty)
            .fold(|| 42usize, |acc, b| acc + b.len() as usize, |a, b| a + b),
        42
    );

    let (single, _) = populate_chunks(1, true);
    let mut q_single = query::<()>();
    let expected: f64 = q_single
        .iter::<(&Pos, &Vel)>(&single)
        .map(|(p, v)| (p.0 + v.0) as f64)
        .sum();
    let got = q_single.par_iter::<(&Pos, &Vel)>(&single).fold(
        || 0.0f64,
        |acc, (p, v)| acc + (p.0 + v.0) as f64,
        |a, b| a + b,
    );
    assert_eq!(got, expected);
}

#[test]
fn all_six_par_handles_match_sequential_on_sparse_multi_chunk_world() {
    let (mut par_world, _) = populate_chunks(6, true);
    let (mut seq_world, _) = populate_chunks(6, true);

    let mut q_par = query::<()>();
    let mut q_seq = query::<()>();

    // 1. par_iter_mut::for_each vs iter_mut
    for (p, v) in q_seq.iter_mut::<(&mut Pos, &Vel)>(&mut seq_world) {
        p.0 += v.0;
    }
    q_par
        .par_iter_mut::<(&mut Pos, &Vel)>(&mut par_world)
        .for_each(|(p, v)| p.0 += v.0);

    // 2. par_dense_mut::for_each_batch vs dense_mut
    for (_meta, (ps, vs)) in q_seq.dense_mut::<(&mut Pos, &Vel)>(&mut seq_world) {
        for (p, v) in ps.iter_mut().zip(vs) {
            p.0 *= v.0;
        }
    }
    q_par
        .par_dense_mut::<(&mut Pos, &Vel)>(&mut par_world)
        .for_each_batch(|batch| {
            for (_meta, (ps, vs)) in batch {
                for (p, v) in ps.iter_mut().zip(vs) {
                    p.0 *= v.0;
                }
            }
        });

    // 3. par_blocks_mut::for_each vs blocks_mut
    for mut block in q_seq.blocks_mut::<(&mut Pos, &Vel)>(&mut seq_world) {
        for (p, v) in block.iter() {
            p.0 += v.0 * 0.5;
        }
    }
    q_par
        .par_blocks_mut::<(&mut Pos, &Vel)>(&mut par_world)
        .for_each(|mut block| {
            for (p, v) in block.iter() {
                p.0 += v.0 * 0.5;
            }
        });

    // Compare every element via sequential + parallel read paths.
    let seq_vals: Vec<(u32, u32, f32)> = q_seq
        .iter::<(Entity, &Pos)>(&seq_world)
        .map(|(e, p)| (e.local_index(), e.generation(), p.0))
        .collect();
    let par_vals: Vec<(u32, u32, f32)> = q_par
        .par_iter::<(Entity, &Pos)>(&par_world)
        .fold(
            Vec::new,
            |mut acc, (e, p)| {
                acc.push((e.local_index(), e.generation(), p.0));
                acc
            },
            |mut a, b| {
                a.extend(b);
                a
            },
        );
    assert_eq!(par_vals, seq_vals);

    // Check par_dense::fold and par_blocks::fold
    let dense_sum = q_par.par_dense::<(&Pos, &Vel)>(&par_world).fold(
        || 0.0f64,
        |mut acc, _meta, (ps, vs)| {
            for (p, v) in ps.iter().zip(vs) {
                acc += (p.0 + v.0) as f64;
            }
            acc
        },
        |a, b| a + b,
    );
    let block_sum = q_par.par_blocks::<(&Pos, &Vel)>(&par_world).fold(
        || 0.0f64,
        |mut acc, mut block| {
            for (p, v) in block.iter() {
                acc += (p.0 + v.0) as f64;
            }
            acc
        },
        |a, b| a + b,
    );
    let seq_sum: f64 = q_seq
        .iter::<(&Pos, &Vel)>(&seq_world)
        .map(|(p, v)| (p.0 + v.0) as f64)
        .sum();
    assert!((dense_sum - seq_sum).abs() < 1e-3);
    assert!((block_sum - seq_sum).abs() < 1e-3);
}

#[test]
fn fold_order_is_deterministic_across_thread_counts() {
    let (world, _) = populate_chunks(8, true);
    let mut q = query::<()>();

    let seq_ids: Vec<Entity> = q.iter::<Entity>(&world).collect();
    assert!(!seq_ids.is_empty());

    for threads in [0usize, 1, 2, 4, 8] {
        for _ in 0..3 {
            let par_ids = q
                .par_iter::<Entity>(&world)
                .threads(threads)
                .min_chunks(2)
                .fold(
                    Vec::new,
                    |mut acc, e| {
                        acc.push(e);
                        acc
                    },
                    |mut a, b| {
                        a.extend(b);
                        a
                    },
                );
            assert_eq!(par_ids, seq_ids, "order mismatch for threads={threads}");
        }
    }
}

#[test]
fn actually_executes_on_multiple_threads_when_available() {
    let avail = std::thread::available_parallelism().map_or(1, |n| n.get());
    if avail < 2 {
        return;
    }

    let (world, _) = populate_chunks(8, false);
    let mut q = query::<()>();
    let seen = Mutex::new(HashSet::new());

    q.par_iter::<&Pos>(&world)
        .threads(4)
        .min_chunks(2)
        .for_each_batch(|iter| {
            let tid = std::thread::current().id();
            seen.lock().unwrap().insert(tid);
            assert!(iter.count() > 0);
        });

    assert!(
        seen.into_inner().unwrap().len() >= 2,
        "expected multiple threads to execute shards"
    );

    // Also verify single-chunk segment-level splitting across threads.
    let (mut single_chunk, _) = populate_chunks(1, true);
    single_chunk.track::<Pos>(TrackMask::CHANGED);
    single_chunk.begin_step();
    let mut q_single = query::<()>();
    let expected: Vec<f32> = q_single
        .iter::<(&Pos, &Vel)>(&single_chunk)
        .map(|(p, v)| p.0 + v.0)
        .collect();
    let single_seen = Mutex::new(HashSet::new());
    q_single
        .par_iter_mut::<(&mut Pos, &Vel)>(&mut single_chunk)
        .min_chunks(1)
        .threads(4)
        .for_each(|(p, v)| {
            single_seen.lock().unwrap().insert(std::thread::current().id());
            p.0 += v.0;
        });
    single_chunk.end_step();
    assert!(single_seen.into_inner().unwrap().len() >= 2);
    let actual: Vec<f32> = q_single.iter::<&Pos>(&single_chunk).map(|p| p.0).collect();
    assert_eq!(actual, expected);
    let mut q_changed = query::<Changed<Pos>>();
    assert_eq!(q_changed.iter::<Entity>(&single_chunk).count(), expected.len());
}

#[test]
fn mutable_parallel_queries_record_change_tracking_correctly() {
    let mut world = multi_chunk_world(4);
    world.track::<Pos>(TrackMask::CHANGED);

    // Populate chunk 0 and chunk 2 only; leave chunk 1 & 3 empty, and give
    // chunk 0 Frozen so only chunk 2 matches Without<Frozen>.
    let mut chunk0_entities = Vec::new();
    let mut chunk2_entities = Vec::new();
    for i in 0..(4 * 4096) {
        let chunk = i / 4096;
        if chunk == 0 {
            let e = world.spawn_id((Pos(1.0), Frozen));
            chunk0_entities.push(e);
        } else if chunk == 2 {
            let e = world.spawn_id((Pos(2.0),));
            chunk2_entities.push(e);
        } else {
            let _ = world.spawn_id(());
        }
    }

    // Step 1: par_iter_mut
    world.begin_step();
    let mut q = query::<Without<Frozen>>();
    q.par_iter_mut::<&mut Pos>(&mut world)
        .min_chunks(1)
        .threads(4)
        .for_each(|p| p.0 += 10.0);
    world.end_step();

    let mut q_changed = query::<Changed<Pos>>();
    let changed: Vec<Entity> = q_changed.iter::<Entity>(&world).collect();
    assert_eq!(changed, chunk2_entities);

    // Step 2: par_dense_mut
    world.begin_step();
    q.par_dense_mut::<&mut Pos>(&mut world)
        .min_chunks(1)
        .threads(4)
        .for_each(|_meta, ps| {
            for p in ps {
                p.0 += 5.0;
            }
        });
    world.end_step();
    assert_eq!(q_changed.iter::<Entity>(&world).collect::<Vec<_>>(), chunk2_entities);

    // Step 3: par_blocks_mut
    world.begin_step();
    q.par_blocks_mut::<&mut Pos>(&mut world)
        .min_chunks(1)
        .threads(4)
        .for_each(|mut block| {
            for p in block.iter() {
                p.0 += 1.0;
            }
        });
    world.end_step();
    assert_eq!(q_changed.iter::<Entity>(&world).collect::<Vec<_>>(), chunk2_entities);
}

#[test]
fn filters_and_config_overrides_work() {
    let (mut world, _) = populate_chunks(4, true);
    world.track::<Pos>(TrackMask::ADDED);
    world.begin_step();
    let fresh = world.spawn_id((Pos(999.0), Vel(1.0), Marker));
    world.end_step();

    let mut q_with = query::<(With<Marker>, Without<Frozen>)>();
    let expected: Vec<Entity> = q_with.iter::<Entity>(&world).collect();
    let got = q_with
        .par_iter::<Entity>(&world)
        .threads(0)
        .min_chunks(usize::MAX)
        .fold(
            Vec::new,
            |mut acc, e| {
                acc.push(e);
                acc
            },
            |mut a, b| {
                a.extend(b);
                a
            },
        );
    assert_eq!(got, expected);

    let mut q_any = query::<Any<(Marker, Frozen)>>();
    let any_expected = q_any.iter::<&Pos>(&world).count();
    let any_got = q_any.par_iter::<&Pos>(&world).fold(
        || 0usize,
        |acc, _| acc + 1,
        |a, b| a + b,
    );
    assert_eq!(any_got, any_expected);

    let mut q_added = query::<Added<Pos>>();
    let added_got = q_added.par_iter::<Entity>(&world).fold(
        Vec::new,
        |mut acc, e| {
            acc.push(e);
            acc
        },
        |mut a, b| {
            a.extend(b);
            a
        },
    );
    assert_eq!(added_got, vec![fresh]);
}

#[test]
fn nested_parallel_queries_do_not_deadlock() {
    let (outer_world, _) = populate_chunks(4, false);
    let (inner_world, _) = populate_chunks(3, false);

    let mut q_outer = query::<()>();
    let inner_expected: usize = query::<()>().iter::<&Pos>(&inner_world).count();

    let total = q_outer.par_iter::<&Pos>(&outer_world).fold(
        || 0usize,
        |acc, _| acc + 1,
        |a, b| a + b,
    );
    assert_eq!(total, 4 * 4096);

    let hits = AtomicUsize::new(0);
    q_outer
        .par_iter::<&Pos>(&outer_world)
        .for_each_batch(|outer_iter| {
            let outer_count = outer_iter.count();
            let mut q_inner = query::<()>();
            let inner_count = q_inner.par_iter::<&Pos>(&inner_world).fold(
                || 0usize,
                |acc, _| acc + 1,
                |a, b| a + b,
            );
            assert_eq!(inner_count, inner_expected);
            hits.fetch_add(outer_count, Ordering::Relaxed);
        });
    assert_eq!(hits.load(Ordering::Relaxed), 4 * 4096);
}

#[test]
fn panic_in_par_iter_mut_propagates_flushes_marks_and_recovers_pool() {
    let mut world = multi_chunk_world(4);
    world.track::<Pos>(TrackMask::CHANGED);
    world.begin_step();
    for chunk in 0..4 {
        let e = world.spawn_id((Pos(chunk as f32),));
        let _ = e;
        for _ in 1..4096 {
            let _ = world.spawn_id(());
        }
    }
    world.end_step();

    world.begin_step();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut q = query::<()>();
        q.par_iter_mut::<(Entity, &mut Pos)>(&mut world)
            .threads(4)
            .min_chunks(2)
            .for_each(|(e, p)| {
                p.0 += 100.0;
                if e.local_index() == 2 * 4096 {
                    panic!("intentional worker panic");
                }
            });
    }));
    assert!(res.is_err());
    world.end_step();

    // Pool must remain functional after panic, and chunk 0..=2 marks were flushed.
    let mut q_changed = query::<Changed<Pos>>();
    let changed_count = q_changed.par_iter::<&Pos>(&world).fold(
        || 0usize,
        |acc, _| acc + 1,
        |a, b| a + b,
    );
    assert!(changed_count >= 1);
}

#[test]
#[should_panic(expected = "read-only query data")]
fn par_iter_rejects_mutable_query_data() {
    let world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_iter::<&mut Pos>(&world);
}

#[test]
#[should_panic(expected = "read-only query data")]
fn par_dense_rejects_mutable_query_data() {
    let world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_dense::<&mut Pos>(&world);
}

#[test]
#[should_panic(expected = "read-only query data")]
fn par_blocks_rejects_mutable_query_data() {
    let world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_blocks::<&mut Pos>(&world);
}

#[test]
#[should_panic]
fn par_iter_mut_rejects_conflicting_writes() {
    let mut world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_iter_mut::<(&mut Pos, &mut Pos)>(&mut world);
}

#[test]
#[should_panic]
fn par_dense_mut_rejects_read_write_alias() {
    let mut world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_dense_mut::<(&Pos, &mut Pos)>(&mut world);
}

#[test]
#[should_panic]
fn par_blocks_mut_rejects_read_write_alias() {
    let mut world = multi_chunk_world(1);
    let mut q = query::<()>();
    let _ = q.par_blocks_mut::<(&Pos, &mut Pos)>(&mut world);
}
