.PHONY: all test lint format doc msrv miri bench package

all: lint format test doc msrv package

test:
	cargo test
	cargo test --release

lint:
	cargo check
	cargo clippy -- -D warnings

format:
	cargo fmt --check

doc:
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --no-default-features
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --no-default-features --features arena
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --no-default-features --features scratch

msrv:
	cargo +1.100 test

# in the nix shell NIGHTLY_CARGO points at the nightly toolchain; its bin dir
# must lead PATH so cargo-miri resolves next to it instead of a rustup proxy.
# outside nix, fall back to a rustup-managed nightly.
# miri isolation is disabled so get_page_size/mmap reach the host OS; pointer
# and aliasing checks still apply to the Rust code, which is where UB would live.
miri:
	# shellcheck disable=SC2157 # $$ is make-escaping, not a literal
	if [ -n "$${NIGHTLY_CARGO:-}" ]; then \
		PATH="$$(dirname "$$NIGHTLY_CARGO"):$$PATH" MIRIFLAGS="-Zmiri-disable-isolation $${MIRIFLAGS:-}" "$$NIGHTLY_CARGO" miri test --all-features; \
	else \
		MIRIFLAGS="-Zmiri-disable-isolation $${MIRIFLAGS:-}" cargo +nightly miri test --all-features; \
	fi

bench:
	cargo bench

package:
	cargo package --allow-dirty --list
