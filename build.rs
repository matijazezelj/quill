//! macOS: links the libfido2 that scripts/build-libfido2.sh made. On Linux the
//! system's is used, as src/security_key.rs says.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=QUILL_LIBFIDO2");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    // Another folder is for tests, with a fake one.
    let dir = std::env::var_os("QUILL_LIBFIDO2").map_or_else(
        || PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("target/libfido2"),
        PathBuf::from,
    );
    let library = dir.join("lib/libfido2.a");
    println!("cargo:rerun-if-changed={}", library.display());
    if !library.is_file() {
        println!(
            "cargo:warning=run scripts/build-libfido2.sh first: quill can't be linked without it"
        );
    }
    println!(
        "cargo:rustc-link-search=native={}",
        dir.join("lib").display()
    );
    for library in [
        "static=cbor",
        "static=crypto",
        "z",
        "framework=IOKit",
        "framework=CoreFoundation",
    ] {
        println!("cargo:rustc-link-lib={library}");
    }
}
