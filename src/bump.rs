/* smalloc/bump.rs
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
/// use smalloc::bump::BumpAllocator;
///
/// #[cfg(not(feature = "nightly"))]
/// use allocator_api2::alloc::{AllocError, Allocator};
/// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
///
/// // Construct a new BumpAllocator with a capacity of at least 32 bytes.
/// // NOTE: the allocated memory is always rounded up to a full memory page.
/// let allocator = BumpAllocator::new_with_bytes(32).unwrap();
///
/// let mut v: AVec<u64, _> = AVec::new_in(allocator);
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
///     old that you wrote to still technically exists, but is now unreachable.
///
/// There are also caveats though:
///
///   - whenever something that has been allocated into this allocator is
///     dropped, it is not going to be deallocated; its memory is just
///     unreachable. thus, any custom `Drop` logic won't fire
///
///   - an allocator like this is not thread safe, and thus doesn't implement
///     neither `Send` nor `Sync`. if you want to use allocators in a threaded
///     context, you will need to construct a new allocator per thread. it is
///     absolutely possible to write thread-safe allocators by wrapping the
///     sensitive bits in some sort of lock, but you need to be very careful
///     with how and when you are allow the `reset` method to be used.
///
/// Speaking of resets, here is an example for how to use that!
///
/// ```
/// use smalloc::bump::BumpAllocator;
///
/// #[cfg(not(feature = "nightly"))]
/// use allocator_api2::alloc::{AllocError, Allocator};
/// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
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
///     let mut v: AVec<u64, _> = AVec::new_in(&allocator);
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
// to align the whole struct to the size of a cache line. this prevents false
// sharing from this allocator, by making sure that nothing else sits on the
// same cache line. otherwise, if the allocator shared a cache line with other
// data that is shared among threads, and those threads write to that piece of
// data, our cache line with our allocator would need to be invalidated leading
// to a cache miss in our thread.
#[repr(align(64))]
pub struct BumpAllocator {
    /// In order to pass around shared references to the [BumpAllocator] without
    /// losing the ability to modify the fields, we wrap those fields that need
    /// modification into this [UnsafeCell].
    ///
    /// This makes the [BumpAllocator] inherently impossible to be sync, and
    /// that's a good thing. You could make it sync by using some sort of lock
    /// instead, but even then you will need to make sure that two different
    /// threads can only ever allocate into the [BumpAllocator]; no one can ever
    /// call the [BumpAllocator::reset] method.
    inner: UnsafeCell<Inner>,

    /// the pointer to the memory chunk we are managing.
    base_ptr: *mut libc::c_void,

    /// The maximum capacity for this allocator. This is always a multiple of a
    /// page size.
    capacity: usize,
}

#[derive(Copy, Clone)]
struct Inner {
    /// Pointer to where the next allocation my start, sans alignment.
    offset_ptr: *mut libc::c_void,

    /// Number of bytes the [Inner::offset_ptr] is offset from the
    /// [BumpAllocator::base_ptr].
    offset: usize,
}

unsafe impl Allocator for BumpAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        match self.try_calc_alignment_offset(layout) {
            AlignmentResult::Offset(x) => unsafe { Ok(self.allocate_into_chunk(x, layout.size())) },
            AlignmentResult::ChunkExhausted | AlignmentResult::Error => Err(AllocError),
        }
    }

    unsafe fn deallocate(&self, _: NonNull<u8>, _: Layout) {
        // No op, because you cannot dealloc from a bump allocator
    }
}

impl BumpAllocator {
    /// Builds a new bump allocator allocating the given number of memory pages.
    ///
    /// Panics if the resulting `capacity == usize::MAX`.
    pub fn new_with_pages(n_pages: usize) -> Result<Self, AllocError> {
        let bytes = get_page_size().saturating_mul(n_pages);
        if bytes == usize::MAX {
            panic!(
                "During BumpAllocator::new_with_pages: page size * n_pages must not reach or exceed usize::MAX"
            );
        }
        Self::new_with_bytes(bytes)
    }

    /// Builds a new bump allocator with the given capacity.
    ///
    /// The capacity parameter will not be adhered to strictly. Instead the
    /// buffer will always contain a multiple of the system's page size, but
    /// always enough to contain the the given capacity.
    ///
    /// Panics if `capacity == usize::MAX`.
    pub fn new_with_bytes(capacity: usize) -> Result<Self, AllocError> {
        let page_size = get_page_size();
        let capacity = if capacity.is_multiple_of(page_size) {
            capacity
        } else {
            capacity.next_multiple_of(get_page_size())
        };
        assert!(capacity < usize::MAX);

        #[cfg(unix)]
        let base_ptr = unsafe {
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
                // the remaining to are unused when when libc::MAP_ANONYMOUS is set
                -1,
                0,
            );

            if ptr == libc::MAP_FAILED {
                return Err(AllocError);
            }

            ptr
        };

        #[cfg(windows)]
        let base_ptr = unsafe {
            // NOTE: THIS IS UNTESTED
            use winapi::um;

            um::memoryapi::VirtualAlloc(
                winapi::shared::ntdef::NULL,
                capacity,
                um::winnt::MEM_COMMIT,
                um::winnt::PAGE_READWRITE,
            )
        };

        if base_ptr.is_null() {
            Err(AllocError)
        } else {
            Ok(Self {
                base_ptr,
                capacity,
                inner: UnsafeCell::new(Inner {
                    offset_ptr: base_ptr,
                    offset: 0,
                }),
            })
        }
    }

    /// Set the allocator's internal offsets to the beginning of its memory
    /// chunk.
    ///
    /// In effect, this "clears" the allocator such that you can reuse its
    /// memory without requesting new memory from the OS.
    ///
    /// Due to this method requiring a mutable reference to the allocator, this
    /// method cannot be used while there's still anything holding a reference
    /// to the arena in the same scope. This is to ensure that we do not create
    /// dangling pointers leading to illegal memory accesses.
    pub fn reset(&mut self) {
        let inner: &mut Inner = unsafe { &mut *self.inner.get() };
        inner.offset = 0;
        inner.offset_ptr = self.base_ptr;
    }

    pub(crate) fn dealloc(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.base_ptr, self.capacity)
        };

        #[cfg(windows)]
        unsafe {
            use winapi::um;
            um::memoryapi::VirtualFree(self.base_ptr, self.capacity, um::winnt::MEM_RELEASE);
        };
    }
}

impl Drop for BumpAllocator {
    fn drop(&mut self) {
        self.dealloc()
    }
}

impl SmallocAllocator for BumpAllocator {
    fn get_capacity(&self) -> usize {
        self.capacity
    }

    fn try_calc_alignment_offset(&self, layout: Layout) -> AlignmentResult {
        let size = layout.size();
        let align = layout.align();
        let inner: &mut Inner = unsafe { &mut *self.inner.get() };
        let current_offset: usize = inner.offset;

        // calculate the bounds of the next allocation. we are using saturating
        // adds to ensure that the pointer address cannot overflow.
        // first, we need to calculate by how much we need to offset the current
        // offset pointer to align the memory address of the next allocation's
        // start to the alignment of the layout. CPUs and compilers assume and
        // optimize under the assumption that memory addresses are aligned,
        // meaning that the address of a memory chunk is an integer multiple of
        // the alignment of the data that lives in that chunk.
        let additional_offset = calc_additional_alignment_offset(inner.offset_ptr.addr(), align);
        let alloc_start_offset = current_offset.saturating_add(additional_offset);
        let alloc_end_offset = alloc_start_offset.saturating_add(size);

        // since we used saturating_add, the highest the alloc_end_offset could
        // be is usize::MAX. if that is reached, one of our earlier additions
        // would have likely overflown, so we return an error here.
        // since the constructor asserts that the capacity must smaller than
        // usize::MAX, at most this comparison could turn out to be
        // `usize::MAX > usize::MAX - 1`, in which case we error out.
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
        unsafe {
            let inner: &mut Inner = &mut *self.inner.get();
            let alloc_start_ptr = inner.offset_ptr.add(alloc_start_offset);
            inner.offset += alloc_start_offset + size;
            inner.offset_ptr = alloc_start_ptr.add(size);
            NonNull::from(std::slice::from_raw_parts(
                alloc_start_ptr as *const u8,
                size,
            ))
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

    #[cfg(test)]
    fn get_offset(&self) -> usize {
        unsafe { (*self.inner.get()).offset }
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

        let elements_per_page = get_page_size() / 8;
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

            for i in 0..v.len() {
                v[i] = 2;
            }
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
            let mut v: AVec<u64, _> = AVec::with_capacity_in(elements_per_page, &allocator);
            v.push(62);

            let first_non_zero = allocator.get_data().iter().find(|&&x| x != 0).unwrap();
            assert_eq!(*first_non_zero, 62);
        }
    }

    #[test]
    fn test_multiple_allocations() {
        let allocator = BumpAllocator::new_with_bytes(64).unwrap();

        {
            let mut v: AVec<u64, _> = AVec::new_in(&allocator);
            v.push(62);

            let first_non_zero_idx: usize =
                allocator.get_data().iter().position(|&x| x != 0).unwrap();
            assert_eq!(allocator.get_data()[first_non_zero_idx], 62);

            let mut w: AVec<u64, _> = AVec::new_in(&allocator);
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
    /// NOTE: scratch allocators are inherintly unsafe, hence why I marked the
    /// constructor unsafe. The reason for this is that creating the scratch
    /// does not stop you from interacting with the original allocator.
    /// Whenever you create a scratch allocator, you need to make sure that:
    ///
    /// - you don't reset the underlying allocator
    /// - you don't allocate new data into the underlying allocator
    /// - you don't trigger any reallocations of objects that have been
    ///   allocated into the underlying allocator
    ///
    /// # Usage
    ///
    /// ```
    /// use smalloc::bump::BumpAllocator;
    /// use smalloc::bump::scratch::ScratchAllocator;
    ///
    /// #[cfg(not(feature = "nightly"))]
    /// use allocator_api2::alloc::{AllocError, Allocator};
    /// type AVec<T, A> = allocator_api2::vec::Vec<T, A>;
    ///
    /// // Construct a new BumpAllocator with 2 memory pages of capacity
    /// let bump_allocator = BumpAllocator::new_with_pages(2).unwrap();
    ///
    /// let mut v: AVec<u64, _> = AVec::new_in(&bump_allocator);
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
    ///     let scratch = unsafe { ScratchAllocator::new(&bump_allocator).unwrap() };
    ///
    ///     let mut w: AVec<u64, _> = AVec::new_in(&scratch);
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
    /// // buffer, but it's unreachabale and is free to be overwritten. feel
    /// // free to check the test suite for a couple ways you can ensure these
    /// // properties are held.
    /// ```
    #[repr(align(64))]
    pub struct ScratchAllocator<'a> {
        /// The [BumpAllocator] underneath [Self].
        ref_allocator: &'a BumpAllocator,

        pre_checkpoint: Inner,
        post_checkpoint: Inner,
    }

    impl<'a> ScratchAllocator<'a> {
        /// # SAFETY
        /// ensure that you don't reference or push into the allocator you are
        /// passing as an argument, while this scratch allocator is in scope.
        pub unsafe fn new(ref_allocator: &'a BumpAllocator) -> Result<Self, AllocError> {
            // get a memory address in the allocator that is 64byte aligned.
            // use that as the new base_ptr.
            let ref_inner = unsafe { &mut *ref_allocator.inner.get() };
            let pre_checkpoint = *ref_inner;

            let ref_offset_ptr = ref_inner.offset_ptr;
            let ref_offset = ref_inner.offset;
            let required_alignment_offset =
                calc_additional_alignment_offset(ref_offset_ptr.addr(), 64);

            if ref_offset.saturating_add(required_alignment_offset) > ref_allocator.capacity {
                return Err(AllocError);
            }

            ref_inner.offset_ptr = unsafe { ref_inner.offset_ptr.add(required_alignment_offset) };
            ref_inner.offset += required_alignment_offset;

            Ok(Self {
                ref_allocator,
                pre_checkpoint,
                post_checkpoint: *ref_inner,
            })
        }

        /// Set the allocator's internal offsets to the beginning of its memory
        /// chunk.
        ///
        /// In effect, this "clears" the allocator such that you can reuse its
        /// memory without requesting new memory from the OS.
        ///
        /// Due to this method requiring a mutable reference to the allocator,
        /// this method cannot be used while there's still anything holding a
        /// reference to the arena in the same scope. This is to ensure that we
        /// do not create dangling pointers leading to illegal memory accesses.
        ///
        /// Unlike other `reset` methods, keep in mind that for a scratch
        /// allocator this resets its state to what it was after constructing
        /// the scratch itself. This does not further influence the underlying
        /// allocator.
        pub fn reset(&mut self) {
            let inner: &mut Inner = unsafe { &mut *self.ref_allocator.inner.get() };
            *inner = self.post_checkpoint;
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
            let inner: &mut Inner = unsafe { &mut *self.ref_allocator.inner.get() };
            *inner = self.pre_checkpoint;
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
                let mut v: AVec<usize, _> = AVec::with_capacity_in(4, &bump_alloc);
                v.push(1);
                v.push(2);
                v.push(3);
                v.push(4);
                let test: Vec<u8> = bump_alloc.get_non_zero_data_vec();
                assert_eq!(test, vec![1, 2, 3, 4]);

                let mut scratch = unsafe { ScratchAllocator::new(&bump_alloc).unwrap() };
                checkpoint_offset = scratch.pre_checkpoint.offset;
                {
                    let mut w: AVec<usize, _> = AVec::with_capacity_in(8, &scratch);
                    w.push(11);
                    w.push(12);
                    w.push(13);
                    w.push(14);

                    let test: Vec<u8> = bump_alloc.get_non_zero_data_vec();
                    assert_eq!(test, vec![1, 2, 3, 4, 11, 12, 13, 14]);
                }

                scratch.reset();
                assert_eq!(bump_alloc.get_offset(), scratch.post_checkpoint.offset);

                {
                    let mut w: AVec<usize, _> = AVec::with_capacity_in(16, &scratch);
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
