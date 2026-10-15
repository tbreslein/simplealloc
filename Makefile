.PHONY: all test lint format doc msrv package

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

package:
	cargo package --allow-dirty --list
