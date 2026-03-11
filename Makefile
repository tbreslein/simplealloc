.PHONY: all test lint format

all: lint format test

test:
	cargo test
lint:
	cargo check && cargo clippy -- -D warnings
format:
	cargo fmt --check
