fn main() {
    #[cfg(feature = "plugin-tick-lab")]
    {
        let target = std::env::var("TARGET").expect("Cargo target");
        if !target.starts_with("x86_64-unknown-linux-") {
            return;
        }
        let host = "../../../tools/plugin-signed-callback-lab/host.c";
        let abi = "../../../tools/plugin-abi-lab/lab_abi.h";
        println!("cargo:rerun-if-changed={host}");
        println!("cargo:rerun-if-changed={abi}");
        cc::Build::new()
            .file(host)
            .define("LAB_CRUCIBLE_TICK_HOST", None)
            .flag("-std=c11")
            .warnings_into_errors(true)
            .compile("crucible_plugin_tick_lab");
        println!("cargo:rustc-link-lib=dl");
    }
}
