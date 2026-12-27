fn main() {
    println!("cargo:rerun-if-changed=assets/bootwiz.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/bootwiz.ico")
            .set("CompanyName", "BatchRouter")
            .set("ProductName", "BootWiz")
            .set("FileDescription", "BootWiz")
            .compile()
            .expect("compile the Windows icon");
    }
}
