# Architecture

## 1. Inverted Hierarchical Bitmap (IBH) Geometry

Entity index space is partitioned into fixed power-of-two units:

```mermaid
flowchart LR
    Chunk["Chunk (4,096 slots)"] --> Seg["16 Segments (256 slots / Page<T>)"]
    Seg --> Block["4 Blocks (64 slots / u64 mask)"]
```

- **Block (`64` slots):** one `u64` bitmask word.
- **Segment (`256` slots):** `4` blocks — the unit of component page allocation (`Page<T>`) and placement (`ClusterId × EntityTypeId`).
- **Chunk (`4,096` slots):** `16` segments (`64` blocks) — the unit of `EntityChunk` directory allocation and parallel mutable sharding.

Each `ColumnData<T>` owns a 2-level lock-free append-only `StableSegments<Page<T>>` directory and a `BlockPresence` summary (`not_empty` / `not_full` chunk words) for `O(1)` 64-block skipping. Zero-sized `Tag` types use `TagColumn`, storing presence bitmaps without payload pages.

## 2. Fixed-Slot Pages & Atomic Borrowing

`Page<T>` is an immovable 256-slot `UnsafeCell<[MaybeUninit<T>; 256]>` with a 4-word `present: [AtomicU64; 4]` mask and a packed `state: AtomicU64` (`writers << 32 | readers`) borrow counter.

- Payloads never relocate on `spawn`, `add`, `delete`, or `despawn`.
- Contiguous occupied slot runs expose `&[T]` / `&mut [T]` directly via `Query::dense` / `Query::dense_mut` without crossing holes.
- `Query::entities` yields birth-fenced `EntityMut` handles for immediate in-place structural edits without a command buffer.

## 3. Parallel Queries

`Query::{par_iter*, par_dense*, par_blocks*}` dispatch over a persistent `std` worker pool (`DEFAULT_MAX_THREADS = 8`, caller acts as shard 0):
- Mutable parallel queries shard at **4,096-slot chunk boundaries** so component pages are strictly disjoint across workers.
- Read-only parallel queries shard at **256-slot segment boundaries** for fine-grained load balancing.
- Per-shard change-tracking marks are buffered locally when tracking is active and flushed sequentially on `&mut World` after join (including on unwind).
- `.fold(...)` merges shard results in ascending order for deterministic reductions.

## 4. Wide Registries & Batch Despawn

- For narrow registries (`<= 64` types), each segment maintains a single `u64` component-presence shortlist word.
- For wide registries (`> 64` types), `EntityAllocator` maintains per-64-slot-block `present_masks` (`BLOCKS_PER_CHUNK * words`), pre-checks `BlockPresence` before page lookup, and prunes emptied block bits.
- `Query<F>::despawn_batch(&mut world)` uses a 64-slot block-mask fast path (`World::despawn_block` → `Column::clear_block_no_drop`) whenever hooks, tracking, and `Drop` components are absent, falling back to ordinary per-entity deletion otherwise.
