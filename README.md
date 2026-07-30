# smalloc

small Rust library providing custom allocators.

this project is meant to be useful both as a library and as readable example
code for learning how allocators work in Rust. the source contains diagrams,
worked examples and tests which inspect written bytes and allocator
bookkeeping.

## allocators

- `BumpAllocator` owns one fixed-size memory chunk. allocations move a pointer
  forward and individual deallocations do nothing. resetting the allocator
  makes the complete chunk reusable at once.
- `ArenaAllocator` links bump allocators together. when the current region is
  full, the arena moves to an existing region or attempts to create a larger
  one.
- both allocators have optional scratch allocators. a scratch records a
  checkpoint, handles temporary allocations and restores that checkpoint when
  dropped.

all requested capacities are rounded up to complete operating-system memory
pages. stable Rust uses `allocator-api2`; the `nightly` feature uses Rust's
native allocator API instead.

## reading the source

`src/lib.rs` contains the shared alignment calculation and allocator helpers.
`src/bump.rs` builds the fixed-size allocator from those pieces. `src/arena.rs`
then builds the growable allocator as a linked list of bump allocators. reading
them in that order is probably the easiest way through the project.

## usage

```rust
use allocator_api2::vec::Vec;
use smalloc::bump::BumpAllocator;

let mut allocator = BumpAllocator::new_with_pages(1).unwrap();

{
    let mut v = Vec::new_in(&allocator);
    v.extend([1, 2, 3, 4, 5]);
    assert_eq!(&v[..], &[1, 2, 3, 4, 5]);
}

allocator.reset();
```

`Vec::new_in` is provided by `allocator_api2` on stable Rust. see the API
documentation for more examples, including the growable `ArenaAllocator` and
the `scratch` feature.

## caveats

`Allocator::allocate` returns raw, uninitialized bytes. the allocator does not
call `new()`, `Default::default()`, or any other constructor, and it does not
run destructors when the arena is reset. use `Box::new_in`, `Vec::new_in`, or
other allocator-aware collections so their own `Drop` implementations run and
clean up the resources they own.

objects that themselves heap-allocate (for example `String`, `Vec`, or
`HashMap`) store their internal buffer on the global allocator by default,
even when the object header lives inside a `BumpAllocator` or
`ArenaAllocator`. to keep those buffers inside the arena as well, construct the
inner collection with the same allocator:

```rust
use allocator_api2::vec::Vec;
use smalloc::bump::BumpAllocator;

let allocator = BumpAllocator::new_with_pages(1).unwrap();

// the String header is in the arena, but its character buffer is on the global heap
let s = Box::new_in(String::from("hello"), &allocator);

// both the Vec header and its buffer are inside the arena
let mut v: Vec<u64, _> = Vec::new_in(&allocator);
v.extend([1, 2, 3]);
```

because individual deallocation is a no-op, a growing collection that
reallocates leaves its old buffer behind in the arena. that memory becomes
unreachable until the next reset. pre-reserving capacity avoids this waste.

## platform support

- Unix targets using `mmap`/`munmap` (Linux and macOS are tested explicitly)
- Windows targets using `VirtualAlloc`/`VirtualFree`
- other target families are not supported and produce a compile-time error

## development

features `arena` and `scratch` are enabled by default. the examples embedded in
the API documentation can be run alongside the tests with:

```sh
cargo test
```

stable `--all-features` is expected to fail because the `nightly` feature enables
unstable Rust APIs.
