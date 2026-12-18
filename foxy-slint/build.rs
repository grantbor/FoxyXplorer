fn main() {
    // Match release.yml even while the experimental desktop crate has
    // an independent package version.
    const MANIFEST: &str = "../foxy/Cargo.toml";
    println!("cargo:rerun-if-changed={MANIFEST}");
    let manifest = std::fs::read_to_string(MANIFEST).expect("read FoxyXplorer manifest")
        .parse::<toml::Table>().expect("parse FoxyXplorer manifest");
    let version = manifest["package"]["version"].as_str().expect("FoxyXplorer version");
    println!("cargo:rustc-env=FOXY_APP_VERSION={version}");

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config)
        .expect("compile S1 Slint interface");
}
