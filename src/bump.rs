/* simplealloc/bump.rs
 * Version: v0.1.0
 *
 * Copyright © 2026 Tommy Breslein <https://www.codeberg.org/tbreslein>
 * SPDX-License-Identifier: MIT
 */

use super::*;
use std::{alloc::Layout, cell::UnsafeCell, ptr::NonNull};

/// A linear bump allocator with a fixed runtime-size.
///
/// ```
/// use simplealloc::bump::BumpAllocator;
///
/// // Construct a new BumpAllocator with a capacity of at least 32 bytes.
/// // NOTE: the allocated memory is always rounded up to a full memory page.
/// let allocator = BumpAllocator::new_with_bytes(32).unwrap();
///
/// let mut v: Vec<u64, _> = Vec::new_in(allocator);
/// v.push(42);
/// v.push(420);
///
/// assert_eq!(v[0], 42);
/// assert_eq!(v[1], 420);
/// ```
///
/// The two main advantages of using a bump allocator like this are:
///
///   - very fast allocations: all backing memory is allocated upon constructing
///     the allocator. all allocations into the allocator involve just a couple
///     of simple arithmetic operations, but no syscalls
///
///   - instant mass deallocation when resetting the allocator: when using the
///     allocator's `reset` method, it effectively just resets a pointer. the
///     old data that you wrote still technically exists, but is now unreachable.
///
/// There are also caveats though:
///
///   - dropping a collection still runs the `Drop` implementation of every
///     value it owns, but the allocator does not reclaim that collection's
///     backing bytes. those bytes only become reusable after a reset
///
///   - an allocator like this is not thread safe, and thus implements neither
///     `Send` nor `Sync`. if you want to use allocators in a threaded
///     context, you will need to construct a new allocator per thread. it is
///     absolutely possible to write thread-safe allocators by wrapping the
///     sensitive bits in some sort of lock, but you need to be very careful
///     with how and when you are allow the `reset` method to be used.
///
/// Speaking of resets, here is an example for how to use that!
///
/// ```
/// use simplealloc::bump::BumpAllocator;
///
/// // if you want to be able to reset the allocator, you need to mark it
/// // mutable, which means that any allocations into this allocator need to
/// // happen in a nested scope.
/// let mut allocator = BumpAllocator::new_with_pages(1).unwrap();
///
/// {
///     // you cannot allocate into the allocator in a scope that holds a
///     // mutable reference to it; hence the nested scope.
///     // with this, the borrow checker comes in very handy, because it makes
///     // impossible to reset an allocator while anyone is still holding a
///     // reference to it.
///
///     // this vector now holds a shared reference to the allocator, preventing
///     // use from performing any action that requires a mutable reference
///     let mut v: Vec<u64, _> = Vec::new_in(&allocator);
///     v.push(42);
///     v.push(420);
///
///     assert_eq!(v[0], 42);
///     assert_eq!(v[1], 420);
/// }
///
/// // outside of the scope that we allocated into the allocator, we can now
/// // reset said allocator
/// allocator.reset();
/// ```
/// ## Safety notes
///
/// `Allocator::allocate` returns raw, uninitialized bytes. it does not call any
/// constructor or destructor for you. if you place an object directly into the
/// allocator's memory and forget to drop it, its resources (and any
/// heap-allocated memory it owns) will leak.
///
/// Allocator-aware collections such as `Vec::new_in` or `Box::new_in` run the
/// correct `Drop` implementations for their contents, but the allocator itself
/// still does not reclaim individual blocks. when a collection reallocates,
/// the old buffer is left behind and only becomes reusable after a reset.
///
/// Types that heap-allocate internally, like `String` or `Vec`, use the global
/// allocator for their inner buffers unless you construct them with the arena
/// allocator. only the object header lives in the bump allocator's chunk by
/// default.
// to align the whole struct to the size of a cache line. this prevents false
// sharing from this allocator, by making sure that nothing else sits on the
// same cache line. otherwise, if the allocator shared a cache line with other
// data that is shared among threads, and those threads write to that piece of
// data, our cache line with our allocator would need to be invalidated leading
// to a cache miss in our thread.
#[repr(align(64))]
pub struct BumpAllocator {
    // invariant: base_ptr points to one OS mapping of `capacity` bytes,
    // capacity is a non-zero multiple of the page size, and
    // `offset <= capacity`. every pointer offset from base_ptr stays within
    // `isize::MAX`, so `base_ptr.add(...)` is always defined behavior.
    /// In order to pass around shared references to the [BumpAllocator] without
    /// losing the ability to modify the fields, we wrap those fields that need
    /// modification into this [UnsafeCell].
    ///
    /// This makes the [BumpAllocator] inherently impossible to be sync, and
    /// that's a good thing. You could make it sync by using some sort of lock
    /// instead, but even then you will need to make sure that two different
    /// threads can only ever allocate into the [BumpAllocator]; no one can ever
    /// call the [BumpAllocator::reset] method.
    /// byte offset from `base_ptr` to the first free byte.
    inner: UnsafeCell<usize>,

    /// the pointer to the memory chunk we are managing.
    base_ptr: *mut u8,

    /// The maximum capacity for this allocator. This is always a multiple of a
    /// page size.
    capacity: usize,
}

fn round_capacity(capacity: usize, page_size: usize) -> Result<usize, AllocError> {
    let capacity = capacity
        .checked_next_multiple_of(page_size)
        .ok_or(AllocError)?;
    (capacity <= isize::MAX as usize)
        .then_some(capacity)
        .ok_or(AllocError)
}

unsafe impl Allocator for BumpAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        // load the bump offset once and store it back after every check has
        // passed, so a failed allocation never moves the bump pointer.
        // in contrast, the arena uses `try_calc_alignment_offset` because it
        // needs to decide whether to grow the arena or not, whereas the bump
        // allocator just grows until it reaches its cap.
        let size = layout.size();
        let offset = unsafe { *self.inner.get() };
        let addr = unsafe { self.base_ptr.add(offset) }.addr();

        let start = offset.saturating_add(calc_additional_alignment_offset(addr, layout.align()));
        let end = start.saturating_add(size);

        if end == usize::MAX || end > self.capacity {
            return Err(AllocError);
        }

        unsafe {
            *self.inner.get() = end;
            Ok(NonNull::slice_from_raw_parts(
                NonNull::new_unchecked(self.base_ptr.add(start)),
                size,
            ))
        }
    }

    /// Grow in place when this is the most recent allocation; otherwise
    /// allocate a new block and copy, leaving the old bump allocation consumed.
    unsafe fn grow(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        let offset = unsafe { *self.inner.get() };
        let end = unsafe { ptr.as_ptr().add(old_layout.size()) };
        let cursor = unsafe { self.base_ptr.add(offset) };

        if end == cursor && ptr.as_ptr().addr().is_multiple_of(new_layout.align()) {
            let new_end = offset
                .checked_add(new_layout.size() - old_layout.size())
                .filter(|&end| end <= self.capacity)
                .ok_or(AllocError)?;
            unsafe {
                *self.inner.get() = new_end;
                return Ok(NonNull::slice_from_raw_parts(ptr, new_layout.size()));
            }
        }

        let new_ptr = self.allocate(new_layout)?;
        unsafe {
            std::ptr::copy_nonoverlapping(ptr.as_ptr(), new_ptr.as_ptr().cast(), old_layout.size());
        }
        Ok(new_ptr)
    }

    /// Shrink the most recent allocation in place; older allocations retain
    /// the default allocate-and-copy behavior.
    unsafe fn shrink(
        &self,
        ptr: NonNull<u8>,
        old_layout: Layout,
        new_layout: Layout,
    ) -> Result<NonNull<[u8]>, AllocError> {
        let offset = unsafe { *self.inner.get() };
        let end = unsafe { ptr.as_ptr().add(old_layout.size()) };
        let cursor = unsafe { self.base_ptr.add(offset) };

        if end == cursor && ptr.as_ptr().addr().is_multiple_of(new_layout.align()) {
            let new_end = offset - (old_layout.size() - new_layout.size());
            unsafe {
                *self.inner.get() = new_end;
                return Ok(NonNull::slice_from_raw_parts(ptr, new_layout.size()));
            }
        }

        let new_ptr = self.allocate(new_layout)?;
        unsafe {
            std::ptr::copy_nonoverlapping(ptr.as_ptr(), new_ptr.as_ptr().cast(), new_layout.size());
        }
        Ok(new_ptr)
    }

    /// # Safety
    ///
    /// the safety contract is inherited from [`Allocator::deallocate`];
    /// this implementation is a deliberate no-op.
    unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
        // bump allocators cannot reclaim one allocation without also reclaiming
        // everything after it. reset or Drop therefore handles deallocation in
        // one operation instead.
    }
}

// `grow_zeroed` uses the trait default, which delegates to `grow` and zeros the
// added bytes. `grow` and `shrink` can adjust the cursor in place when the
// allocation is last; moving an older allocation still consumes fresh space.

impl BumpAllocator {
    /// Builds a new bump allocator allocating the given number of memory pages.
    ///
    /// Returns [AllocError] if the page size is unavailable, `page_size *
    /// n_pages` overflows, or allocation fails.
    pub fn new_with_pages(n_pages: usize) -> Result<Self, AllocError> {
        let bytes = get_page_size()?.checked_mul(n_pages).ok_or(AllocError)?;
        Self::new_with_bytes(bytes)
    }

    /// Builds a new bump allocator with the given capacity.
    ///
    /// The capacity parameter will not be adhered to strictly. Instead the
    /// buffer will always contain a multiple of the system's page size, but
    /// always enough to contain the the given capacity.
    ///
    /// Returns [AllocError] if the page size is unavailable, page rounding
    /// overflows, or allocation fails.
    ///
    /// the OS mapping is not initialized from Rust's point of view. the
    /// allocator only hands out raw pointers and constructs fat pointers with
    /// `NonNull::slice_from_raw_parts`, never creating a slice reference over
    /// uninitialized bytes.
    pub fn new_with_bytes(capacity: usize) -> Result<Self, AllocError> {
        let capacity = round_capacity(capacity, get_page_size()?)?;

        #[cfg(unix)]
        let base_ptr: *mut u8 = unsafe {
            let ptr = libc::mmap(
                // let the OS decide where to put the memory; mmap can after all
                // also be used to map to a specific memory region
                std::ptr::null_mut(),
                // how much space we want to map
                capacity,
                // we inform the kernel that we want the memory region to be
                // readable and writeable
                libc::PROT_READ | libc::PROT_WRITE,
                // we inform the kernel that we want the memory region to be
                // exclusive to our process, and filled with zeroes
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                // the remaining two are unused when libc::MAP_ANONYMOUS is set
                -1,
                0,
            );

            if ptr == libc::MAP_FAILED {
                return Err(AllocError);
            }

            ptr.cast()
        };

        #[cfg(windows)]
        let base_ptr: *mut u8 = unsafe {
            // NOTE: THIS IS UNTESTED
            use winapi::um;

            um::memoryapi::VirtualAlloc(
                std::ptr::null_mut(),
                capacity,
                um::winnt::MEM_RESERVE | um::winnt::MEM_COMMIT,
                um::winnt::PAGE_READWRITE,
            )
            .cast()
        };

        if base_ptr.is_null() {
            Err(AllocError)
        } else {
            Ok(Self {
                base_ptr,
                capacity,
                inner: UnsafeCell::new(0),
            })
        }
    }

    /// Set the allocator's internal offsets to the beginning of its memory
    /// chunk.
    ///
    /// In effect, this "clears" the allocator such that you can reuse its
    /// memory without requesting new memory from the OS. the old bytes are not
    /// zeroed; they simply become uninitialized from the allocator's point of
    /// view and may be overwritten by the next allocation.
    ///
    /// this method requires a mutable reference to the allocator, so the
    /// borrow checker prevents it from being called while allocator-aware
    /// collections still borrow the bump allocator. raw blocks returned
    /// directly by [`Allocator::allocate`] do not carry such a borrow; callers
    /// must stop using those pointers before resetting.
    pub fn reset(&mut self) {
        unsafe { *self.inner.get() = 0 };
    }

    /// restore a particular position inside the chunk.
    ///
    /// this is used by the arena scratch allocator when its checkpoint sits in
    /// the middle of a region.
    #[cfg(all(feature = "arena", feature = "scratch"))]
    pub(crate) fn set_offset(&mut self, offset: usize) {
        debug_assert!(offset <= self.capacity);
        unsafe { *self.inner.get() = offset };
    }

    /// release the allocator's complete page-backed chunk.
    ///
    /// region teardown calls this directly because freeing a raw Region header
    /// does not run the [BumpAllocator] field's Drop implementation. the
    /// mapping is released with the same size that was used to create it.
    pub(crate) fn dealloc(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.base_ptr.cast(), self.capacity)
        };

        #[cfg(windows)]
        unsafe {
            use winapi::um;
            let result =
                um::memoryapi::VirtualFree(self.base_ptr.cast(), 0, um::winnt::MEM_RELEASE);
            debug_assert_ne!(result, 0, "VirtualFree failed");
        };
    }
}

impl Drop for BumpAllocator {
    fn drop(&mut self) {
        self.dealloc()
    }
}

impl SmallocAllocator for BumpAllocator {
    #[cfg(any(feature = "arena", test))]
    fn get_capacity(&self) -> usize {
        self.capacity
    }

    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult {
        let size = layout.size();
        let align = layout.align();
        let current_offset: usize = unsafe { *self.inner.get() };

        // calculate the bounds of the next allocation. we are using saturating
        // adds to ensure that the pointer address cannot overflow.
        // first, we need to calculate by how much we need to offset the current
        // offset pointer to align the memory address of the next allocation's
        // start to the alignment of the layout. CPUs and compilers assume and
        // optimize under the assumption that memory addresses are aligned,
        // meaning that the address of a memory chunk is an integer multiple of
        // the alignment of the data that lives in that chunk.
        //
        // now we check whether the alignment is at most as large as a page.
        // this very likely true in most scenarios, because you would need to
        // deliberately write a type with enforced alignment bigger than a page
        // to not fulfill this. maybe there are scenarios where this happens
        // and/or is useful though, who knows lol
        // either way, because it's so unlikely the branch predictor will blow
        // through this branching. with that we calculate whatever additional
        // offset we need to fulfill the alignment requirement.
        //
        // one important distinction between these two branches:
        // the base pointer is always page aligned (because that's what
        // mmap/VirtualAlloc do, they give you page-aligned memory), so for
        // alignments up to the page size this equality holds:
        // (base_ptr + offset) % align == offset % align
        //
        // only when the alignment is bigger than a page, do we need the base
        // pointer to correctly calculate the additional alignment offset.
        //
        // fun fact: an older version of this library only had the else branch
        // and that actually slowed down a benchmark with lots of arena growths
        // down by about 10%; just this small additional add.
        let additional_offset = if align <= PAGE_SIZE.get().copied().unwrap_or(0) {
            calc_additional_alignment_offset(current_offset, align)
        } else {
            calc_additional_alignment_offset(
                unsafe { self.base_ptr.add(current_offset) }.addr(),
                align,
            )
        };
        let alloc_start_offset = current_offset.saturating_add(additional_offset);
        let alloc_end_offset = alloc_start_offset.saturating_add(size);

        // since we used saturating_add, the highest the alloc_end_offset could
        // be is usize::MAX. if that is reached, one of our earlier additions
        // would have likely overflown, so we return an error here.
        // This also rejects an end offset at usize::MAX, keeping later offset
        // arithmetic below the address-space limit.
        if alloc_end_offset == usize::MAX {
            AlignmentResult::Error
        } else if alloc_end_offset > self.capacity {
            AlignmentResult::ChunkExhausted
        } else {
            AlignmentResult::Offset(additional_offset)
        }
    }

    unsafe fn allocate_into_chunk(
        &self,
        alloc_start_offset: usize,
        size: usize,
    ) -> std::ptr::NonNull<[u8]> {
        // SAFETY: caller must have verified that the allocation fits, so
        // `offset + alloc_start_offset + size <= capacity` and every
        // intermediate offset is within `isize::MAX` bytes of `base_ptr`.
        unsafe {
            // skip any alignment padding calculated earlier, then advance the
            // bump position to the first byte after the new allocation
            let current_offset = *self.inner.get();
            let alloc_start_ptr = self.base_ptr.add(current_offset + alloc_start_offset);
            *self.inner.get() = current_offset + alloc_start_offset + size;

            // allocator returns a fat pointer whose metadata communicates the
            // number of bytes granted to the caller. construct it directly,
            // without creating a slice reference over uninitialized storage.
            NonNull::slice_from_raw_parts(NonNull::new_unchecked(alloc_start_ptr), size)
        }
    }

    #[cfg(test)]
    fn get_data(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.base_ptr as *const u8, self.capacity) }
    }

    #[cfg(test)]
    fn get_non_zero_data_vec(&self) -> Vec<u8> {
        self.get_data()
            .iter()
            .filter(|&&x| x != 0)
            .copied()
            .collect()
    }

    #[cfg(any(all(feature = "arena", feature = "scratch"), test))]
    fn get_offset(&self) -> usize {
        unsafe { *self.inner.get() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_small_alloc_success_large_fails() {
        let mut allocator = BumpAllocator::new_with_bytes(32).unwrap();
        let current_offset = allocator.get_offset();
        assert_eq!(current_offset, 0, "offset = {:?}", current_offset);

        let elements_per_page = get_page_size().unwrap() / 8;
        {
            let mut v = test_fill_vec_with_3elements(&allocator);

            // the dynamic bump allocator always allocates multiples of a
            // page size, so we can reserve space for a lot of elements into the
            // vector.
            // when allocating for u64, a page (4kB on most systems, though 16kB
            // on macos), we can fit as many 8B elements as:
            //   page_size / 8
            // on macos that would be 2048 elements, on linux it would be 512.

            // we already have a couple of elements allocated for in v,
            // currently 3. if we know now try to reserve for more items, v will
            // have to be reallocated, so we "lose" whatever space we had
            // allocated before. Those first 3*8B = 24B are now lost, as the
            // pointer for v moves up to the first free space.
            //
            // let's look at an example on a machine with 4kB pages.
            //
            // note: each `x` represents a byte of allocated space, each dash is
            // a byte of unallocated space
            //
            // before calling `try_reserve_exact`:
            //
            // [ xxx | -------------------- ... ]
            //   ^     ^
            //   |     unallocated, 4kB - 24B = 4072B remaining
            //   allocated for v
            //
            // after calling `try_reserve_exact`
            //
            // [ xxx | xxxxxxxxxxxxxxxxxxxx ... ]
            //   ^     ^
            //   |     reallocated v
            //   unreachable space
            //
            // since the space v got reallocated into only has 4072B remaining,
            // we can only fit 4072 / 8 = 509 elements into it; we lost those
            // first 3 bytes which would have totalled up to 512 elements.
            //
            // note: on macos with 16kB pages, we would land on 16336B of space
            // that v gets reallocated into, allowing for up to 2042 additional
            // elements.

            let old_capacity = v.capacity();
            let maximum_additional_elements = elements_per_page - 2 * old_capacity;

            let x = v.try_reserve_exact(maximum_additional_elements);
            assert!(x.is_ok(), "{:?}", x);

            v.fill(2);
            for i in v.len()..(elements_per_page - old_capacity) {
                v.push(i as u64);
            }

            // trying to push another element would now result in a SIGABRT.
            // v would have to be reallocated into a space of 2 memory pages,
            // but the allocator itself currently only holds 1 page and it
            // cannot grow. thus, the allocation fail, and the program crashes.
            // unfortunately, there is no `try_push` or something like that that
            // gracefully catches the failed allocation so we would test against
            // it. i would have to overwrite the abort signal handler just for
            // this on push, and i didn't feel like doing that.
            // v.push(1);
        }

        allocator.reset();
        assert_eq!(allocator.get_offset(), 0);

        // after the reset, allocating a new vec and pushing a number should
        // modify the data such that the first non-zero number is that
        // number. it's important that the vec we are allocating is the
        // exact same type we used earlier, because otherwise we might get a
        // different number of front padded zeroes.
        {
            let mut v: Vec<u64, _> = Vec::with_capacity_in(elements_per_page, &allocator);
            v.push(62);

            let first_non_zero = allocator.get_data().iter().find(|&&x| x != 0).unwrap();
            assert_eq!(*first_non_zero, 62);
        }
    }

    #[test]
    fn rounded_capacity_must_fit_isize() {
        assert_eq!(
            round_capacity(isize::MAX as usize, 1).unwrap(),
            isize::MAX as usize
        );
        assert!(round_capacity(isize::MAX as usize, 2).is_err());
    }

    #[test]
    fn new_with_pages_overflow_returns_error() {
        // `page_size * usize::MAX` overflows, so the constructor must fail
        // without attempting a real mapping.
        assert!(BumpAllocator::new_with_pages(usize::MAX).is_err());
    }

    #[test]
    fn test_alignment_and_failed_allocation() {
        let allocator = BumpAllocator::new_with_bytes(64).unwrap();

        // allocating one byte first deliberately leaves the next free address
        // unsuitable for a u64. the allocator must skip a few padding bytes so
        // that the second pointer is divisible by u64's required alignment.
        let byte = allocator.allocate(Layout::new::<u8>()).unwrap();
        let number = allocator.allocate(Layout::new::<u64>()).unwrap();
        let byte_address = byte.cast::<u8>().as_ptr().addr();
        let number_address = number.cast::<u8>().as_ptr().addr();

        assert_eq!(number_address % align_of::<u64>(), 0);
        assert!(number_address >= byte_address + size_of::<u8>());
        assert_eq!(
            allocator.get_offset(),
            number_address - byte_address + size_of::<u64>()
        );

        // `Vec::push` aborts the process when its allocator cannot grow, but
        // calling Allocator::allocate directly lets us inspect that failure.
        // a rejected allocation must not consume any of the remaining space.
        let offset_before_failed_allocation = allocator.get_offset();
        let layout_larger_than_remaining_space =
            Layout::from_size_align(allocator.get_capacity(), 1).unwrap();
        let result = allocator.allocate(layout_larger_than_remaining_space);

        assert!(result.is_err());
        assert_eq!(allocator.get_offset(), offset_before_failed_allocation);
    }

    #[test]
    fn grow_and_shrink_last_allocation_in_place() {
        let allocator = BumpAllocator::new_with_bytes(128).unwrap();
        let old_layout = Layout::from_size_align(16, 8).unwrap();
        let grown_layout = Layout::from_size_align(32, 8).unwrap();
        let shrunk_layout = Layout::from_size_align(8, 8).unwrap();

        let allocation = allocator.allocate(old_layout).unwrap();
        let ptr = allocation.cast::<u8>();
        unsafe {
            for i in 0..old_layout.size() {
                ptr.as_ptr().add(i).write(i as u8 + 1);
            }
        }

        let offset_before = allocator.get_offset();
        let grown = unsafe { allocator.grow(ptr, old_layout, grown_layout) }.unwrap();
        assert_eq!(grown.cast::<u8>(), ptr);
        assert_eq!(allocator.get_offset(), offset_before + 16);
        unsafe {
            for i in 0..old_layout.size() {
                assert_eq!(ptr.as_ptr().add(i).read(), i as u8 + 1);
            }
        }

        let shrunk = unsafe { allocator.shrink(ptr, grown_layout, shrunk_layout) }.unwrap();
        assert_eq!(shrunk.cast::<u8>(), ptr);
        assert_eq!(allocator.get_offset(), offset_before - 8);
        unsafe {
            for i in 0..shrunk_layout.size() {
                assert_eq!(ptr.as_ptr().add(i).read(), i as u8 + 1);
            }
        }
    }

    #[test]
    fn grow_non_last_allocation_moves_and_copies() {
        let allocator = BumpAllocator::new_with_bytes(128).unwrap();
        let layout = Layout::from_size_align(8, 8).unwrap();
        let first = allocator.allocate(layout).unwrap().cast::<u8>();
        unsafe { first.as_ptr().write_bytes(0x5a, layout.size()) };
        let _blocker = allocator.allocate(layout).unwrap();

        let grown_layout = Layout::from_size_align(16, 8).unwrap();
        let grown = unsafe { allocator.grow(first, layout, grown_layout) }.unwrap();
        assert_ne!(grown.cast::<u8>(), first);
        unsafe {
            assert!(
                std::slice::from_raw_parts(grown.cast::<u8>().as_ptr(), 8)
                    .iter()
                    .all(|&byte| byte == 0x5a)
            );
        }
    }

    #[test]
    fn failed_in_place_grow_does_not_advance_cursor() {
        let allocator = BumpAllocator::new_with_bytes(16).unwrap();
        let old_layout = Layout::from_size_align(8, 8).unwrap();
        let ptr = allocator.allocate(old_layout).unwrap().cast::<u8>();
        let offset_before = allocator.get_offset();
        let too_large = Layout::from_size_align(allocator.get_capacity() + 1, 8).unwrap();

        assert!(unsafe { allocator.grow(ptr, old_layout, too_large) }.is_err());
        assert_eq!(allocator.get_offset(), offset_before);
    }

    #[test]
    fn test_multiple_allocations() {
        let allocator = BumpAllocator::new_with_bytes(64).unwrap();

        {
            let mut v: Vec<u64, _> = Vec::new_in(&allocator);
            v.push(62);

            let first_non_zero_idx: usize =
                allocator.get_data().iter().position(|&x| x != 0).unwrap();
            assert_eq!(allocator.get_data()[first_non_zero_idx], 62);

            let mut w: Vec<u64, _> = Vec::new_in(&allocator);
            w.push(101);

            // NOTE: .position() is always relative to the actualy slice!
            // so if the slice starts at first_non_zero_idx + 1, when we
            // check what number is at that spot, we need to add that offset
            // to the index
            let second_non_zero_idx: usize = allocator.get_data()[first_non_zero_idx + 1..]
                .iter()
                .position(|&x| x != 0)
                .unwrap()
                + first_non_zero_idx
                + 1;

            assert_eq!(allocator.get_data()[second_non_zero_idx], 101);

            // ensure that v and w are still intact
            assert_eq!(v[0], 62);
            assert_eq!(w[0], 101);

            // pushing a couple more elements should lead to a realloction
            v.push(63);
            v.push(64);
            v.push(65);
            v.push(66);

            // collect non-zero values in the data, to see the reallocation
            let non_zero_data: Vec<u8> = allocator.get_non_zero_data_vec();

            let expected = vec![
                62, 63, 64, 65,  // pre-reallocation v
                101, // w
                62, 63, 64, 65, 66, // post-reallocation v
            ];

            assert_eq!(non_zero_data, expected);
        }
    }
}

/// scoped checkpoints backed by a [`BumpAllocator`].
#[cfg(feature = "scratch")]
pub mod scratch {
    use super::*;

    /// A scratch allocator based on this crate's bump allocator.
    ///
    /// You can think of a scratch allocator as a small scratch pad type of
    /// memory that you use in a small scope that allocates into your original
    /// allocator, but resets it to its state before the scratch was created
    /// when the scratch is dropped.
    ///
    /// This is useful to keep the base allocator a bit more clean and lean,
    /// because you can create several small checkpoints to reset it to, but
    /// still have all of its upsides.
    ///
    /// NOTE: scratch allocators are inherently unsafe, hence why I marked the
    /// constructor unsafe. creating one does not stop direct use of the
    /// underlying bump allocator or the creation of another scratch over the
    /// same memory. [`ScratchAllocator::new`] documents the complete rules,
    /// including the lifetime rule that every allocation made through the
    /// scratch must stop being used before the scratch is reset or dropped.
    ///
    /// # Usage
    ///
    /// ```
    /// use simplealloc::bump::BumpAllocator;
    /// use simplealloc::bump::scratch::ScratchAllocator;
    ///
    /// // Construct a new BumpAllocator with 2 memory pages of capacity
    /// let bump_allocator = BumpAllocator::new_with_pages(2).unwrap();
    ///
    /// let mut v: Vec<u64, _> = Vec::new_in(&bump_allocator);
    /// v.push(42);
    /// v.push(420);
    ///
    /// assert_eq!(v[0], 42);
    /// assert_eq!(v[1], 420);
    ///
    /// {
    ///     // now let's construct a scratch allocator.
    ///     // the idea is that this allocator will now allocate into the bump
    ///     // allocator's buffer, but when the scratch is dropped, the bump's
    ///     // offset is reset to where it was before the scratch was created.
    ///     let scratch = unsafe { ScratchAllocator::new(&bump_allocator) };
    ///
    ///     let mut w: Vec<u64, _> = Vec::new_in(&scratch);
    ///     w.push(21);
    ///     assert_eq!(w[0], 21);
    ///
    ///     // v is also still intact
    ///     assert_eq!(v[0], 42);
    ///     assert_eq!(v[1], 420);
    /// }
    ///
    /// // now that the scratch is dropped the bump allocator is mostly back to
    /// // the state it was before. the scratch's data is still in the bump's
    /// // buffer, but it's unreachable and is free to be overwritten. feel
    /// // free to check the test suite for a couple ways you can ensure these
    /// // properties are held.
    /// ```
    // a scratch owns no allocation buffer and only forwards requested Layouts
    // to the backing allocator. cache-line alignment would only add padding to
    // this wrapper; it would not change the alignment of allocated memory.
    pub struct ScratchAllocator<'a> {
        /// The [BumpAllocator] underneath [Self].
        ref_allocator: &'a BumpAllocator,
        /// bump offset at the moment the scratch was created.
        checkpoint: usize,
    }

    impl<'a> ScratchAllocator<'a> {
        /// record the bump allocator's current position and use it as a scratch
        /// checkpoint.
        ///
        /// constructing a scratch does not allocate any memory by itself.
        ///
        /// # Safety
        ///
        /// the scratch requires exclusive control of the backing bump
        /// allocator's cursor. while this scratch exists:
        ///
        /// - do not allocate through the underlying bump allocator directly
        /// - do not reset the underlying bump allocator
        /// - do not create or use another scratch over the same bump allocator
        /// - do not trigger reallocations of collections which use the
        ///   underlying bump allocator directly
        ///
        /// in other words, do not move the bump allocator's cursor
        /// independently of the scratch. resetting the scratch could then make
        /// live allocations overlap.
        ///
        /// every allocation made through the scratch, including raw pointers
        /// returned by [`Allocator::allocate`], must stop being used before the
        /// scratch is reset or dropped. [`Drop`] performs an implicit reset,
        /// rewinding the cursor to the saved checkpoint. raw blocks do not
        /// carry a Rust borrow, so the compiler cannot enforce this rule; it is
        /// the caller's responsibility.
        pub unsafe fn new(ref_allocator: &'a BumpAllocator) -> Self {
            // copy the current offset. restoring it later puts the bump
            // allocator back at exactly this position.
            let checkpoint = unsafe { *ref_allocator.inner.get() };
            Self {
                ref_allocator,
                checkpoint,
            }
        }

        /// discard every allocation made through this scratch and return the
        /// underlying bump allocator to the saved checkpoint.
        ///
        /// this requires a mutable reference, so the borrow checker prevents a
        /// reset while a collection still borrows the scratch. raw blocks from
        /// [`Allocator::allocate`] are not tied to that borrow and must no
        /// longer be used when resetting. the old bytes are not zeroed; they
        /// simply become available for later allocations to overwrite.
        ///
        /// unlike [`BumpAllocator::reset`], this does not return all the way to
        /// the beginning of the chunk. allocations made before the scratch
        /// remain intact.
        pub fn reset(&mut self) {
            unsafe { *self.ref_allocator.inner.get() = self.checkpoint };
        }
    }

    unsafe impl<'a> Allocator for ScratchAllocator<'a> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
            // the scratch owns no memory itself; it only changes where the
            // underlying bump allocator will be restored to.
            self.ref_allocator.allocate(layout)
        }

        /// # Safety
        ///
        /// the safety contract is inherited from [`Allocator::deallocate`];
        /// this implementation is a deliberate no-op.
        unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
            // individual deallocation remains a no-op. reset or Drop reclaims
            // all memory allocated after the checkpoint at once.
        }
    }

    impl<'a> Drop for ScratchAllocator<'a> {
        fn drop(&mut self) {
            // dropping is an automatic reset, which is what gives the scratch
            // allocator its scoped behavior.
            self.reset();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn test() {
            let mut bump_alloc = BumpAllocator::new_with_bytes(128).unwrap();

            // we are going to to set this in a moment to save where the bump
            // allocator should be soft_reset to after the scratch is dropped.
            let checkpoint_offset: usize;
            {
                let mut v: Vec<usize, _> = Vec::with_capacity_in(4, &bump_alloc);
                v.push(1);
                v.push(2);
                v.push(3);
                v.push(4);
                let test: Vec<u8> = bump_alloc.get_non_zero_data_vec();
                assert_eq!(test, vec![1, 2, 3, 4]);

                let mut scratch = unsafe { ScratchAllocator::new(&bump_alloc) };
                checkpoint_offset = scratch.checkpoint;
                {
                    let mut w: Vec<usize, _> = Vec::with_capacity_in(8, &scratch);
                    w.push(11);
                    w.push(12);
                    w.push(13);
                    w.push(14);

                    let test: Vec<u8> = bump_alloc.get_non_zero_data_vec();
                    assert_eq!(test, vec![1, 2, 3, 4, 11, 12, 13, 14]);
                }

                scratch.reset();
                assert_eq!(bump_alloc.get_offset(), scratch.checkpoint);

                {
                    let mut w: Vec<usize, _> = Vec::with_capacity_in(16, &scratch);
                    w.push(21);
                    w.push(22);
                    w.push(23);
                    w.push(24);

                    let test: Vec<u8> = bump_alloc.get_non_zero_data_vec();
                    assert_eq!(test, vec![1, 2, 3, 4, 21, 22, 23, 24]);
                }
            }
            assert_eq!(bump_alloc.get_offset(), checkpoint_offset);
            bump_alloc.reset();
        }
    }
}
