fn main() {
    assert_eq!(
        std::env::var("TARGET").unwrap(),
        "x86_64-pc-windows-gnu",
        "Luma Desk requires Rust for x86_64-pc-windows-gnu and MinGW-w64 windres."
    );
    for p in [
        "package/LumaDesk.ico",
        "package/desk.rc",
        "package/desk.manifest",
    ] {
        println!("cargo:rerun-if-changed={p}");
    }
    for bin in ["luma-desk", "luma-switch"] {
        let obj =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join(format!("{bin}.o"));
        let status = std::process::Command::new("windres")
            .args(if bin == "luma-switch" {
                &["-DSWITCH"][..]
            } else {
                &[]
            })
            .args(["-I", "package", "package/desk.rc", "-O", "coff", "-o"])
            .arg(&obj)
            .status()
            .expect("GNU windres required");
        assert!(
            status.success(),
            "Unable to build the Windows icon and manifest"
        );
        println!("cargo:rustc-link-arg-bin={bin}={}", obj.display());
    }
}
