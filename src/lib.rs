/* smalloc/lib.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

#![cfg_attr(feature = "nightly", feature(allocator_api))]

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::AllocError;
#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
use libc::_SC_PAGE_SIZE;

#[cfg(feature = "nightly")]
use std::alloc::AllocError;
#[cfg(feature = "nightly")]
use std::alloc::Allocator;
use std::sync::OnceLock;

// REFERENCES:
// https://doc.rust-lang.org/std/ptr/index.html
// https://ianbull.com/posts/rust-custom-allocators/
// https://www.brochweb.com/blog/post/how-to-create-a-custom-memory-allocator-in-rust/
// https://os.phil-opp.com/allocator-designs/
// https://antonz.org/allocators/
//
// NOTES:
// calculate alignment offset with https://doc.rust-lang.org/std/primitive.pointer.html#method.align_offset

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

pub mod static_bump {
    use super::*;
    use std::{alloc::Layout, ptr::NonNull};

    // just a static slab of memory that you can allocate into. size needs to be
    // known at compile time
    // TODO
    pub struct BumpAllocator<const CAPACITY: usize> {
        data: [u8; CAPACITY],
        offset: usize,
    }

    unsafe impl<const CAPACITY: usize> Allocator for BumpAllocator<CAPACITY> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            todo!()
        }

        unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {
            // No op, because you cannot dealloc from a bump allocator
        }
    }

    impl<const CAPACITY: usize> BumpAllocator<CAPACITY> {
        /// Builds a new bump allocator with the given capacity.
        ///
        /// The capacity parameter will not be adhered to strictly. Instead the
        /// buffer will always contain a multiple of the system's page size, but
        /// always enough to contain the the given capacity.
        fn new(capacity: usize) -> Self {
            let capacity = capacity.next_multiple_of(get_page_size());
            Self {
                data: [0u8; CAPACITY],
                offset: 0,
            }
        }

        fn reset(&mut self) {
            self.offset = 0;
        }
    }
}

pub mod dynamic_bump {
    use super::*;
    use std::{alloc::Layout, ptr::NonNull};

    // similar to the static_bump allocator, but the size of the buffer can be
    // passed at runtime.
    // TODO
    pub struct BumpAllocator {
        data: Box<[u8]>,
        offset: usize,
        capacity: usize,
    }

    unsafe impl Allocator for BumpAllocator {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            todo!()
        }

        unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {
            // No op, because you cannot dealloc from a bump allocator
        }
    }

    impl BumpAllocator {
        /// Builds a new bump allocator with the given capacity.
        ///
        /// The capacity parameter will not be adhered to strictly. Instead the
        /// buffer will always contain a multiple of the system's page size, but
        /// always enough to contain the the given capacity.
        fn new(capacity: usize) -> Self {
            let capacity = capacity.next_multiple_of(get_page_size());
            Self {
                data: Box::from_iter(std::iter::repeat_n(0, capacity)),
                offset: 0,
                capacity,
            }
        }

        fn reset(&mut self) {
            self.offset = 0;
        }
    }
}

pub mod arena {
    // growable arena allocator that forms a linked list of potentially
    // multiple dynamic_bump allocators. when an allocation does not fit into
    // the current node, a new node is allocated with at least a certain growth
    // factor (with the factor being increased until the allocation fits).
    // when the arena is reset, all but the largest nodes are deallocated, and
    // the pointer in the remaining node is set to the start of that node.
    // TODO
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
