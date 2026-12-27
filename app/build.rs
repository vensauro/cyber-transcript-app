fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc")
        && std::env::var("CARGO_FEATURE_VULKAN").is_ok()
    {
        // Load Vulkan at first use: the app must open on a computer without a Vulkan driver.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
}
