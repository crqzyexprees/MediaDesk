fn main() {
    let webkit =
        pkg_config::probe_library("webkit2gtk-4.1").expect("WebKitGTK development files required");
    cc::Build::new()
        .file("src/content_filter.c")
        .includes(webkit.include_paths)
        .compile("content_filter");
    println!("cargo:rerun-if-changed=src/content_filter.c");
}
