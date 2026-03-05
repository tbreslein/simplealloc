/* smalloc/lib.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

#![cfg_attr(feature = "nightly", feature(allocator_api))]

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::{AllocError, Allocator};

// small convenience for writing tests
#[cfg(all(not(feature = "nightly"), test))]
type AVec<T, A> = allocator_api2::vec::Vec<T, A>;

#[cfg(feature = "nightly")]
use std::alloc::{AllocError, Allocator};

use std::sync::OnceLock;

// pub mod static_bump;
pub mod arena;
pub mod bump;

// REFERENCES:
// https://doc.rust-lang.org/std/ptr/index.html
// https://ianbull.com/posts/rust-custom-allocators/
// https://www.brochweb.com/blog/post/how-to-create-a-custom-memory-allocator-in-rust/
// https://os.phil-opp.com/allocator-designs/
// https://antonz.org/allocators/
//
// ideas for tests:
// https://lukasatkinson.de/2024/allocator-testing/
// http://www.inspirel.com/articles/Testing_Allocation_Failures.html
//
// NOTES:
// calculate alignment offset with https://doc.rust-lang.org/std/primitive.pointer.html#method.align_offset
//
// alternative impl for bump allocators
// bump allocators could just be a thin wrapper around a pointer, so that we
// don't have to chase two pointers whenever we pass around a reference to the
// allocator; similar to how i would do dynamic arrays in C, but the ref would
// just point to the beginning of the header.

// TODO: maybe this is overkill
static PAGE_SIZE: OnceLock<usize> = OnceLock::new();

fn get_page_size() -> usize {
    *PAGE_SIZE.get_or_init(|| {
        #[cfg(unix)]
        {
            #[cfg(target_os = "macos")]
            unsafe {
                libc::vm_page_size
            }

            #[cfg(not(target_os = "macos"))]
            unsafe {
                libc::sysconf(libc::_SC_PAGESIZE) as usize
            }
        }

        #[cfg(not(unix))]
        {
            #[cfg(target_os = "windows")]
            unsafe {
                let mut info = core::mem::zeroed();
                libc::GetSystemInfo(&mut info);
                return info.dwPageSize as usize;
            }
        }
    })
}

#[cfg(test)]
#[allow(dead_code)]
trait AllocatorTest {
    fn capacity(&self) -> usize;
    fn data(&self) -> &[u8];
    fn offset(&self) -> usize;
}

/// Starting from the `address`, calculate the offset needed to align it to
/// `alignment`.
fn calc_additional_alignment_offset(address: usize, alignment: usize) -> usize {
    debug_assert!(alignment.is_power_of_two());
    // there is a lot happening here, but it's really neat!
    // let's suppose that
    //   - addr = 0x11 = 17
    //   - align = 8
    // we have to assume that align is a power of two for this to work.
    //
    // `& (align - 1)` makes sure that, whatever you have on the lhs of the &
    // is cleared of all bits higher than the alignment bit.
    //     align = 8 = 0b1000
    //     align - 1 = 0b0111
    // if we now & this with any other value, we only keep those 3 leftover
    // bits, which is effectively a modulo
    //
    // (!addr + 1) is an alternative spelling of !(addr - 1), if that helps :D
    //
    // what it does is that it's a two's complement negation, i.e. the distance
    // between addr and the next largest power of two. now, we don't need the
    // distance two that power of two, we just need the distance to whatever
    // power of two `align` is, so we can `&` those two numbers to extract just
    // that number.
    (!address + 1) & (alignment - 1)
}

pub mod scratch {
    pub mod static_bump {
        // just a static slab of memory that you can allocate into.
        // size needs to be known at compile time.
        // scratch allocator based on the static bump allocator
        // TODO
    }

    pub mod dynamic_bump {
        // similar to the static_bump allocator, but the size of the buffer
        // can be passed at runtime. scratch allocator based on the dynamic
        // bump allocator
        // TODO
    }

    pub mod arena {
        // based on the arena, the scratch arena takes a reference to a given
        // arena and creates a "checkpoint" from which on allocations into the
        // scratch arena happen. when this allocator is freed, it resets the
        // underlying arenas head to the checkpoint so that it can reuse the
        // memory in front of the head. this is allocator is particularly useful
        // for small throw-away allocations that you won't be reusing within
        // the current frame, but you also don't want invalidate the pointers to
        // your original arena or allocate a completely new arena.
        // TODO
    }
}

/// small function for testing purposes, to prepare and fill a vector alongside
/// some sanity checks.
#[cfg(test)]
fn test_fill_vec_with_3elements<A: Allocator + AllocatorTest>(allocator: &A) -> AVec<u64, &A> {
    let mut v: AVec<u64, _> = AVec::new_in(allocator);
    let layout = std::alloc::Layout::for_value(&v);

    // now this reserve should also work, because the allocator should have
    // enough room to reserve 1 usize element
    let x = v.try_reserve_exact(3);
    assert!(x.is_ok(), "{:?}", x);

    // since we are only adding 3 elements, which is below the reserved
    // capacity, these pushes should just work, and we should find those numbers
    // in the allocator data.
    // important to note: the 500 is larger than u8::MAX, so it is going to be
    // split into 244 and 1 (where the 1 is basically the integer division of
    // 500 / 256
    let numbers_to_push = [42, 254, 500];
    for n in numbers_to_push {
        v.push(n);
    }

    let data = allocator.data();

    // if there is padding in the beginning of the data, we can measure that
    // by just counting the zeros until we find the first element we
    // pushed.
    let front_padding = data
        .iter()
        .position(|&x| x == numbers_to_push[0] as u8)
        .unwrap()
        .saturating_sub(1);

    // we can safely assert that this padding is definitely smaller than the
    // alignment of the type we were allocating for.
    assert!(
        front_padding < layout.align(),
        "front_padding = {:?}, align = {:?}",
        front_padding,
        layout.align()
    );

    // now that we reserved for 3 elements, the offset should be at 24 +
    // whatever padding we have in the front
    let current_offset = allocator.offset();
    assert_eq!(
        current_offset,
        24 + front_padding,
        "offset = {:?}",
        current_offset
    );

    // iterating through the allocator backing data, we should be able to
    // find the numbers we pushed. first, we should find `front_padding`
    // number of zeros, then the first number we pushed, then
    // `alignment - 1` zeroes, then the next number, more zeroes, then the
    // last number, and lastly the `padding - front_padding` number of
    // zeroes.
    //
    // padding = alignment - 1
    // back_padding = padding - front_padding
    // [ [0]*front_padding , 42, [0]*padding, 254, [0]*padding, 13, [0]*back_padding ]
    let mut current_idx = 0;
    assert!(data[current_idx..front_padding].iter().all(|&x| x == 0));

    current_idx = front_padding;
    assert!(data[current_idx] == numbers_to_push[0] as u8);

    current_idx += 1;
    let padding = layout.align() - 1;
    assert!(
        data[current_idx..(current_idx + padding)]
            .iter()
            .all(|&x| x == 0)
    );

    current_idx += padding;
    assert!(data[current_idx] == numbers_to_push[1] as u8);

    current_idx += 1;
    assert!(
        data[current_idx..(current_idx + padding)]
            .iter()
            .all(|&x| x == 0)
    );

    current_idx += padding;
    // the element we pushed into the vec was larget than u8::MAX, so this
    // should be the modulo with u8::MAX + 1 (== 256)
    assert!(data[current_idx] == (numbers_to_push[2] % (u8::MAX as u64 + 1)) as u8);

    current_idx += 1;
    // since 500 only rolls over 256 once, this index should contain the
    // integer division of 500 / 256
    assert!(data[current_idx] == (numbers_to_push[2] / (u8::MAX as u64)) as u8);

    // all remaining elements should be 0
    current_idx += 1;
    assert!(data[current_idx..].iter().all(|&x| x == 0));

    v
}
