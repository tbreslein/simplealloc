// growable arena allocator that forms a linked list of potentially
// multiple dynamic_bump allocators. when an allocation does not fit into
// the current node, a new node is allocated with at least a certain growth
// factor (with the factor being increased until the allocation fits).
// when the arena is reset, all but the largest nodes are deallocated, and
// the pointer in the remaining node is set to the start of that node.
// TODO

use std::{cell::UnsafeCell, ptr::NonNull};

use super::*;
use crate::bump::BumpAllocator;

#[repr(align(64))]
#[derive(Debug)]
pub struct ArenaAllocator {
    head: NonNull<Region>,
    current: UnsafeCell<NonNull<Region>>,
}

unsafe impl Allocator for ArenaAllocator {
    fn allocate(&self, layout: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
        unsafe {
            let current: &mut NonNull<Region> = &mut *self.current.get();
            loop {
                match current.as_ref().allocator.try_calc_alignment_offset(layout) {
                    AlignmentResult::Offset(x) => {
                        return Ok(current
                            .as_ref()
                            .allocator
                            .allocate_into_chunk(x, layout.size()));
                    }

                    AlignmentResult::ChunkExhausted => {
                        *current = match current.as_ref().next {
                            Some(next) => next,
                            None => {
                                // the 2* is to make sure that this layout
                                // definitely fits, even with alignment in mind
                                let new_region_capacity =
                                    2 * layout.size().max(current.as_ref().allocator.capacity());
                                let new_region_ptr = Region::new_ptr(new_region_capacity)?;

                                current.as_mut().next = Some(new_region_ptr);

                                new_region_ptr
                            }
                        };
                        continue;
                    }

                    AlignmentResult::Error => return Err(AllocError),
                }
            }
        }
    }

    unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {
        // NOOP
    }
}

impl ArenaAllocator {
    pub fn reset(&mut self) {
        let mut new_head: *mut Region = self.head.as_ptr();

        unsafe {
            loop {
                match new_head.read().next {
                    Some(p) => {
                        let current = new_head;
                        new_head = p.as_ptr();
                        debug_assert_ne!(current, new_head);
                        std::alloc::dealloc(current as *mut u8, Region::LAYOUT);
                    }
                    None => {
                        // SAFETY: this unwrap is safe, because we wouldn't
                        // have received this ptr if it was null.
                        // furthermore, even the initial current_ptr cannot be
                        // null, because it was wrapped in a NonNull
                        self.head = NonNull::new(new_head).unwrap();
                        self.current = self.head.into();
                        break;
                    }
                }
            }
            self.head.as_mut().allocator.reset();
        }
    }
}

impl Drop for ArenaAllocator {
    fn drop(&mut self) {
        Region::recurse_dealloc(&mut self.head);
    }
}

#[derive(Debug)]
struct Region {
    allocator: BumpAllocator,
    next: Option<NonNull<Region>>,
}

impl Region {
    const LAYOUT: Layout = Layout::new::<Self>();

    fn new_ptr(bytes: usize) -> Result<NonNull<Region>, AllocError> {
        let ptr = unsafe { std::alloc::alloc_zeroed(Self::LAYOUT) } as *mut Self;
        if ptr.is_null() {
            return Err(AllocError);
        }

        unsafe {
            *ptr = Self {
                allocator: BumpAllocator::new_with_bytes(bytes)?,
                next: None,
            };

            // SAFETY: we checked ptr.is_null() earlier
            Ok(NonNull::new(ptr).unwrap())
        }
    }

    fn recurse_dealloc(x: &mut NonNull<Self>) {
        unsafe {
            if x.as_ref().next.is_none() {
                x.as_mut().allocator.dealloc();
                std::alloc::dealloc(x.as_ptr() as *mut u8, Self::LAYOUT);
                return;
            }
            let mut next_ptr = x.as_mut().next.unwrap();
            Self::recurse_dealloc(&mut next_ptr);
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        if let Some(next) = &mut self.next {
            Self::recurse_dealloc(next);
        }
    }
}

pub mod scratch {}
