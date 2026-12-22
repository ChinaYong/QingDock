fn main() {
    let target = std::env::var("TARGET").expect("Cargo target");
    #[cfg(feature = "tauri-ui")]
    if target.contains("windows") {
        println!("cargo:rerun-if-changed=../frontend/dist");
        tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
            tauri_build::AppManifest::new().commands(&["home_request", "pick_request", "settings_request", "quick_request"]),
        )).expect("prepare Tauri frontend");
    }
    println!("cargo:rerun-if-changed=qingdock.manifest");
    println!("cargo:rerun-if-env-changed=QINGDOCK_BUILD_COMMIT");
    if let Ok(commit) = std::env::var("QINGDOCK_BUILD_COMMIT") {
        assert!(
            commit.len() == 40 && commit.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
            "QINGDOCK_BUILD_COMMIT must be a full lowercase Git SHA"
        );
        println!("cargo:rustc-env=QINGDOCK_EMBEDDED_COMMIT={commit}");
    }
    // Request visual styles and the v6 list-view implementation for the Windows package.
    if !cfg!(feature = "tauri-ui") && target.ends_with("windows-msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("manifest directory");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFESTINPUT:{dir}/qingdock.manifest");
    }
}
