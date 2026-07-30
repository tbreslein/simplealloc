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
/// each node in the list is called a region and owns one bump allocator. the
/// arena remembers both the head of the list, which owns the whole chain, and
/// the current region, which receives the next allocation:
///
/// ```text
/// head                        current
///  |                             |
///  v                             v
/// region A  ->  region B  ->  region C  ->  None
/// ```
///
/// whenever an allocation does not fit into the current region, the arena
/// moves to the next existing region or attempts to add a new one. a new
/// region's byte capacity includes the requested layout size plus its maximum
/// alignment padding and is normally twice the previous region's capacity. one
/// new region therefore always fits the request, subject to address-size and
/// operating-system allocation limits.
///
/// individual deallocations are still no-ops. memory remains owned by the
/// arena until [`ArenaAllocator::reset`] discards old regions or the arena is
/// dropped. this gives allocations the same cheap fast path as a bump
/// allocator, at the cost of having no fixed upper bound on memory usage.
///
/// ## Caveats
///
/// All notes from [`bump::BumpAllocator`](crate::bump::BumpAllocator) apply
/// here: allocations are uninitialized, individual deallocation is a no-op,
/// and objects that internally heap-allocate keep their inner buffers on the
/// global allocator unless explicitly constructed with the arena. growing
/// collections can waste space in older regions until a reset.
///
/// ```
/// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
/// use smalloc::arena::ArenaAllocator;
///
/// #[cfg(not(feature = "nightly"))]
/// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
/// #[cfg(feature = "nightly")]
/// type AVec<T, A> = std::vec::Vec<T, A>;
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
    // ownership invariant: `head` owns the entire linked list. `current` is a
    // non-owning pointer to the region that receives the next allocation.
    // resetting keeps the tail region and releases every earlier region.
    /// the list pointers change through [`Allocator::allocate`], which only
    /// gives us a shared reference to the arena. [UnsafeCell] provides the
    /// interior mutability needed for that bookkeeping and also prevents the
    /// arena from being `Sync` (on purpose).
    inner: UnsafeCell<Inner>,
}

/// mutable pointers used to navigate the arena's linked list.
struct Inner {
    /// first region in the list. owning this pointer means owning the list.
    head: NonNull<Region>,
    /// region which receives the next allocation attempt.
    current: NonNull<Region>,
}

unsafe impl Allocator for ArenaAllocator {
    fn allocate(&self, layout: std::alloc::Layout) -> Result<std::ptr::NonNull<[u8]>, AllocError> {
        unsafe {
            // `Allocator::allocate` takes `&self`, so moving through the list
            // requires interior mutability. this reference stays local to the
            // allocation and the UnsafeCell makes the arena non-shareable
            // between threads.
            let current: &mut NonNull<Region> = &mut (*self.inner.get()).current;

            // in case the current Region cannot fit the requested allocation,
            // we allocate a new region, set that as the current region, and
            // then we loop around to try allocating again.
            loop {
                match current.as_ref().allocator.try_calc_alignment_offset(layout) {
                    // the current region has sufficient space, so we can
                    // allocate into it.
                    AlignmentResult::Offset(x) => {
                        return Ok(current
                            .as_ref()
                            .allocator
                            .allocate_into_chunk(x, layout.size()));
                    }

                    // the current region does not have sufficient space, so we
                    // add a new region, set that as the current region, and
                    // loop back around. this should then run into the the match
                    // branch for successful allocations.
                    AlignmentResult::ChunkExhausted => {
                        *current = match current.as_ref().next {
                            // scratch allocators can leave reusable regions
                            // after the current one, so always try an existing
                            // region before asking the OS for another one.
                            Some(next) => next,
                            None => {
                                // a mapping base may require up to
                                // `align - 1` bytes of padding before the
                                // allocation itself, so reserve worst-case
                                // padding plus the requested size.
                                let required_capacity = layout
                                    .size()
                                    .checked_add(layout.align() - 1)
                                    .ok_or(AllocError)?;
                                // geometric growth keeps amortized region
                                // creation cost constant and makes recursion
                                // during teardown shallow.
                                let doubled_capacity = current
                                    .as_ref()
                                    .allocator
                                    .get_capacity()
                                    .checked_mul(2)
                                    .ok_or(AllocError)?;
                                let new_region_capacity = required_capacity.max(doubled_capacity);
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
        // individual allocations cannot be returned to an arena. the memory
        // becomes reusable only when a reset moves a region's bump pointer
        // backwards, or when the complete arena is dropped.
    }
}

impl ArenaAllocator {
    /// Construct a new arena allocator with at minimum 1 memory page of
    /// capacity.
    ///
    /// This may return an [AllocError] if the page size is unavailable or the
    /// first arena region cannot be allocated.
    pub fn new() -> Result<Self, AllocError> {
        Self::new_with_min_pages(1)
    }

    /// Construct a new arena allocator with at minimum `n_pages` memory pages
    /// of capacity.
    ///
    /// This may return an [AllocError] if the page size is unavailable or the
    /// first arena region cannot be allocated.
    pub fn new_with_min_pages(n_pages: usize) -> Result<Self, AllocError> {
        let bytes = get_page_size()?.checked_mul(n_pages).ok_or(AllocError)?;
        Self::new_with_min_bytes(bytes)
    }

    /// Construct a new arena allocator with at minimum `bytes` worth of
    /// capacity.
    ///
    /// This may return an [AllocError] if the page size is unavailable or the
    /// first arena region cannot be allocated.
    pub fn new_with_min_bytes(bytes: usize) -> Result<Self, AllocError> {
        let region: NonNull<Region> = Region::new_ptr(bytes)?;
        Ok(Self {
            inner: UnsafeCell::new(Inner {
                head: region,
                current: region,
            }),
        })
    }

    /// Deallocate every arena region but the latest one, and set internal
    /// offsets to the beginning of that region.
    ///
    /// in effect, this "clears" the arena while keeping its largest and most
    /// recently allocated memory chunk around for reuse. all earlier regions
    /// are unmapped, so their memory is released to the operating system.
    ///
    /// the bytes in the retained region are not zeroed. resetting only moves
    /// its bump pointer back to the beginning, allowing later allocations to
    /// overwrite the old data. every allocation made before the reset is
    /// therefore invalid, including allocations inside the retained region.
    ///
    /// this method requires a mutable reference to the arena, so the borrow
    /// checker prevents it from being called while there are is still allocated
    /// memory in use. raw blocks returned directly by [`Allocator::allocate`]
    /// do not carry such a borrow; callers must stop using those pointers
    /// before resetting.
    pub fn reset(&mut self) {
        unsafe {
            // SAFETY: get_mut is safe, because this method takes an exclusive
            // reference to self.
            let inner = self.inner.get_mut();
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

                        (*current).allocator.dealloc();
                        std::alloc::dealloc(current as *mut u8, Region::LAYOUT);
                    }
                    None => {
                        // SAFETY: this unwrap is safe, because we wouldn't
                        // have received this ptr if it was null.
                        // furthermore, even the initial current_ptr cannot be
                        // null, because it was wrapped in a NonNull
                        inner.head = NonNull::new(new_head).unwrap();
                        inner.current = inner.head;
                        break;
                    }
                }
            }
            inner.head.as_mut().allocator.reset();
        }
    }

    /// return the head as a raw pointer for walking the complete region list.
    #[inline(always)]
    unsafe fn get_head_as_ptr(&self) -> *mut Region {
        unsafe { (*self.inner.get()).head.as_ptr() }
    }

    /// copy the current region pointer without exposing a reference into
    /// `inner`.
    #[inline(always)]
    unsafe fn get_current_region(&self) -> NonNull<Region> {
        unsafe { (*self.inner.get()).current }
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
        // the head owns the linked list, so freeing it recursively releases
        // every region header and every bump allocator mapping.
        let inner = self.inner.get_mut();
        Region::recurse_dealloc(&mut inner.head);
    }
}

impl SmallocAllocator for ArenaAllocator {
    #[cfg(any(feature = "arena", test))]
    fn get_capacity(&self) -> usize {
        let mut cap;

        unsafe {
            let mut current_region: *mut Region = self.get_head_as_ptr();
            cap = (*current_region).allocator.get_capacity();
            while let Some(next) = (*current_region).next {
                current_region = next.as_ptr();
                cap += (*current_region).allocator.get_capacity();
            }
        }

        cap
    }

    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult {
        unsafe {
            self.get_current_region()
                .as_ref()
                .allocator
                .try_calc_alignment_offset(layout)
        }
    }

    unsafe fn allocate_into_chunk(
        &self,
        alloc_start_offset: usize,
        size: usize,
    ) -> std::ptr::NonNull<[u8]> {
        unsafe {
            self.get_current_region()
                .as_ref()
                .allocator
                .allocate_into_chunk(alloc_start_offset, size)
        }
    }

    #[cfg(test)]
    fn get_data(&self) -> &[u8] {
        unsafe { self.get_current_region().as_ref().allocator.get_data() }
    }

    #[cfg(test)]
    fn get_non_zero_data_vec(&self) -> Vec<u8> {
        unsafe {
            let mut current_region: *mut Region = self.get_head_as_ptr();
            let mut v = (*current_region).allocator.get_non_zero_data_vec();
            while let Some(next) = (*current_region).next {
                current_region = next.as_ptr();
                v.extend((*current_region).allocator.get_non_zero_data_vec());
            }
            v
        }
    }

    #[cfg(any(all(feature = "arena", feature = "scratch"), test))]
    fn get_offset(&self) -> usize {
        unsafe { self.get_current_region().as_ref().allocator.get_offset() }
    }
}

/// The [ArenaAllocator] is effectively a linked list of managed memory chunks,
/// and this struct is a node in the list.
///
/// This is the work horse of the arena, managing its own piece of memory, and
/// optionally pointing to the next node. the header is allocated separately
/// from its mapping so the linked-list pointer stays valid even when the
/// contained bump allocator is manually released.
///
/// `BumpAllocator` already carries a cache-line alignment constraint, so the
/// whole `Region` inherits that alignment without an additional `repr(align)`.
struct Region {
    allocator: BumpAllocator,
    next: Option<NonNull<Region>>,
}

impl Region {
    const LAYOUT: Layout = Layout::new::<Self>();

    /// allocate both parts of a region and return a pointer to its header.
    ///
    /// the bump allocator owns the large page-backed memory chunk while the
    /// much smaller region header is allocated separately so it can remain at
    /// a stable address inside the linked list. the allocator is constructed
    /// first so its `Drop` runs automatically if header allocation fails.
    fn new_ptr(bytes: usize) -> Result<NonNull<Region>, AllocError> {
        // create the allocator first so it is automatically dropped if
        // allocating the region header fails.
        let allocator = BumpAllocator::new_with_bytes(bytes)?;

        let ptr = NonNull::new(unsafe { std::alloc::alloc(Self::LAYOUT) } as *mut Self)
            .ok_or(AllocError)?;

        // `alloc` gives us uninitialized storage, so use `write` rather than an
        // assignment which would try to drop a previous, nonexistent Region.
        // SAFETY: ptr is non-null, correctly aligned, and points to storage
        // allocated with `Region::LAYOUT`.
        unsafe {
            ptr.as_ptr().write(Self {
                allocator,
                next: None,
            });
        }

        Ok(ptr)
    }

    /// free an entire region chain, starting at `x`.
    fn recurse_dealloc(x: &mut NonNull<Self>) {
        unsafe {
            // follow `next` before freeing the current region so every link is
            // still readable while walking down the chain. while unwinding, a
            // region briefly contains a dangling `next` pointer, but that field
            // is never read again before the region itself is freed. capacities
            // grow geometrically, which also keeps this recursion shallow.
            if let Some(mut next) = x.as_ref().next {
                Self::recurse_dealloc(&mut next);
            }

            // raw `dealloc` does not run fields' Drop implementations. release
            // the bump mapping explicitly before freeing the region header.
            x.as_mut().allocator.dealloc();
            std::alloc::dealloc(x.as_ptr() as *mut u8, Self::LAYOUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grown_region_reserves_worst_case_alignment_padding() {
        let arena = ArenaAllocator::new_with_min_pages(1).unwrap();
        let page_size = get_page_size().unwrap();

        arena
            .allocate(Layout::from_size_align(page_size, 1).unwrap())
            .unwrap();
        let layout = Layout::from_size_align(page_size, page_size.checked_mul(2).unwrap()).unwrap();
        arena.allocate(layout).unwrap();

        assert_eq!(arena.get_region_count(), 2);
        let new_region_capacity =
            unsafe { arena.get_current_region().as_ref().allocator.get_capacity() };
        assert!(new_region_capacity >= layout.size().checked_add(layout.align() - 1).unwrap());
    }

    #[test]
    fn arena_grows_and_reuses_regions() {
        let mut arena = ArenaAllocator::new().unwrap();
        let page_size = get_page_size().unwrap();
        assert_eq!(arena.get_region_count(), 1);

        // fill the first region exactly. the OS returns page-aligned mappings,
        // so a page-sized allocation with page alignment consumes one region.
        let first_layout = Layout::from_size_align(page_size, page_size).unwrap();
        let first_ptr = arena.allocate(first_layout).unwrap();
        assert_eq!(first_ptr.as_ptr().addr() % page_size, 0);
        assert_eq!(arena.get_region_count(), 1);
        assert_eq!(arena.get_offset(), page_size);

        // this request does not fit, so the arena adds a second region whose
        // capacity is at least twice the first region's capacity.
        let second_layout = Layout::from_size_align(page_size, page_size).unwrap();
        let second_ptr = arena.allocate(second_layout).unwrap();
        assert_eq!(second_ptr.as_ptr().addr() % page_size, 0);
        assert_eq!(arena.get_region_count(), 2);

        let new_region_capacity =
            unsafe { arena.get_current_region().as_ref().allocator.get_capacity() };
        assert!(new_region_capacity >= 2 * page_size);
        assert_ne!(first_ptr.as_ptr().addr(), second_ptr.as_ptr().addr());

        // a rejected allocation must leave the allocator state unchanged.
        // `isize::MAX` bytes cannot be rounded up to a valid page-backed
        // capacity, so the arena fails before it can create a new region.
        let too_large = Layout::from_size_align(isize::MAX as usize, 1).unwrap();
        let offset_before = arena.get_offset();
        assert!(arena.allocate(too_large).is_err());
        assert_eq!(arena.get_offset(), offset_before);

        // reset keeps only the largest region and makes it reusable.
        arena.reset();
        assert_eq!(arena.get_region_count(), 1);
        assert_eq!(arena.get_capacity(), new_region_capacity);
        assert_eq!(arena.get_offset(), 0);

        // reusing the same layout after reset should give the same address.
        let reused_ptr = arena.allocate(second_layout).unwrap();
        assert_eq!(reused_ptr.as_ptr().addr(), second_ptr.as_ptr().addr());
    }

    #[test]
    fn arena_works_with_collections() {
        // end-to-end usability test: collections can use the arena, but we do
        // not assert any allocator invariants that depend on Vec growth policy.
        let mut arena = ArenaAllocator::new().unwrap();

        {
            let mut v: AVec<u64, _> = AVec::new_in(&arena);
            v.extend([1, 2, 3, 4, 5]);
            assert_eq!(&v[..], &[1, 2, 3, 4, 5]);
        }

        arena.reset();
    }
}

/// scoped checkpoints backed by an [`ArenaAllocator`].
#[cfg(feature = "scratch")]
pub mod scratch {
    use super::*;
    use crate::SmallocAllocator;

    /// A temporary allocator which borrows an [`ArenaAllocator`] and restores
    /// it to an earlier checkpoint when dropped.
    ///
    /// constructing a scratch allocator records two things: which arena region
    /// is current and how far that region's bump pointer has moved. allocations
    /// are then forwarded directly to the arena, so a scratch can use the
    /// remaining room in that region and can even grow the arena with new
    /// regions.
    ///
    /// when the scratch is reset or dropped, the arena returns to the saved
    /// region and offset. any later regions stay linked into the arena, but
    /// their offsets are reset to zero. this means a large temporary allocation
    /// may grow the arena once, while later scratches can reuse that memory
    /// without another request to the operating system.
    ///
    /// ```text
    /// before scratch:
    ///
    /// head  ->  region A  ->  region B  ->  None
    ///                         checkpoint
    ///
    /// while scratch is used:
    ///
    /// head  ->  region A  ->  region B  ->  region C  ->  region D
    ///                                      temporary     temporary
    ///
    /// after scratch is dropped:
    ///
    /// head  ->  region A  ->  region B  ->  region C  ->  region D
    ///                         current       reset to 0    reset to 0
    /// ```
    ///
    /// resetting only changes allocator bookkeeping. the old bytes are not
    /// cleared, but they are considered free and may be overwritten by the
    /// next allocation. allocations made before the checkpoint remain
    /// untouched.
    ///
    /// # Safety
    ///
    /// the scratch constructor is unsafe because borrowing an arena through a
    /// shared reference does not prevent someone from allocating through the
    /// arena directly. while a scratch exists, all new allocations must go
    /// through that scratch and no sibling scratch may use the same arena.
    ///
    /// every allocation made through the scratch, including raw pointers
    /// returned by [`Allocator::allocate`], must stop being used before the
    /// scratch is reset or dropped. [`Drop`] performs an implicit reset.
    /// raw blocks do not carry a Rust borrow, so the compiler cannot enforce
    /// this rule; it is the caller's responsibility. see
    /// [`ScratchAllocator::new`] for the complete requirements.
    ///
    /// # Usage
    ///
    /// ```
    /// # #![cfg_attr(feature = "nightly", feature(allocator_api))]
    /// use smalloc::arena::ArenaAllocator;
    /// use smalloc::arena::scratch::ScratchAllocator;
    ///
    /// #[cfg(not(feature = "nightly"))]
    /// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
    /// #[cfg(feature = "nightly")]
    /// type AVec<T, A> = std::vec::Vec<T, A>;
    ///
    /// let arena = ArenaAllocator::new().unwrap();
    /// let mut permanent: AVec<u64, _> = AVec::new_in(&arena);
    /// permanent.extend([42, 420]);
    ///
    /// {
    ///     let scratch = unsafe { ScratchAllocator::new(&arena) };
    ///     let mut temporary: AVec<u64, _> = AVec::new_in(&scratch);
    ///     temporary.extend([1, 2, 3]);
    ///
    ///     assert_eq!(&temporary[..], &[1, 2, 3]);
    /// }
    ///
    /// // dropping the scratch reclaimed its temporary allocations, while data
    /// // allocated before the checkpoint is still there.
    /// assert_eq!(&permanent[..], &[42, 420]);
    /// ```
    // a scratch owns no allocation buffer and only forwards requested Layouts
    // to the backing allocator. cache-line alignment would only add padding to
    // this wrapper; it would not change the alignment of allocated memory.
    pub struct ScratchAllocator<'a> {
        /// arena whose region list and memory this scratch borrows.
        ref_allocator: &'a ArenaAllocator,
        /// position to restore when the scratch is reset or dropped.
        checkpoint: Checkpoint,
    }

    /// enough information to identify one exact position in an arena.
    #[derive(Copy, Clone)]
    struct Checkpoint {
        /// region which was current when the scratch was constructed.
        ptr: NonNull<Region>,
        /// next free byte inside that region.
        offset: usize,
    }

    impl<'a> ScratchAllocator<'a> {
        /// record the arena's current position and use it as a scratch
        /// checkpoint.
        ///
        /// constructing a scratch does not allocate any memory by itself.
        ///
        /// # Safety
        ///
        /// the scratch requires exclusive control of the backing arena's
        /// allocation cursor. while this scratch exists:
        ///
        /// - do not allocate through the underlying arena directly
        /// - do not reset the underlying arena
        /// - do not create or use another scratch over the same arena
        /// - do not trigger reallocations of collections which use the
        ///   underlying arena directly
        ///
        /// in other words, do not move the arena's cursor independently of
        /// the scratch. violating that rule can make live allocations overlap
        /// or point into memory which is considered free when the scratch is
        /// reset.
        ///
        /// every allocation made through the scratch, including raw pointers
        /// returned by [`Allocator::allocate`], must stop being used before the
        /// scratch is reset or dropped. [`Drop`] performs an implicit reset,
        /// returning the arena to the saved checkpoint. raw blocks do not
        /// carry a Rust borrow, so the compiler cannot enforce this rule; it is
        /// the caller's responsibility.
        pub unsafe fn new(ref_allocator: &'a ArenaAllocator) -> Self {
            unsafe {
                // the region pointer identifies the memory chunk and the
                // offset identifies the first byte the scratch may reuse.
                let ptr = ref_allocator.get_current_region();
                let offset = ptr.as_ref().allocator.get_offset();
                Self {
                    ref_allocator,
                    checkpoint: Checkpoint { ptr, offset },
                }
            }
        }

        /// discard every allocation made through this scratch and return to
        /// its original checkpoint.
        ///
        /// this requires a mutable reference, so the borrow checker prevents a
        /// reset while a collection still borrows the scratch. raw blocks from
        /// [`Allocator::allocate`] are not tied to that borrow and must no
        /// longer be used when resetting.
        ///
        /// regions added by the scratch stay linked after the rollback. their
        /// offsets are reset to zero, turning them into reusable memory for
        /// later allocations instead of returning them to the OS.
        pub fn reset(&mut self) {
            unsafe {
                // reset current back to the checkpoint, making every piece of
                // memory previously allocated in the scratch unreachable.
                (*self.ref_allocator.inner.get()).current = self.checkpoint.ptr;

                // restore the checkpoint's offset.
                let mut current = self.checkpoint.ptr;
                current
                    .as_mut()
                    .allocator
                    .set_offset(self.checkpoint.offset);

                // regions added or used by the scratch stay in the arena, but
                // all of them must become available for the next allocation.
                while let Some(mut next) = current.as_ref().next {
                    next.as_mut().allocator.reset();
                    current = next;
                }
            }
        }
    }

    unsafe impl<'a> Allocator for ScratchAllocator<'a> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            // the scratch owns no separate memory. forwarding to the arena also
            // lets normal arena growth handle allocations larger than the
            // current region.
            self.ref_allocator.allocate(layout)
        }

        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
            // just like the underlying arena, individual deallocation is a
            // no-op. reset or Drop reclaims all scratch allocations together.
        }
    }

    impl<'a> Drop for ScratchAllocator<'a> {
        fn drop(&mut self) {
            // scoped cleanup is the main purpose of a scratch allocator: once
            // it leaves scope, the arena is immediately reusable from the
            // checkpoint.
            self.reset()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn test() {
            let arena = ArenaAllocator::new().unwrap();

            // first put some long-lived data into the arena. this makes the
            // scratch checkpoint non-zero and proves that resetting a scratch
            // does not discard allocations that came before it.
            let mut permanent: AVec<usize, _> = AVec::with_capacity_in(4, &arena);
            permanent.extend([1, 2, 3, 4]);
            let checkpoint_offset = arena.get_offset();
            assert!(checkpoint_offset > 0);

            // a scratch allocator remembers where the arena's next allocation
            // would start. once the scratch is dropped, allocating the same
            // layout should therefore reuse the exact same address.
            let first_allocation: *const usize;
            {
                let scratch = unsafe { ScratchAllocator::new(&arena) };
                let mut v: AVec<usize, _> = AVec::with_capacity_in(4, &scratch);
                v.extend([1, 2, 3, 4]);
                first_allocation = v.as_ptr();
                assert_eq!(&v[..], &[1, 2, 3, 4]);
            }
            assert_eq!(arena.get_offset(), checkpoint_offset);
            assert_eq!(&permanent[..], &[1, 2, 3, 4]);

            {
                let scratch = unsafe { ScratchAllocator::new(&arena) };
                let mut v: AVec<usize, _> = AVec::with_capacity_in(4, &scratch);
                v.extend([11, 12, 13, 14]);
                assert_eq!(v.as_ptr(), first_allocation);
                assert_eq!(&v[..], &[11, 12, 13, 14]);
            }

            // arenas have one extra wrinkle compared to bump allocators: a
            // scratch allocation can be large enough to grow the arena. those
            // new regions are kept so that later scratches can reuse them,
            // rather than requesting the same memory from the OS again.
            let allocation_larger_than_first_region = 2 * get_page_size().unwrap();
            let allocation_larger_than_second_region = 4 * get_page_size().unwrap();
            let first_large_allocation: *const u8;
            let second_large_allocation: *const u8;
            {
                let scratch = unsafe { ScratchAllocator::new(&arena) };
                let mut v: AVec<u8, _> =
                    AVec::with_capacity_in(allocation_larger_than_first_region, &scratch);
                v.push(42);
                first_large_allocation = v.as_ptr();

                // filling another, larger allocation grows a third region. it
                // makes sure scratch reset walks all later regions rather than
                // resetting only the first one after its checkpoint.
                let mut w: AVec<u8, _> =
                    AVec::with_capacity_in(allocation_larger_than_second_region, &scratch);
                w.push(43);
                second_large_allocation = w.as_ptr();

                assert_eq!(arena.get_region_count(), 3);
                assert_eq!(v[0], 42);
                assert_eq!(w[0], 43);
            }
            assert_eq!(arena.get_region_count(), 3);
            assert_eq!(arena.get_offset(), checkpoint_offset);

            {
                let scratch = unsafe { ScratchAllocator::new(&arena) };
                let mut v: AVec<u8, _> =
                    AVec::with_capacity_in(allocation_larger_than_first_region, &scratch);
                v.push(84);
                let mut w: AVec<u8, _> =
                    AVec::with_capacity_in(allocation_larger_than_second_region, &scratch);
                w.push(85);

                // reusing both regions and their first allocations proves that
                // dropping the first scratch reset every region it touched,
                // not just the region containing its checkpoint.
                assert_eq!(arena.get_region_count(), 3);
                assert_eq!(v.as_ptr(), first_large_allocation);
                assert_eq!(w.as_ptr(), second_large_allocation);
                assert_eq!(v[0], 84);
                assert_eq!(w[0], 85);
            }
        }
    }
}
