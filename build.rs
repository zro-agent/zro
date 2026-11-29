//! Builds the bundled MCP plugin (`bundled/mcp`, its own crate) so `cargo build` and
//! `cargo run` both produce a zrocore that carries it. The plugin is compiled separately,
//! in its own target folder under OUT_DIR, and its program is embedded into zrocore, which
//! installs it at startup. The core never links against the plugin's code.

use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=bundled/mcp/src");
    println!("cargo:rerun-if-changed=bundled/mcp/Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let target = out.join("mcp-target");
    let status = Command::new(env::var_os("CARGO").expect("CARGO"))
        .args(["build", "--release", "--locked", "--package", "zro-mcp", "--target-dir"])
        .arg(&target)
        // The outer build's settings must not leak into this separate build.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .status()
        .expect("could not run cargo to build the bundled MCP plugin");
    assert!(status.success(), "building the bundled MCP plugin (bundled/mcp) failed");

    let program = target.join("release").join(format!("zro-mcp{}", env::consts::EXE_SUFFIX));
    println!("cargo:rustc-env=ZRO_MCP_PROGRAM={}", program.display());
}
