fn main() {
    println!("cargo:rerun-if-changed=src/recording/capture.m");
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/recording/capture.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("leveler_recording");
        for framework in ["Foundation", "CoreGraphics", "CoreMedia", "AVFoundation"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rustc-link-lib=objc");
    }
}
