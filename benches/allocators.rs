/* simplealloc/benches/allocators.rs
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

//! comparison benchmarks against `bumpalo`, the production-grade bump
//! allocator. both libraries are bump allocators with no-op deallocation and
//! bulk reset, so the comparisons are apples to apples:
//!
//! - `raw_alloc`: the pure bump fast path, one `Layout` at a time
//! - `vec_fill`: pushing into an allocator-backed `Vec` (pre-reserved, so no
//!   reallocation noise)
//! - `growth`: allocating past the initial capacity, comparing simplealloc's
//!   doubling regions against bumpalo's chunk growth
//! - `scratch_vs_reset`: reclaiming temporary allocations. simplealloc's scratch
//!   rolls back to a checkpoint; bumpalo 3 has no checkpoint API, so its side
//!   resets the complete bump instead
//!
//! every iteration ends in a reset so the allocator does not fill up across
//! criterion's samples. reset is O(1) for both libraries, so it does not
//! meaningfully pollute the measurements.

use std::alloc::{Allocator, Layout};

use bumpalo::Bump;
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use simplealloc::arena::ArenaAllocator;
use simplealloc::bump::BumpAllocator;
use simplealloc::bump::scratch::ScratchAllocator;

/// items pushed or blocks allocated per measured iteration.
const N: usize = 10_000;
/// number of 4kB blocks used in the growth benchmark (2 MiB total per
/// iteration, well past the first region/chunk).
const GROWTH_BLOCKS: usize = 512;
const GROWTH_LAYOUT: Layout = match Layout::from_size_align(4096, 16) {
    Ok(l) => l,
    Err(_) => panic!(),
};

fn raw_alloc(c: &mut Criterion) {
    let mut group = c.benchmark_group("raw_alloc");
    let layout = Layout::new::<u64>();

    group.bench_function("simplealloc", |b| {
        let mut alloc = BumpAllocator::new_with_bytes(N * 8 + 64).unwrap();
        b.iter(|| {
            for _ in 0..N {
                black_box(alloc.allocate(layout).unwrap());
            }
            alloc.reset();
        });
    });

    group.bench_function("bumpalo", |b| {
        let mut bump = Bump::with_capacity(N * 8 + 64);
        b.iter(|| {
            for _ in 0..N {
                black_box(bump.alloc_layout(layout));
            }
            bump.reset();
        });
    });

    group.finish();
}

fn vec_fill(c: &mut Criterion) {
    // the fill loop is identical on both sides, so LLVM applies the same
    // optimizations to both. absolute times are dominated by the fill; the
    // delta between the two entries is the allocator's share.
    let mut group = c.benchmark_group("vec_fill");

    group.bench_function("simplealloc", |b| {
        let mut alloc = BumpAllocator::new_with_bytes(N * 8 + 64).unwrap();
        b.iter(|| {
            {
                let mut v = Vec::with_capacity_in(N, &alloc);
                for i in 0..N {
                    v.push(i as u64);
                }
                black_box(&v);
            }
            alloc.reset();
        });
    });

    group.bench_function("bumpalo", |b| {
        let mut bump = Bump::with_capacity(N * 8 + 64);
        b.iter(|| {
            {
                let mut v = bumpalo::collections::Vec::with_capacity_in(N, &bump);
                for i in 0..N {
                    v.push(i as u64);
                }
                black_box(&v);
            }
            bump.reset();
        });
    });

    group.finish();
}

fn growth(c: &mut Criterion) {
    let mut group = c.benchmark_group("growth");

    group.bench_function("simplealloc_arena", |b| {
        let mut arena = ArenaAllocator::new().unwrap();
        b.iter(|| {
            for _ in 0..GROWTH_BLOCKS {
                black_box(arena.allocate(GROWTH_LAYOUT).unwrap());
            }
            arena.reset();
        });
    });

    group.bench_function("bumpalo", |b| {
        let mut bump = Bump::new();
        b.iter(|| {
            for _ in 0..GROWTH_BLOCKS {
                black_box(bump.alloc_layout(GROWTH_LAYOUT));
            }
            bump.reset();
        });
    });

    group.finish();
}

fn scratch_vs_reset(c: &mut Criterion) {
    let mut group = c.benchmark_group("scratch_vs_reset");

    group.bench_function("simplealloc_scratch", |b| {
        let alloc = BumpAllocator::new_with_bytes(N * 8 + 64).unwrap();
        b.iter(|| {
            // SAFETY: no other allocation happens through `alloc` while the
            // scratch lives, and the vec is dropped before the scratch.
            let scratch = unsafe { ScratchAllocator::new(&alloc) };
            let mut v = Vec::with_capacity_in(N, &scratch);
            for i in 0..N {
                v.push(i as u64);
            }
            black_box(&v);
        });
    });

    group.bench_function("bumpalo_full_reset", |b| {
        // bumpalo cannot roll back to a checkpoint; reclaiming temporary
        // allocations means resetting the whole bump.
        let mut bump = Bump::with_capacity(N * 8 + 64);
        b.iter(|| {
            {
                let mut v = bumpalo::collections::Vec::with_capacity_in(N, &bump);
                for i in 0..N {
                    v.push(i as u64);
                }
                black_box(&v);
            }
            bump.reset();
        });
    });

    group.finish();
}

criterion_group!(benches, raw_alloc, vec_fill, growth, scratch_vs_reset);
criterion_main!(benches);
