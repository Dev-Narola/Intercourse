//! The H.264 codec is C++. With MinGW, rustc links its runtime (libstdc++)
//! dynamically, so the program would need libstdc++-6.dll next to it. A
//! copy of the static library in a folder searched first (without the DLL's
//! import library beside it) makes the linker take the static one.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.ends_with("windows-gnu") {
        return;
    }
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "g++".into());
    let Ok(out) = Command::new(&cxx).arg("-print-file-name=libstdc++.a").output() else {
        println!("cargo:warning=can't run {cxx}: libstdc++ stays dynamic");
        return;
    };
    let lib = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !lib.is_absolute() || !lib.exists() {
        println!("cargo:warning=libstdc++.a not found: libstdc++ stays dynamic");
        return;
    }
    let dir = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("static-cxx");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&lib, dir.join("libstdc++.a")).unwrap();
    println!("cargo:rustc-link-search=native={}", dir.display());
    println!("cargo:rerun-if-changed=build.rs");
}
