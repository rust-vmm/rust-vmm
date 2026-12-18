// Copyright 2026 Amazon.com, Inc. or its affiliates. All Rights Reserved.
//
// SPDX-License-Identifier: Apache-2.0 OR BSD-3-Clause

use core::hint::black_box;
use std::num::NonZeroUsize;

pub use criterion::Criterion;
use vm_memory::bitmap::AtomicBitmap;

const PAGE_SIZE: usize = 0x1000;
const BITMAP_SIZE: usize = 1 << 30;

pub fn benchmark_for_bitmap(c: &mut Criterion) {
    let bitmap = AtomicBitmap::new(BITMAP_SIZE, NonZeroUsize::new(PAGE_SIZE).unwrap());

    // Start at the second page so that a range of 64 pages spans two words.
    for pages in [1, 2, 16, 64, 256, 4096] {
        c.bench_function(
            &format!("AtomicBitmap::set_addr_range_{pages}_pages"),
            |b| {
                b.iter(|| bitmap.set_addr_range(black_box(PAGE_SIZE), black_box(pages * PAGE_SIZE)))
            },
        );
    }
}
