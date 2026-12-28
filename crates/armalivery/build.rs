//! Builds the icon into the program.

use std::env;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let icon = root.join("assets/logo/icon.ico");
    println!("cargo::rerun-if-changed={}", icon.display());
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon(icon.to_str().unwrap());
    resource
        .set("ProductName", "ArmaLivery")
        .set("FileDescription", "ArmaLivery")
        .set("LegalCopyright", "MIT OR Apache-2.0");
    resource.compile().expect("the icon could not be built in");
}
