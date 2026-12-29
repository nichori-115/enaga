fn main() {
    // Ensure Tauri resource/frontend directories exist even if `cargo test` or `cargo check`
    // is invoked directly on a fresh clone before `scripts/stage-natives.mjs` has run.
    let _ = std::fs::create_dir_all("../dist/renderer");
    let natives = std::path::Path::new("natives");
    if !natives.exists()
        || std::fs::read_dir(natives)
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    {
        let _ = std::fs::create_dir_all(natives);
        let _ = std::fs::write(natives.join(".keep"), b"");
    }

    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/macos_sck.m");
        cc::Build::new()
            .file("src/macos_sck.m")
            .flag("-fobjc-arc")
            .compile("enaga_macos_sck");
        println!("cargo:rustc-link-lib=framework=ScreenCaptureKit");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
    tauri_build::build();
}
