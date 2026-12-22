// Copyright 2026 Cyberus Technology GmbH
//
// SPDX-License-Identifier: Apache-2.0 OR BSD-3-Clause
#![cfg(feature = "backend-bitmap")]

use core::hint::black_box;
use std::num::NonZeroUsize;
use std::time::Duration;

use criterion::{BatchSize, BenchmarkId, Criterion};
use vm_memory::bitmap::AtomicBitmap;

/// 64 GiB of guest memory at 4 KiB pages: a 2 MiB bitmap, larger than a typical L2 cache.
const GUEST_MEM_SIZE: usize = 64 << 30;
const PAGE_SIZE: usize = 4096;

/// Shares of dirty pages, in per mille. Dirty bitmaps of a migrating guest are usually sparse.
const DIRTY_PER_MILLE: [usize; 4] = [0, 1, 5, 10];

/// Returns `count` page indices below `pages`, spread uniformly at random.
///
/// Uses xorshift64 with a fixed seed, so all runs dirty the same pages. A regular stride would
/// let the branch predictor learn the pattern and leave more words non-zero.
fn dirty_pages(pages: usize, count: usize) -> Vec<usize> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..count)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % pages as u64) as usize
        })
        .collect()
}

pub fn benchmark_for_bitmap(c: &mut Criterion) {
    let page_size = NonZeroUsize::new(PAGE_SIZE).unwrap();
    let bitmap = AtomicBitmap::new(GUEST_MEM_SIZE, page_size);

    let mut group = c.benchmark_group("AtomicBitmap::get_and_reset");
    // The defaults in main.rs would take minutes for this group.
    group.sample_size(50);
    group.measurement_time(Duration::from_secs(5));

    for per_mille in DIRTY_PER_MILLE {
        let pages = dirty_pages(bitmap.len(), bitmap.len() * per_mille / 1000);
        let id = format!("{}.{}% dirty", per_mille / 10, per_mille % 10);

        group.bench_function(BenchmarkId::from_parameter(id), |b| {
            // Each call clears the bitmap, so dirty it again before every call.
            b.iter_batched(
                || pages.iter().for_each(|&page| bitmap.set_bit(page)),
                |()| black_box(bitmap.get_and_reset()),
                BatchSize::PerIteration,
            )
        });
    }

    group.finish();
}
