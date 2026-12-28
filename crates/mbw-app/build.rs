fn main() {
    println!("cargo::rerun-if-changed=app.manifest");
    println!("cargo::rerun-if-changed=../../assets");
    // The window tests find controls by their names, which needs this. The finished program does without.
    let debug = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    slint_build::compile_with_config("ui/main.slint", slint_build::CompilerConfiguration::new().with_debug_info(debug)).unwrap();
    let mut r = winresource::WindowsResource::new();
    r.set_icon_with_id("../../assets/app.ico", "1").set_manifest_file("app.manifest").set_language(0x0409);
    for k in ["ProductName", "FileDescription"] { r.set(k, "MacButWindows"); }
    r.compile().unwrap();
    println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    println!("cargo::rustc-link-arg-bins=/CETCOMPAT");
}
