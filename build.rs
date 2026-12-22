fn main() {
    // FileVersion and ProductVersion default to CARGO_PKG_VERSION.
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set_manifest_file("app.manifest")
        .set("ProductName", "Web Print Agent")
        .set("CompanyName", "DragonOfMercy")
        .set("FileDescription", "Web Print Agent");
    res.compile().expect("Windows resource compilation failed");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=app.manifest");
}
