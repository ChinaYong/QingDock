fn main() {
    println!("cargo:rerun-if-changed=qingdock.manifest");
    // Request visual styles and the v6 list-view implementation for the Windows package.
    if std::env::var("TARGET").is_ok_and(|t| t.ends_with("windows-msvc")) {
        let dir = std::env::var("CARGO_MANIFEST_DIR").expect("manifest directory");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=qingdock=/MANIFESTINPUT:{dir}/qingdock.manifest");
    }
}
