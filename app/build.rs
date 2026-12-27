fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon/cyber-transcript.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "windows") {
        let mut r = winresource::WindowsResource::new();
        // 1 is the icon GPUI gives its windows.
        r.set_icon_with_id("assets/icon/cyber-transcript.ico", "1")
            .set("ProductName", "Cyber Transcript")
            .set("FileDescription", "Cyber Transcript");
        r.compile().expect("the Windows SDK compiles the icon");
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc")
        && std::env::var("CARGO_FEATURE_VULKAN").is_ok()
    {
        // Load Vulkan at first use: the app must open on a computer without a Vulkan driver.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
