NAME := kube-oxide

.PHONY: help build release test lint fmt demo clean
help:
	@echo "build   cargo build"
	@echo "release cargo build --release"
	@echo "test    cargo test"
	@echo "lint    cargo clippy --all-targets -- -D warnings && cargo fmt --check"
	@echo "fmt     cargo fmt"
	@echo "demo    run the TUI against built-in demo data"

build:
	cargo build

release:
	cargo build --release

test:
	cargo test

lint:
	cargo clippy --all-targets -- -D warnings
	cargo fmt --check

fmt:
	cargo fmt

demo:
	cargo run --bin kube-oxide -- k9s --demo -A

clean:
	cargo clean
