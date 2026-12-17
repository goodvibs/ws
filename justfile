# Task runner for ws. Requires: cargo (rustfmt + clippy components),
# lua, nu, plus the dev tools `brew install just stylua selene`.

default:
    @just --list

# Format everything (Rust, generated regions, Lua).
fmt:
    cargo fmt
    cargo run -p ws-gen -- write
    stylua integrations/rex tests/fixtures/rex-smoke-init.lua

# Formatting checks only.
fmt-check:
    cargo fmt --check
    stylua --check integrations/rex tests/fixtures/rex-smoke-init.lua

# Lint only (clippy + Selene over the Lua sources).
lint:
    cargo clippy --workspace --all-targets -- -D warnings
    selene integrations/rex tests/fixtures/rex-smoke-init.lua

# Regenerate the generated regions (nu/ws/mod.nu, integrations/rex/ws.lua).
gen:
    cargo run -p ws-gen -- write

# Generated regions (nu/ws/mod.nu, integrations/rex/ws.lua) are fresh.
gen-check:
    cargo run -p ws-gen -- check

# All static checks; runs no tests.
check: fmt-check lint gen-check

# Test suites (Rust, Lua harness, Nushell interfaces).
test:
    cargo test --workspace
    lua integrations/rex/tests/ws_client_test.lua
    cargo build -p ws-cli -p ws-nu
    nu --no-config-file --plugins target/debug/nu_plugin_ws tests/rust_interfaces.nu

# Everything CI would run.
ci: check test

# Disposable-Rex smoke test (needs `rex` on PATH; not part of `ci`).
smoke:
    cargo build -p ws-cli
    nu --no-config-file tests/rust_rex_smoke.nu
