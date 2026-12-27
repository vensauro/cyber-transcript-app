//! Compiles the vendored llama.cpp, without its ggml: omnivoice.cpp already brings the same one.

use std::env::var;
use std::path::PathBuf;

fn main() {
    let vendor = PathBuf::from(var("CARGO_MANIFEST_DIR").unwrap()).join("../../vendor");
    let source = vendor.join("llama.cpp/src");
    let out = PathBuf::from(var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", vendor.join("llama.cpp/include").display());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shim.cpp");
    std::fs::write(out.join("llama-version.h"), "#pragma once\n#define LLAMA_VERSION \"0\"\n#define LLAMA_COMMIT \"72a780e\"\n").unwrap();

    let cpp = |dir: &PathBuf| {
        let all = std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path());
        let mut all: Vec<_> = all.filter(|p| p.extension().is_some_and(|e| e == "cpp")).collect();
        all.sort();
        all
    };
    let mut c = cc::Build::new();
    c.cpp(true)
        .std("c++17")
        .opt_level(3)
        .debug(false)
        .warnings(false)
        .define("NDEBUG", None)
        .define("GGML_MAX_NAME", "128") // as omnivoice.cpp builds its ggml
        .include(&source)
        .include(&out)
        .include(vendor.join("llama.cpp/include"))
        .include(vendor.join("omnivoice.cpp/ggml/include"))
        .flag_if_supported("/utf-8")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/bigobj")
        .flag_if_supported("-w")
        .file("shim.cpp")
        .files(cpp(&source));
    if var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        c.define("_CRT_SECURE_NO_WARNINGS", None).define("NOMINMAX", None);
    }
    // The many small files, one for each family of models, compile faster in bundles.
    for (i, some) in cpp(&source.join("models")).chunks(16).enumerate() {
        let all: String = some.iter().map(|p| format!("#include \"models/{}\"\n", p.file_name().unwrap().to_str().unwrap())).collect();
        let file = out.join(format!("models{i}.cpp"));
        std::fs::write(&file, all).unwrap();
        c.file(file);
    }
    c.compile("ct-llama");
}
