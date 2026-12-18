fn main() {
    println!("cargo:rerun-if-changed=assets/belyash-mp.rc");
    println!("cargo:rerun-if-changed=assets/belyash-mp.ico");
    println!("cargo:rerun-if-changed=assets/winter.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version = env!("CARGO_PKG_VERSION");
        let components = [
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
            "0",
        ];
        let resource = std::fs::read_to_string("assets/belyash-mp.rc")
            .expect("read Belyash MP Windows resources")
            .replace("@NUMBERS@", &components.join(","))
            .replace("@VERSION@", version);
        let path =
            std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("belyash-mp.rc");
        std::fs::write(&path, resource).expect("write Belyash MP version resource");
        embed_resource::compile(path, embed_resource::NONE)
            .manifest_required()
            .expect("Belyash MP Windows resources");
    }
}
