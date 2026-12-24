fn main() {
    println!("cargo:rerun-if-changed=qingdock.manifest");
    println!("cargo:rerun-if-env-changed=QINGDOCK_BUILD_COMMIT");
    if let Ok(commit) = std::env::var("QINGDOCK_BUILD_COMMIT") {
        assert!(
            commit.len() == 40
                && commit
                    .bytes()
                    .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
            "QINGDOCK_BUILD_COMMIT must be a full lowercase Git SHA"
        );
        println!("cargo:rustc-env=QINGDOCK_EMBEDDED_COMMIT={commit}");
    }
    // Request visual styles and the v6 list-view implementation for the Windows package.
    if std::env::var("TARGET").is_ok_and(|t| t.ends_with("windows-msvc")) {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("manifest directory");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFESTINPUT:{dir}/qingdock.manifest");
    }
}
