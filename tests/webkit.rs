#[cfg(target_os = "macos")]
#[test]
fn webkit_media_and_find() {
    let status = std::process::Command::new("swift")
        .arg("tests/webkit.swift")
        .status()
        .expect("run WebKit checks with the macOS Swift toolchain");
    assert!(status.success(), "WebKit checks failed with {status}");
}
