//! Compiles the vendored omnivoice.cpp and its ggml as static libraries with the Vulkan backend.
//! Needs CMake, Ninja, a C++ compiler and the Vulkan SDK (Linux: vulkan headers, loader, glslc).

use std::env::var;
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let source = root.join("vendor/omnivoice.cpp");
    println!("cargo:rerun-if-changed={}", source.join("src").display());
    println!("cargo:rerun-if-changed={}", source.join("ggml/src").display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=VULKAN_SDK");
    let vulkan = var("CARGO_FEATURE_VULKAN").is_ok();
    let windows = var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    let static_crt = var("CARGO_CFG_TARGET_FEATURE").is_ok_and(|f| f.split(',').any(|f| f == "crt-static"));

    // A short path of its own: the shader build nests deep enough to pass Windows' 260 characters.
    let out = root.join("target/ov");
    std::fs::create_dir_all(&out).unwrap();
    let out = out.canonicalize().unwrap();
    let out = PathBuf::from(out.to_string_lossy().trim_start_matches(r"\\?\"));

    let mut c = cmake::Config::new(&source);
    if windows {
        c.generator("Ninja"); // Visual Studio projects ignore the compiler cargo picked
    }
    c.profile("Release")
        .out_dir(&out)
        .build_target("omnivoice-core")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("GGML_VULKAN", if vulkan { "ON" } else { "OFF" })
        .define("GGML_NATIVE", "OFF") // the executable must run on other processors
        .define("GGML_OPENMP", "OFF") // no OpenMP runtime DLL
        .define("GGML_BUILD_TESTS", "OFF")
        .define("GGML_BUILD_EXAMPLES", "OFF");
    if windows {
        let crt = if static_crt { "MultiThreaded" } else { "MultiThreadedDLL" };
        c.static_crt(static_crt).define("CMAKE_MSVC_RUNTIME_LIBRARY", crt);
        c.cxxflag("/EHsc");
    }
    c.build();

    let build = out.join("build");
    for dir in ["", "ggml/src", "ggml/src/ggml-cpu", "ggml/src/ggml-vulkan"] {
        println!("cargo:rustc-link-search=native={}", build.join(dir).display());
    }
    for lib in ["omnivoice-core", "ggml", "ggml-vulkan", "ggml-cpu", "ggml-base"] {
        if lib == "ggml-vulkan" && !vulkan {
            continue;
        }
        println!("cargo:rustc-link-lib=static={lib}");
    }
    if windows && vulkan {
        let sdk = var("VULKAN_SDK").expect("install the Vulkan SDK and open a new terminal");
        println!("cargo:rustc-link-search=native={sdk}/Lib");
        println!("cargo:rustc-link-lib=vulkan-1");
    }
    if windows {
        println!("cargo:rustc-link-lib=advapi32");
    } else {
        if vulkan {
            println!("cargo:rustc-link-lib=vulkan");
        }
        for lib in ["stdc++", "m", "pthread"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
