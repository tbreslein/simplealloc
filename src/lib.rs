/* smalloc/lib.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

#![cfg_attr(feature = "nightly", feature(allocator_api))]

#[cfg(not(feature = "nightly"))]
use allocator_api2::alloc::Allocator;
#[cfg(feature = "nightly")]
use std::alloc::Allocator;

// REFERENCES:
// https://doc.rust-lang.org/std/ptr/index.html
// https://ianbull.com/posts/rust-custom-allocators/
// https://www.brochweb.com/blog/post/how-to-create-a-custom-memory-allocator-in-rust/
// https://os.phil-opp.com/allocator-designs/
// https://antonz.org/allocators/
//
// NOTES:
// calculate alignment offset with https://doc.rust-lang.org/std/primitive.pointer.html#method.align_offset

pub mod static_linear {
    // just a static slab of memory that you can allocate into. size needs to be
    // known at compile time
    // TODO
}

pub mod dynamic_linear {
    // similar to the static_linear allocator, but the size of the buffer can be
    // passed at runtime.
    // TODO
}

pub mod arena {
    // growable arena allocator that forms a linked list of potentially
    // multiple dynamic_linear allocators. when an allocation does not fit into
    // the current node, a new node is allocated with at least a certain growth
    // factor (with the factor being increased until the allocation fits).
    // when the arena is reset, all but the largest nodes are deallocated, and
    // the pointer in the remaining node is set to the start of that node.
    // TODO
}

pub mod scratch {
    pub mod static_linear {
        // just a static slab of memory that you can allocate into.
        // size needs to be known at compile time.
        // scratch allocator based on the static linear allocator
        // TODO
    }

    pub mod dynamic_linear {
        // similar to the static_linear allocator, but the size of the buffer
        // can be passed at runtime. scratch allocator based on the dynamic
        // linear allocator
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
