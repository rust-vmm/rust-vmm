// Copyright (C) 2020 Alibaba Cloud Computing. All rights reserved.
//
// SPDX-License-Identifier: Apache-2.0 OR BSD-3-Clause
#![cfg(feature = "backend-mmap")]

use core::hint::black_box;
pub use criterion::Criterion;

use std::sync::atomic::Ordering;

use vm_memory::bitmap::Bitmap;
use vm_memory::{Bytes, GuestAddress, GuestMemoryBackend, GuestMemoryMmap};

const REGION_SIZE: usize = 0x10_0000;
const REGIONS_COUNT: u64 = 256;

pub fn benchmark_for_guest_memory(c: &mut Criterion) {
    benchmark_find_region(c);
    benchmark_small_accesses(c);
}

fn find_region<B>(mem: &GuestMemoryMmap<B>)
where
    B: Bitmap + 'static,
{
    for i in 0..REGIONS_COUNT {
        let _ = mem
            .find_region(black_box(GuestAddress(i * REGION_SIZE as u64)))
            .unwrap();
    }
}

fn benchmark_find_region(c: &mut Criterion) {
    let memory = super::create_guest_memory_mmap(REGION_SIZE, REGIONS_COUNT);

    c.bench_function("find_region", |b| {
        b.iter(|| find_region(black_box(&memory)))
    });
}

// Small `Bytes<GuestAddress>` accesses that each lie within a single region, as done e.g. by
// virtio queue implementations for ring indices and descriptors. One access per region, so the
// region lookup is part of every access.
fn benchmark_small_accesses(c: &mut Criterion) {
    let memory = super::create_guest_memory_mmap(REGION_SIZE, REGIONS_COUNT);
    let addr = |i: u64| GuestAddress(i * REGION_SIZE as u64 + 0x100);

    c.bench_function("load_u16", |b| {
        b.iter(|| {
            for i in 0..REGIONS_COUNT {
                let _: u16 = memory.load(black_box(addr(i)), Ordering::Acquire).unwrap();
            }
        })
    });
    c.bench_function("store_u16", |b| {
        b.iter(|| {
            for i in 0..REGIONS_COUNT {
                memory
                    .store(black_box(i as u16), black_box(addr(i)), Ordering::Release)
                    .unwrap();
            }
        })
    });
    c.bench_function("read_obj_16b", |b| {
        b.iter(|| {
            for i in 0..REGIONS_COUNT {
                let _: [u64; 2] = memory.read_obj(black_box(addr(i))).unwrap();
            }
        })
    });
    c.bench_function("write_obj_16b", |b| {
        b.iter(|| {
            for i in 0..REGIONS_COUNT {
                memory
                    .write_obj(black_box([i, i]), black_box(addr(i)))
                    .unwrap();
            }
        })
    });
    // Accesses crossing a region boundary (8 bytes on each side): not single-region.
    c.bench_function("read_obj_16b_cross_region", |b| {
        b.iter(|| {
            for i in 1..REGIONS_COUNT {
                let a = GuestAddress(i * REGION_SIZE as u64 - 8);
                let _: [u64; 2] = memory.read_obj(black_box(a)).unwrap();
            }
        })
    });
}
