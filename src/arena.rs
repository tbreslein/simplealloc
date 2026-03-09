// growable arena allocator that forms a linked list of potentially
// multiple dynamic_bump allocators. when an allocation does not fit into
// the current node, a new node is allocated with at least a certain growth
// factor (with the factor being increased until the allocation fits).
// when the arena is reset, all but the largest nodes are deallocated, and
// the pointer in the remaining node is set to the start of that node.
// TODO

use std::ptr::NonNull;

use super::*;
use crate::bump::BumpAllocator;

#[repr(align(64))]
#[derive(Debug)]
pub struct ArenaAllocator {
    head: Box<Region>,
    current: NonNull<Region>,
}

unsafe impl Allocator for ArenaAllocator {
    fn allocate(&self, layout: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
        // - check if current has enough space
        //   - if yes, allocate into it and return
        // - check if current.next is not NULL
        //   - if it is, allocate a new region with at least the necessary
        //     capacity, and allocate into it
        // - set current.next to current, and check that one; recurse

        todo!()
    }

    unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {
        // NOOP
    }
}

impl ArenaAllocator {
    pub fn reset(&mut self) {
        // start at self.head, check if it's next is set.
        //   if so, set self.head to that region, and keep recursing until we
        //   hit a node where next is NULL; keep that region, reset it, and set
        //   it as head and current
    }
}

impl Drop for ArenaAllocator {
    fn drop(&mut self) {
        todo!()
    }
}

#[derive(Debug)]
struct Region {
    allocator: BumpAllocator,
    next: *const Region,
}

impl Region {
    fn new() -> Result<Self, AllocError> {
        todo!()
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        todo!()
    }
}

pub mod scratch {}
