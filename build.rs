fn main() {
    println!("cargo:rerun-if-changed=assets/DivineLabs.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/DivineLabs.ico")
        .set("ProductName", "DivineLabs Installer")
        .compile()
        .expect("compile Windows installer resources");
}
