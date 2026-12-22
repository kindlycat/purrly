//! Loads `PURRLY_CLIENT_ID` from `.env` at build time so it can be baked into
//! the binary via `env!` without appearing in source control.
//!
//! `PURRLY_CLIENT_ID` already set in the environment takes precedence over
//! `.env` (useful for CI).

use std::path::Path;

fn main() {
    embed_windows_resources();
    println!("cargo:rerun-if-changed=.env");
    println!("cargo:rerun-if-env-changed=PURRLY_CLIENT_ID");

    if std::env::var_os("PURRLY_CLIENT_ID").is_some() {
        return;
    }

    let env_path = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(".env");
    let Ok(contents) = std::fs::read_to_string(&env_path) else {
        panic!(
            "PURRLY_CLIENT_ID is not set. Create a .env file next to Cargo.toml with:\n  \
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

/// Embeds `assets/purrly.rc` (the exe icon and version info) into the Windows
/// binary. Compiled only when targeting Windows, so the crate still builds on
/// macOS/Linux hosts without a resource compiler.
///
/// The version comes from `Cargo.toml` and is passed to `rc` as preprocessor
/// defines (`/D`), so the resource never drifts out of sync.
#[cfg(target_os = "windows")]
fn embed_windows_resources() {
    println!("cargo:rerun-if-changed=assets/purrly.rc");
    println!("cargo:rerun-if-changed=assets/AppIcon.ico");

    let version = env!("CARGO_PKG_VERSION");
    let (base, pre) = version.split_once('-').unwrap_or((version, ""));
    let mut nums = base.split('.');
    // Windows wants four 16-bit integers. Encode the prerelease as the fourth
    // (0 for a plain release, numbering `-beta.N` after it).
    let build = pre
        .rsplit('.')
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    let file_version = format!(
        "{},{},{},{}",
        nums.next().unwrap_or("0"),
        nums.next().unwrap_or("0"),
        nums.next().unwrap_or("0"),
        build
    );
    let product_version = format!("\"{version}\"");

    embed_resource::compile(
        "assets/purrly.rc",
        [
            format!("PURRLY_FILE_VERSION={file_version}"),
            format!("PURRLY_PRODUCT_VERSION={product_version}"),
        ],
    )
    .manifest_optional()
    .unwrap();
}

#[cfg(not(target_os = "windows"))]
fn embed_windows_resources() {}
