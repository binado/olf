fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --locked --all-targets -- -D warnings

test:
    cargo test --workspace --locked
