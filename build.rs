//! Builds the bundled modules (`modules/<name>`, each its own crate) so `cargo build` and
//! `cargo run` both produce a zrocore that carries them. The modules are compiled separately,
//! in their own target folder under OUT_DIR, and their programs are embedded into zrocore,
//! which installs them at startup. The core never links against a module's code.

use std::{env, path::PathBuf, process::Command};

/// The bundled module crates: package name, and the env var that tells zrocore where the program is.
const MODULES: [(&str, &str); 5] = [
    ("zro-mcp", "ZRO_MCP_PROGRAM"),
    ("zro-subagent", "ZRO_SUBAGENT_PROGRAM"),
    ("zro-memory", "ZRO_MEMORY_PROGRAM"),
    ("zro-improve", "ZRO_IMPROVE_PROGRAM"),
    ("zro-skills", "ZRO_SKILLS_PROGRAM"),
];

fn main() {
    println!("cargo:rerun-if-changed=modules");
    println!("cargo:rerun-if-changed=Cargo.lock");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let target = out.join("module-target");
    for (package, variable) in MODULES {
        let status = Command::new(env::var_os("CARGO").expect("CARGO"))
            .args(["build", "--release", "--locked", "--package", package, "--target-dir"])
            .arg(&target)
            // The outer build's settings must not leak into this separate build.
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTFLAGS")
            .status()
            .expect("could not run cargo to build a bundled module");
        assert!(status.success(), "building the bundled module {package} failed");

        let program = target.join("release").join(format!("{package}{}", env::consts::EXE_SUFFIX));
        println!("cargo:rustc-env={variable}={}", program.display());
    }
}
