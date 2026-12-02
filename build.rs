//! Builds the bundled plugins (`modules/<name>`, each its own crate) so `cargo build` and
//! `cargo run` both produce a zrocore that carries them. The plugins are compiled separately,
//! in their own target folder under OUT_DIR, and their programs are embedded into zrocore,
//! which installs them at startup. The core never links against a plugin's code.

use std::{env, path::PathBuf, process::Command};

/// The bundled plugin crates: package name, and the env var that tells zrocore where the program is.
const PLUGINS: [(&str, &str); 3] = [
    ("zro-mcp", "ZRO_MCP_PROGRAM"),
    ("zro-subagent", "ZRO_SUBAGENT_PROGRAM"),
    ("zro-memory", "ZRO_MEMORY_PROGRAM"),
];

fn main() {
    println!("cargo:rerun-if-changed=modules");
    println!("cargo:rerun-if-changed=Cargo.lock");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let target = out.join("plugin-target");
    for (package, variable) in PLUGINS {
        let status = Command::new(env::var_os("CARGO").expect("CARGO"))
            .args(["build", "--release", "--locked", "--package", package, "--target-dir"])
            .arg(&target)
            // The outer build's settings must not leak into this separate build.
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTFLAGS")
            .status()
            .expect("could not run cargo to build a bundled plugin");
        assert!(status.success(), "building the bundled plugin {package} failed");

        let program = target.join("release").join(format!("{package}{}", env::consts::EXE_SUFFIX));
        println!("cargo:rustc-env={variable}={}", program.display());
    }
}
