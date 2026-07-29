/* smalloc/lib.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

//! small allocators for learning how Rust's allocator API fits together.
//!
//! the crate contains two allocator designs:
//!
//! - [`bump::BumpAllocator`] owns one fixed-size memory chunk and moves an
//!   offset forward for every allocation
//! - `arena::ArenaAllocator` links several bump allocators together, adding a
//!   larger one whenever the current region fills up
//!
//! both allocators intentionally make individual deallocation a no-op. reset
//! makes owned storage reusable in bulk, while dropping an allocator releases
//! its backing storage. the `scratch` feature adds scoped checkpoints which
//! automatically reset when they are dropped.
//!
//! stable Rust uses the allocator traits and collections from
//! [`allocator_api2`]. enabling the `nightly` feature switches the allocator
//! implementations to the equivalent API in `std`.
//!
//! ## Glossary
//!
//! - **allocation layout**: a [`Layout`] describing the size and alignment of
//!   a requested block. used by [`Allocator::allocate`] and by the internal
//!   alignment calculations in `bump` and `arena`.
//! - **size vs alignment**: size is how many bytes the block occupies;
//!   alignment is the power-of-two address boundary the block's start must be a
//!   multiple of. see `calc_additional_alignment_offset`.
//! - **page and mapping**: the operating system's unit of physical memory. the
//!   allocators request whole pages through `mmap`/`VirtualAlloc` and release
//!   them through `munmap`/`VirtualFree`.
//! - **bump cursor/offset**: the byte distance from `base_ptr` to the next
//!   allocation. advancing it is the only mutable state of a
//!   [`bump::BumpAllocator`].
//! - **region**: a `Region` node wrapping one [`bump::BumpAllocator`] in an
//!   `ArenaAllocator`.
//! - **arena**: `ArenaAllocator`, a linked list of regions that grows on demand.
//! - **checkpoint and rollback**: a scratch allocator records the current
//!   region/offset; resetting or dropping it restores that position.
//! - **initialized vs uninitialized storage**: mapping does not create Rust
//!   references; slices are only constructed over memory that has been written
//!   through valid pointers.
//! - **pointer provenance**: a raw pointer's permission to access a specific
//!   allocation. the allocators keep provenance tied to the original mapping
//!   pointer and only offset within it.

#![cfg_attr(feature = "nightly", feature(allocator_api))]

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::{AllocError, Allocator};

// small convenience for writing tests
#[cfg(all(not(feature = "nightly"), test))]
type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
#[cfg(all(feature = "nightly", test))]
type AVec<T, A> = std::vec::Vec<T, A>;

use std::alloc::Layout;
#[cfg(feature = "nightly")]
use std::alloc::{AllocError, Allocator};

/// a growable allocator made from a linked list of bump allocator regions.
#[cfg(feature = "arena")]
pub mod arena;
/// a fixed-size linear allocator and its optional scratch allocator.
pub mod bump;

// Here's a collection of links used as references and learned a lot from:
// https://www.brochweb.com/blog/post/how-to-create-a-custom-memory-allocator-in-rust/
// https://os.phil-opp.com/allocator-designs/
// https://antonz.org/allocators/

// the page size cannot change while the process is running, so ask the OS once
// and reuse the answer for every allocator constructed afterwards.
static PAGE_SIZE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

#[cfg(not(any(unix, windows)))]
compile_error!("smalloc only supports Unix and Windows targets");

/// return the operating system's memory page size in bytes, or [AllocError] if unavailable.
fn get_page_size() -> Result<usize, AllocError> {
    #[cfg(unix)]
    {
        #[cfg(target_os = "macos")]
        {
            Ok(*PAGE_SIZE.get_or_init(|| unsafe { libc::vm_page_size }))
        }

        #[cfg(not(target_os = "macos"))]
        {
            if let Some(&page_size) = PAGE_SIZE.get() {
                return Ok(page_size);
            }

            let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            if page_size <= 0 {
                return Err(AllocError);
            }
            Ok(*PAGE_SIZE.get_or_init(|| page_size as usize))
        }
    }

    #[cfg(not(unix))]
    {
        #[cfg(target_os = "windows")]
        {
            Ok(*PAGE_SIZE.get_or_init(|| unsafe {
                let mut info = core::mem::zeroed();
                winapi::um::sysinfoapi::GetSystemInfo(&mut info);
                info.dwPageSize as usize
            }))
        }
    }
}

/// the three possible outcomes of checking an allocation against a memory
/// chunk.
pub(crate) enum AlignmentResult {
    /// the allocation fits after skipping this many bytes for alignment.
    Offset(usize),
    /// the calculation was valid, but the chunk does not have enough room.
    ChunkExhausted,
    /// calculating the allocation bounds overflowed the address space.
    Error,
}

/// common operations shared by bump allocators, arena regions and arenas.
///
/// this is an internal companion to [`Allocator`]. keeping the bookkeeping in
/// one place lets the bump allocator do the actual pointer arithmetic while an
/// arena decides which region should receive an allocation.
///
/// every implementor manages one contiguous mapping described by a base
/// pointer and a fixed capacity. the invariant is that the next allocation,
/// including any alignment padding, fits inside that capacity and every
/// pointer offset stays within `isize::MAX` bytes of the base pointer.
pub(crate) trait SmallocAllocator {
    /// return the capacity limit for the allocator
    #[cfg(any(feature = "arena", test))]
    fn get_capacity(&self) -> usize;

    /// try fitting the layout in the allocator, and return the alignment offset
    /// needed for this allocation.
    ///
    /// if this allocation won't fit, return
    /// [`AlignmentResult::ChunkExhausted`]. arithmetic overflow is reported as
    /// [`AlignmentResult::Error`].
    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult;

    /// allocate into internal memory chunk. this method assumes that you have
    /// already made sure that this allocation will succeed, i.e. that your
    /// managed chunk has enough space and that your memory addresses don't
    /// overflow.
    unsafe fn allocate_into_chunk(
        &self,
        alloc_start_offset: usize,
        size: usize,
    ) -> std::ptr::NonNull<[u8]>;

    /// return a slice to the allocator's current data region. if the allocator
    /// manages multiple chunks of memory, the method returns a slice to
    /// whatever the allocator treats as it's "current" chunk.
    ///
    /// this is used for testing and debugging only.
    #[cfg(test)]
    fn get_data(&self) -> &[u8];

    /// return a vec over all non-zero elements across the whole allocator's
    /// data.
    ///
    /// this is used for testing and debugging only.
    #[cfg(test)]
    fn get_non_zero_data_vec(&self) -> Vec<u8>;

    /// return the offset in the allocator's "current" data region.
    #[cfg(any(all(feature = "arena", feature = "scratch"), test))]
    fn get_offset(&self) -> usize;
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

/// small function for testing purposes, to prepare and fill a vector alongside
/// some sanity checks.
#[cfg(test)]
fn test_fill_vec_with_3elements<A: Allocator + SmallocAllocator>(allocator: &A) -> AVec<u64, &A> {
    let mut v: AVec<u64, _> = AVec::new_in(allocator);

    // now this reserve should also work, because the allocator should have
    // enough room to reserve 1 usize element
    let x = v.try_reserve_exact(3);
    assert!(x.is_ok(), "{:?}", x);

    let numbers_to_push = [42, 254, 500];
    for n in numbers_to_push {
        v.push(n);
    }

    // compare the allocated bytes using the platform's native u64 layout.
    // for 500, that includes its base-256 digits (244 and 1) in native order.
    let expected = numbers_to_push.map(u64::to_ne_bytes).concat();
    let data = allocator.get_data();
    let start = v.as_ptr().addr() - data.as_ptr().addr();

    assert_eq!(allocator.get_offset(), start + expected.len());
    assert_eq!(&data[start..start + expected.len()], expected.as_slice());

    v
}
