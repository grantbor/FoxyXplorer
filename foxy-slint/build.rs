fn main() {
    // Desktop version comes from this package, independently of the legacy client.
    println!("cargo:rustc-env=FOXY_APP_VERSION={}", env!("CARGO_PKG_VERSION"));

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=../foxy/assets/icon.ico");
        winresource::WindowsResource::new()
            .set_icon("../foxy/assets/icon.ico")
            .set("ProductName", "FoxyXplorer")
            .set("FileDescription", "FoxyXplorer Desktop")
            .set("OriginalFilename", "foxyxplorer.exe")
            .set("LegalCopyright", "GPL-3.0")
            .compile_for("foxyxplorer")
            .expect("compile FoxyXplorer Windows resources");
    }

    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/main.slint", config)
        .expect("compile FoxyXplorer Slint interface");
}
