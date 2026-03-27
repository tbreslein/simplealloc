/* smalloc/arena.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

use std::{cell::UnsafeCell, ptr::NonNull};

use super::*;
use crate::bump::BumpAllocator;

/// A growable arena allocator that forms a linked list of [BumpAllocator]s.
///
/// Whenever an allocation does not fit into the current list node, a new node
/// is allopcated with at least the required size of the new allocation or
/// double the last node's capacity. This means that, unlike a [BumpAllocator],
/// this one cannot just run out of memory as easily (you could still run into
/// allocation failure modes on the OS level obviously).
///
/// In terms of advantages, mostly the same apply as for the [BumpAllocator].
/// The key difference is that arenas are not limited in the amount of total
/// memory they consume. This is both an advantage (you can just keep throwing
/// allocations into it) as well as disadvatage (you cannot limit the total
/// amount of memory it consumes).
///
/// ```
/// use smalloc::arena::ArenaAllocator;
///
/// #[cfg(not(feature = "nightly"))]
/// use allocator_api2::alloc::{AllocError, Allocator};
/// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
///
/// let mut arena = ArenaAllocator::new().unwrap();
///
/// {
///     let mut v: AVec<u64, _> = AVec::new_in(&arena);
///     v.push(42);
///     v.push(420);
///
///     assert_eq!(v[0], 42);
///     assert_eq!(v[1], 420);
/// }
///
/// arena.reset();
/// ```
pub struct ArenaAllocator {
    inner: UnsafeCell<Inner>,
}

struct Inner {
    head: NonNull<Region>,
    current: UnsafeCell<NonNull<Region>>,
}

unsafe impl Allocator for ArenaAllocator {
    fn allocate(&self, layout: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
        unsafe {
            let current: &mut NonNull<Region> = self.get_current_region_mut();

            // in case the current Region cannot fit the requested allocation,
            // we allocate a new region, set that as the current region, and
            // then we loop around to try allocating again.
            loop {
                match current.as_ref().try_calc_alignment_offset(layout) {
                    // the current region has sufficient space, so we can
                    // allocate into it.
                    AlignmentResult::Offset(x) => {
                        return Ok(current.as_ref().allocate_into_chunk(x, layout.size()));
                    }

                    // the current region does not have sufficient space, so we
                    // add a new region, set that as the current region, and
                    // loop back around. this should then run into the the match
                    // branch for successful allocations.
                    AlignmentResult::ChunkExhausted => {
                        *current = match current.as_ref().next {
                            Some(next) => next,
                            None => {
                                // the 2* is to make sure that this layout
                                // definitely fits, even with alignment in mind
                                let new_region_capacity =
                                    layout.size().max(2 * current.as_ref().get_capacity());
                                let new_region_ptr = Region::new_ptr(new_region_capacity)?;

                                current.as_mut().next = Some(new_region_ptr);

                                new_region_ptr
                            }
                        };
                        continue;
                    }

                    // something happened, maybe we ran out of address space?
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
    /// Construct a new arena allocator with at minimum 1 memory page of
    /// capacity.
    ///
    /// This may return an [AllocError] if allocating the first arena region
    /// failed.
    pub fn new() -> Result<Self, AllocError> {
        Self::new_with_min_pages(1)
    }

    /// Construct a new arena allocator with at minimum `n_pages` memory pages
    /// of capacity.
    ///
    /// This may return an [AllocError] if allocating the first arena region
    /// failed.
    pub fn new_with_min_pages(n_pages: usize) -> Result<Self, AllocError> {
        let bytes = get_page_size().saturating_mul(n_pages);
        if bytes == usize::MAX {
            panic!(
                "During BumpAllocator::new_with_pages: page size * n_pages \
must not reach or exceed usize::MAX"
            );
        }
        Self::new_with_min_bytes(bytes)
    }

    /// Construct a new arena allocator with at minimum `bytes` worth of
    /// capacity.
    ///
    /// This may return an [AllocError] if allocating the first arena region
    /// failed.
    pub fn new_with_min_bytes(bytes: usize) -> Result<Self, AllocError> {
        let region: NonNull<Region> = Region::new_ptr(bytes)?;
        Ok(Self {
            inner: UnsafeCell::new(Inner {
                head: region,
                current: region.into(),
            }),
        })
    }

    /// Deallocate every arena region but the latest one, and set internal
    /// offsets to the beginning of that region.
    ///
    /// In effect, this "clears" the arena such that you can reuse its memory
    /// without requesting new memory from the OS.
    ///
    /// Due to this method requiring a mutable reference to the arena, this
    /// method cannot be used while there's still anything holding a reference
    /// to the arena in the same scope. This is to ensure that we do not create
    /// dangling pointers leading to illegal memory accesses.
    pub fn reset(&mut self) {
        unsafe {
            let inner = self.get_inner_mut();
            let mut new_head: *mut Region = inner.head.as_ptr();

            // starting at `self.head`, loop through the regions of the arena
            // until we find a region that does not have `next` set. along the
            // way, we deallocate the regions we "leave" behind.
            // once we find a region without a `next`, i.e. we are at the end of
            // the linked list, we set that node as both the new head and the
            // current region, and then reset the underlying allocator in that
            // node.
            loop {
                match (*new_head).next {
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
                        inner.head = NonNull::new(new_head).unwrap();
                        inner.current = inner.head.into();
                        break;
                    }
                }
            }
            inner.head.as_mut().allocator.reset();
        }
    }

    #[inline(always)]
    unsafe fn get_inner_mut(&self) -> &mut Inner {
        unsafe { &mut *self.inner.get() }
    }

    // #[inline(always)]
    // unsafe fn get_inner(&self) -> &Inner {
    //     unsafe { self.inner.get().as_ref().unwrap() }
    // }

    #[inline(always)]
    unsafe fn get_head_as_ptr(&self) -> *mut Region {
        unsafe { self.get_inner_mut().head.as_ptr() }
    }

    #[inline(always)]
    unsafe fn get_current_region(&self) -> NonNull<Region> {
        unsafe { *self.get_inner_mut().current.get() }
    }

    #[inline(always)]
    unsafe fn get_current_region_mut(&self) -> &mut NonNull<Region> {
        unsafe { &mut *self.get_inner_mut().current.get() }
    }

    #[cfg(test)]
    fn get_region_count(&self) -> usize {
        let mut count = 1;
        unsafe {
            let mut current_region: *mut Region = self.get_head_as_ptr();
            while let Some(next) = (*current_region).next {
                current_region = next.as_ptr();
                count += 1;
            }
        }
        count
    }
}

impl Drop for ArenaAllocator {
    fn drop(&mut self) {
        let inner = unsafe { self.get_inner_mut() };
        Region::recurse_dealloc(&mut inner.head);
    }
}

impl SmallocAllocator for ArenaAllocator {
    fn get_capacity(&self) -> usize {
        let mut cap;

        unsafe {
            let mut current_region: *mut Region = self.get_head_as_ptr();
            cap = (*current_region).get_capacity();
            while let Some(next) = (*current_region).next {
                current_region = next.as_ptr();
                cap += (*current_region).get_capacity();
            }
        }

        cap
    }

    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult {
        unsafe {
            self.get_current_region_mut()
                .as_ref()
                .try_calc_alignment_offset(layout)
        }
    }

    unsafe fn allocate_into_chunk(
        &self,
        alloc_start_offset: usize,
        size: usize,
    ) -> std::ptr::NonNull<[u8]> {
        unsafe {
            self.get_current_region_mut()
                .as_ref()
                .allocate_into_chunk(alloc_start_offset, size)
        }
    }

    #[cfg(test)]
    fn get_data(&self) -> &[u8] {
        unsafe { self.get_current_region_mut().as_ref().get_data() }
    }

    #[cfg(test)]
    fn get_non_zero_data_vec(&self) -> Vec<u8> {
        unsafe {
            let mut current_region: *mut Region = self.get_head_as_ptr();
            let mut v = (*current_region).get_non_zero_data_vec();
            while let Some(next) = (*current_region).next {
                current_region = next.as_ptr();
                v.extend((*current_region).get_non_zero_data_vec());
            }
            v
        }
    }

    fn get_offset(&self) -> usize {
        unsafe { self.get_current_region_mut().as_ref().get_offset() }
    }
}

/// The [ArenaAllocator] is effectively a linked list of managed memory chunks,
/// and this struct is a node in the list.
///
/// This is the work horse of the arena, managing its own piece of memory, and
/// optionally pointing to the next node.
#[repr(align(64))]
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

impl SmallocAllocator for Region {
    fn get_capacity(&self) -> usize {
        self.allocator.get_capacity()
    }

    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult {
        self.allocator.try_calc_alignment_offset(layout)
    }

    unsafe fn allocate_into_chunk(
        &self,
        alloc_start_offset: usize,
        size: usize,
    ) -> std::ptr::NonNull<[u8]> {
        unsafe { self.allocator.allocate_into_chunk(alloc_start_offset, size) }
    }

    #[cfg(test)]
    fn get_data(&self) -> &[u8] {
        self.allocator.get_data()
    }

    #[cfg(test)]
    fn get_non_zero_data_vec(&self) -> Vec<u8> {
        self.allocator.get_non_zero_data_vec()
    }

    fn get_offset(&self) -> usize {
        self.allocator.get_offset()
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        if let Some(next) = &mut self.next {
            Self::recurse_dealloc(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test() {
        let mut arena = ArenaAllocator::new().unwrap();
        let page_size = get_page_size();
        assert_eq!(arena.get_capacity(), page_size);
        assert_eq!(arena.get_region_count(), 1);

        let elements_per_page = get_page_size() / 8;
        {
            // this copy pasted from bump::tests::test_small_alloc_success_large_fails()
            let mut v = test_fill_vec_with_3elements(&arena);
            let old_capacity = v.capacity();
            let maximum_additional_elements = elements_per_page - 2 * old_capacity;

            let x = v.try_reserve_exact(maximum_additional_elements);
            assert!(x.is_ok(), "{:?}", x);

            for i in 0..v.len() {
                v[i] = i as u64;
            }
            for i in v.len()..(elements_per_page - old_capacity) {
                v.push(i as u64);
            }
            assert_eq!(arena.get_region_count(), 1);

            // the bump allocator test would now fail, because it cannot grow
            // past it's first region
            v.push(v.len() as u64);
            assert_eq!(arena.get_region_count(), 2);

            // the capacity has now grown to 3 pages, because each time the
            // arena grows, it takes the max between the size of the layout to
            // be allocated and double of the last region's capacity. since
            // vec's grow with a factor of at max 2, it's size will be increased
            // to at max two pages. but the first region's capacity is a also a
            // page, so by that metric the new region's capacity must be 2
            // memory pages as well.
            // that + the original 1 page capacity obviously adds up to 3 pages.
            //
            // note that vec's growing by a factor of 2 is an implementation
            // detail that isn't garantueed. but I would be very surprised if at
            // some point in the future it was changed to something larger than
            // 2.
            assert_eq!(arena.get_capacity(), 3 * page_size);

            v.push(v.len() as u64);
            assert_eq!(arena.get_capacity(), 3 * page_size);

            let result: Vec<u64> = Vec::from_iter(v.iter().copied());
            let expected: Vec<u64> = Vec::from_iter(0u64..(v.len() as u64));
            assert_eq!(result, expected);
        }

        arena.reset();
        // after the reset, we only keep the largest region, which, as we
        // discussed earlier, has a capacity of 2 pages
        assert_eq!(arena.get_region_count(), 1);
        assert_eq!(arena.get_capacity(), 2 * page_size);
        assert_eq!(arena.get_offset(), 0);
    }
}

#[cfg(feature = "scratch")]
pub mod scratch {
    use super::*;
    use crate::SmallocAllocator;

    #[repr(align(64))]
    pub struct ScratchAllocator<'a> {
        ref_allocator: &'a ArenaAllocator,
        checkpoint: Checkpoint,
    }

    #[derive(Copy, Clone)]
    struct Checkpoint {
        ptr: NonNull<Region>,
        offset: usize,
    }

    impl<'a> ScratchAllocator<'a> {
        pub unsafe fn new(ref_allocator: &'a ArenaAllocator) -> Self {
            unsafe {
                let ptr = ref_allocator.get_current_region();
                let offset = ptr.as_ref().get_offset();
                Self {
                    ref_allocator,
                    checkpoint: Checkpoint { ptr, offset },
                }
            }
        }

        pub fn reset(&mut self) {
            unsafe {
                let arena_inner = self.ref_allocator.get_inner_mut();
                arena_inner.current = UnsafeCell::new(self.checkpoint.ptr);
                arena_inner
                    .current
                    .get_mut()
                    .as_mut()
                    .allocator
                    .set_offset(self.checkpoint.offset);
            }
        }
    }

    unsafe impl<'a> Allocator for ScratchAllocator<'a> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            self.ref_allocator.allocate(layout)
        }

        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
            // NOOP
        }
    }

    impl<'a> Drop for ScratchAllocator<'a> {
        fn drop(&mut self) {
            self.reset()
        }
    }
}
