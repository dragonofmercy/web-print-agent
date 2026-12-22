use std::path::Path;
use std::{env, fs};

const ICON: &str = "assets/icon.ico";

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=app.manifest");

    // The tray, window and notification icons, decoded here so that the agent needs no ICO reader.
    let out = env::var("OUT_DIR").unwrap();
    let out = Path::new(&out);
    let icon = ico::IconDir::read(fs::File::open(ICON).unwrap()).unwrap();
    for entry in icon.entries() {
        match entry.width() {
            size @ (32 | 64) => fs::write(out.join(format!("icon-{size}.rgba")), entry.decode().unwrap().rgba_data()).unwrap(),
            256 => fs::write(out.join("logo.png"), entry.data()).unwrap(),
            _ => {}
        }
    }

    // FileVersion and ProductVersion default to CARGO_PKG_VERSION.
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ICON)
        .set_manifest_file("app.manifest")
        .set("ProductName", "Web Print Agent")
        .set("CompanyName", "DragonOfMercy")
        .set("FileDescription", "Web Print Agent");
    res.compile().expect("Windows resource compilation failed");
}
