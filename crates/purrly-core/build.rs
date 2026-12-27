//! Loads `PURRLY_CLIENT_ID` from `.env` at build time so it can be baked into
//! the binary via `env!` without appearing in source control.
//!
//! `PURRLY_CLIENT_ID` already set in the environment takes precedence over
//! `.env` (useful for CI).

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../../.env");
    println!("cargo:rerun-if-env-changed=PURRLY_CLIENT_ID");

    if std::env::var_os("PURRLY_CLIENT_ID").is_some() {
        return;
    }

    let env_path = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../.env");
    let Ok(contents) = std::fs::read_to_string(&env_path) else {
        panic!(
            "PURRLY_CLIENT_ID is not set. Create a .env file in the project root with:\n  \
             PURRLY_CLIENT_ID=<your twitch client id>"
        );
    };

    let value = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| line.strip_prefix("PURRLY_CLIENT_ID="))
        .map(|v| v.trim().trim_matches('"').trim_matches('\''))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| panic!("PURRLY_CLIENT_ID is missing from {}", env_path.display()));

    println!("cargo:rustc-env=PURRLY_CLIENT_ID={value}");
}
