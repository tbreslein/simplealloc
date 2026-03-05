use super::*;
use std::{alloc::Layout, cell::UnsafeCell, ptr::NonNull};

// just a static slab of memory that you can allocate into. size needs to be
// known at compile time
#[derive(Debug)]
pub struct BumpAllocator<const CAPACITY: usize> {
    inner: UnsafeCell<Inner<CAPACITY>>,
}

#[derive(Debug, Copy, Clone)]
struct Inner<const CAPACITY: usize> {
    data: [u8; CAPACITY],
    base_ptr: *mut u8,
    offset_ptr: *mut u8,
    offset: usize,
}

unsafe impl<const CAPACITY: usize> Allocator for BumpAllocator<CAPACITY> {
    // fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
    //     let size = layout.size();
    //     let align = layout.align();
    //
    //     unsafe {
    //         // VERSION 3
    //         let inner: &mut Inner<CAPACITY> = &mut *self.inner.get();
    //
    //         let additional_aligned_offset =
    //             calc_additional_alignment_offset(inner.offset_ptr.addr(), align);
    //
    //         let Some(alloc_start_offset) = additional_aligned_offset.checked_add(inner.offset)
    //         else {
    //             return Err(AllocError);
    //         };
    //
    //         match alloc_start_offset.checked_add(size) {
    //             Some(x) if x <= CAPACITY => {}
    //             _ => return Err(AllocError),
    //         }
    //         let alloc_start_ptr = inner.base_ptr.add(alloc_start_offset);
    //
    //         inner.offset_ptr = alloc_start_ptr.add(size);
    //         inner.offset += additional_aligned_offset + size;
    //
    //         dbg!(size);
    //         dbg!(align);
    //         dbg!(additional_aligned_offset);
    //         dbg!(alloc_start_offset);
    //         dbg!(alloc_start_ptr);
    //         dbg!(inner);
    //         let foo = Ok(NonNull::from(std::slice::from_raw_parts(
    //             alloc_start_ptr,
    //             size,
    //         )));
    //         dbg!(&foo);
    //         foo
    //
    //         // if additional_aligned_offset.checked_add(size) + size > CAPACITY {
    //         //     return Err(AllocError);
    //         // }
    //
    //         // let aligned_start = align_ptr_to(inner.offset_ptr, align);
    //         //
    //         // let aligned_end = if let Some(end_addr) = aligned_start.addr().checked_add(size) {
    //         //     // we could also just cast end_addr directly
    //         //     //     end_addr as *mut u8
    //         //     // but the .with_addr method makes sure that the provenance
    //         //     // of the cast address is the same as `aligned_start`.
    //         //     aligned_start.with_addr(end_addr)
    //         // } else {
    //         //     return Err(AllocError);
    //         // };
    //         //
    //         // // make sure we didn't run out of bounds
    //         // let dist = aligned_end.offset_from(inner.base_ptr);
    //         // if dist > CAPACITY {
    //         //     return Err(AllocError);
    //         // }
    //         //
    //         // inner.offset_ptr
    //
    //         // let aligned_end = if aligned_start.addr().checked_add(size).is_some() {
    //         //     aligned_start.add(size)
    //         // } else {
    //         //     return Err(AllocError);
    //         // };
    //
    //         // VERSION 2
    //         // let inner: &mut Inner<CAPACITY> = &mut *self.inner.get();
    //         // let current_offset: usize = inner.offset;
    //         //
    //         // let offset_ptr = inner.base_ptr.add(current_offset);
    //         // let offset_addr = offset_ptr.addr();
    //         // let aligned_offset_addr = align_usize_to(offset_addr, layout.align());
    //         // debug_assert!(aligned_offset_addr.is_multiple_of(layout.align()));
    //         //
    //         // let aligned_alloc_end_addr = match aligned_offset_addr.checked_add(size) {
    //         //     Some(x) => x,
    //         //     None => return Err(AllocError),
    //         // } as *const u8;
    //         //
    //         // if aligned_alloc_end_addr.offset_from_unsigned(inner.base_ptr) > CAPACITY {
    //         //     Err(AllocError)
    //         // } else {
    //         //     // inner.offset += aligned_offset + size;
    //         //     inner.offset += size;
    //         //     Ok(NonNull::from(std::slice::from_raw_parts(
    //         //         aligned_offset_addr as *const u8,
    //         //         size,
    //         //     )))
    //         // }
    //     }
    // }

    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let size = layout.size();
        let align = layout.align();

        unsafe {
            // VERSION 3
            let inner: &mut Inner<CAPACITY> = &mut *self.inner.get();

            let additional_aligned_offset =
                calc_additional_alignment_offset(inner.offset_ptr.addr(), align);

            let Some(alloc_start_offset) = additional_aligned_offset.checked_add(inner.offset)
            else {
                return Err(AllocError);
            };

            match alloc_start_offset.checked_add(size) {
                Some(x) if x <= CAPACITY => {}
                _ => return Err(AllocError),
            }
            let alloc_start_ptr = inner.base_ptr.add(alloc_start_offset);

            inner.offset_ptr = alloc_start_ptr.add(size);
            inner.offset += additional_aligned_offset + size;

            dbg!(size);
            dbg!(align);
            dbg!(additional_aligned_offset);
            dbg!(alloc_start_offset);
            dbg!(alloc_start_ptr);
            dbg!(inner);
            let foo = Ok(NonNull::from(std::slice::from_raw_parts(
                alloc_start_ptr,
                size,
            )));
            dbg!(&foo);
            foo

            // if additional_aligned_offset.checked_add(size) + size > CAPACITY {
            //     return Err(AllocError);
            // }

            // let aligned_start = align_ptr_to(inner.offset_ptr, align);
            //
            // let aligned_end = if let Some(end_addr) = aligned_start.addr().checked_add(size) {
            //     // we could also just cast end_addr directly
            //     //     end_addr as *mut u8
            //     // but the .with_addr method makes sure that the provenance
            //     // of the cast address is the same as `aligned_start`.
            //     aligned_start.with_addr(end_addr)
            // } else {
            //     return Err(AllocError);
            // };
            //
            // // make sure we didn't run out of bounds
            // let dist = aligned_end.offset_from(inner.base_ptr);
            // if dist > CAPACITY {
            //     return Err(AllocError);
            // }
            //
            // inner.offset_ptr

            // let aligned_end = if aligned_start.addr().checked_add(size).is_some() {
            //     aligned_start.add(size)
            // } else {
            //     return Err(AllocError);
            // };

            // VERSION 2
            // let inner: &mut Inner<CAPACITY> = &mut *self.inner.get();
            // let current_offset: usize = inner.offset;
            //
            // let offset_ptr = inner.base_ptr.add(current_offset);
            // let offset_addr = offset_ptr.addr();
            // let aligned_offset_addr = align_usize_to(offset_addr, layout.align());
            // debug_assert!(aligned_offset_addr.is_multiple_of(layout.align()));
            //
            // let aligned_alloc_end_addr = match aligned_offset_addr.checked_add(size) {
            //     Some(x) => x,
            //     None => return Err(AllocError),
            // } as *const u8;
            //
            // if aligned_alloc_end_addr.offset_from_unsigned(inner.base_ptr) > CAPACITY {
            //     Err(AllocError)
            // } else {
            //     // inner.offset += aligned_offset + size;
            //     inner.offset += size;
            //     Ok(NonNull::from(std::slice::from_raw_parts(
            //         aligned_offset_addr as *const u8,
            //         size,
            //     )))
            // }
        }
    }

    unsafe fn deallocate(&self, _: std::ptr::NonNull<u8>, _: std::alloc::Layout) {
        // No op, because you cannot dealloc from a bump allocator
    }
}

impl<const CAPACITY: usize> BumpAllocator<CAPACITY> {
    /// Builds a new bump allocator with the given capacity.
    pub fn new() -> Self {
        let inner = UnsafeCell::new(Inner::<CAPACITY> {
            data: [0u8; CAPACITY],
            base_ptr: std::ptr::null_mut(),
            offset_ptr: std::ptr::null_mut(),
            offset: 0,
        });

        unsafe {
            let inner_mut: &mut Inner<CAPACITY> = &mut *inner.get();
            inner_mut.base_ptr = inner_mut.data.as_mut_ptr();
            inner_mut.offset_ptr = inner_mut.base_ptr;
        }

        Self { inner }
    }

    pub fn reset(&mut self) {
        self.inner.get_mut().offset = 0;
    }
}

#[cfg(test)]
impl<const CAPACITY: usize> AllocatorTest for BumpAllocator<CAPACITY> {
    fn capacity(&self) -> usize {
        CAPACITY
    }

    fn data(&self) -> &[u8] {
        unsafe { &(*self.inner.get()).data }
    }

    fn offset(&self) -> usize {
        unsafe { (*self.inner.get()).offset }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_immediate_allocerror() {
        let allocator = BumpAllocator::<8>::new();
        {
            let mut v: AVec<u64, _> = AVec::new_in(&allocator);
            // fine so far, because new_in doesn't actually allocate
            // anything yet; it just creates the stack variable `v`

            // when we try to reserve elements in v, now it gets heap
            // allocated.
            // As I learned from writing this, as soon as I use the
            // `try_reserve` method, it will try to reserve space for at
            // least 4 elements.
            let e = v.try_reserve(1);
            assert!(e.is_err());

            let kind = e.unwrap_err().kind();
            assert!(matches!(
                kind,
                allocator_api2::collections::TryReserveErrorKind::AllocError { .. }
            ));

            // sanity check: our allocator data should just contain zeros, and the
            // offset should still be at zero.
            let data = allocator.data();
            assert!(data.iter().all(|&x| x == 0), "data = {:?}", data);

            let offset = allocator.offset();
            assert_eq!(offset, 0, "offset = {:?}", offset);
        }
    }

    #[test]
    fn test_small_alloc_success_large_fails() {
        let mut allocator = BumpAllocator::<32>::new();
        let current_offset = allocator.offset();
        assert_eq!(current_offset, 0, "offset = {:?}", current_offset);

        {
            let mut v = test_fill_vec_with_3elements(&allocator);

            // since alignment might add up to (but not including) as many bytes of
            // padding to the front of the allocator, as the alignment of the thing we
            // want to allocate, we cannot safely assume that we can fit exactly 4
            // elements into the buffer; but reserving for 2 additional elements should
            // should definitely raise an error.
            let x = v.try_reserve_exact(2);
            assert!(x.is_err(), "{:?}", x);
        }

        allocator.reset();
        assert_eq!(allocator.offset(), 0);

        // after the reset, allocating a new vec and pushing a number should
        // modify the data such that the first non-zero number is that
        // number. it's important that the vec we are allocating is the
        // exact same type we used earlier, because otherwise we might get a
        // different number of front padded zeroes.
        {
            let mut v: AVec<u64, _> = AVec::new_in(&allocator);
            v.push(62);

            let first_non_zero = allocator.data().iter().find(|&&x| x != 0).unwrap();
            assert_eq!(*first_non_zero, 62);
        }
    }

    #[test]
    fn test_multiple_allocations() {
        let allocator = BumpAllocator::<32>::new();

        {
            let mut v: AVec<u8, _> = AVec::new_in(&allocator);
            v.push(62);

            dbg!(&v);
            dbg!(&allocator.data());
            let first_non_zero_idx: usize = allocator.data().iter().position(|&x| x != 0).unwrap();
            assert_eq!(allocator.data()[first_non_zero_idx], 62);

            let mut w: AVec<u8, _> = AVec::new_in(&allocator);
            w.push(101);

            // NOTE: .position() is always relative to the actualy slice!
            // so if the slice starts at first_non_zero_idx + 1, when we
            // check what number is at that spot, we need to add that offset
            // to the index
            let second_non_zero_idx: usize = allocator.data()[first_non_zero_idx + 1..]
                .iter()
                .position(|&x| x != 0)
                .unwrap()
                + first_non_zero_idx
                + 1;

            assert_eq!(allocator.data()[second_non_zero_idx], 101);

            // ensure that v and w are still intact
            assert_eq!(v[0], 62);
            assert_eq!(w[0], 101);

            // pushing a couple more elements should lead to a realloction
            v.push(63);
            v.push(64);
            v.push(65);
            v.push(66);

            // collect non-zero values in the data, to see the reallocation
            let non_zero_data: Vec<u8> = allocator
                .data()
                .iter()
                .filter(|&&x| x != 0)
                .copied()
                .collect();

            let expected = vec![
                62, 63, 64, 65,  // pre-reallocation v
                101, // w
                62, 63, 64, 65, 66, // post-reallocation v
            ];

            assert_eq!(non_zero_data, expected);
        }
    }
}

pub mod scratch {}
