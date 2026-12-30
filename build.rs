// Neurone, a UCI chess engine derived from Stockfish.
// Copyright (C) 2026 the Neurone developers and the Stockfish developers (see AUTHORS)
// Free software under the GNU General Public License, version 3 or later (see LICENSE). No warranty.

//! Compiles the C++ evaluation (cpp folder) with MSVC. No external crate.
use std::os::windows::process::CommandExt;
use std::{collections::HashMap, env, path::{Path, PathBuf}, process::Command};

const UNITS: [&str; 8] = ["bridge.cpp", "stockfish/attacks.cpp", "stockfish/bitboard.cpp", "stockfish/nnue/network.cpp", "stockfish/nnue/nnue_accumulator.cpp",
    "stockfish/nnue/features/full_threats.cpp", "stockfish/nnue/features/k32h3.cpp", "stockfish/nnue/features/pp_3wide.cpp"];

/// Environment of the 64-bit MSVC tools, found the way Visual Studio documents it (vswhere, then vcvars64.bat).
fn msvc() -> HashMap<String, String> {
    let base = env::var("ProgramFiles(x86)").expect("ProgramFiles(x86)");
    let out = Command::new(Path::new(&base).join("Microsoft Visual Studio/Installer/vswhere.exe"))
        .args(["-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"])
        .output().expect("vswhere.exe not found: install the Visual Studio C++ build tools");
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    assert!(!root.is_empty(), "Visual Studio C++ build tools not found");
    let bat = Path::new(&root).join("VC/Auxiliary/Build/vcvars64.bat");
    let out = Command::new("cmd").raw_arg(format!("/d /s /c \"call \"{}\" >nul && set\"", bat.display())).output().expect("vcvars64.bat");
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_once('=')).filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.to_uppercase(), v.to_string())).collect()
}

fn tool(vars: &HashMap<String, String>, name: &str) -> PathBuf {
    env::split_paths(&vars["PATH"]).map(|d| d.join(name)).find(|p| p.is_file()).unwrap_or_else(|| panic!("{name} not found"))
}

fn main() {
    println!("cargo:rerun-if-changed=cpp");
    println!("cargo:rerun-if-changed=build.rs");
    assert!(env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") && env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64"),
        "only x86_64-pc-windows-msvc is supported for now");
    let (out, cpp) = (PathBuf::from(env::var("OUT_DIR").unwrap()), PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("cpp"));
    let vars = msvc();
    let mut flags: Vec<String> = ["/nologo", "/O2", "/Ob3", "/GL", "/Gy", "/Gw", "/DNDEBUG", "/std:c++20", "/EHsc", "/arch:AVX2", "/Zc:__cplusplus", "/utf-8", "/bigobj", "/c",
        "/DNNUE_EMBEDDING_OFF", "/DUSE_SSE2", "/DUSE_SSSE3", "/DUSE_SSE41", "/DUSE_AVX2", "/DUSE_POPCNT", "/DUSE_PEXT", "/D_CRT_SECURE_NO_WARNINGS"].map(String::from).to_vec();
    // With crt-static, the program carries its own C++ runtime and starts on any computer.
    let fixed = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default().split(',').any(|f| f == "crt-static");
    flags.push(if fixed { "/MT" } else { "/MD" }.into());
    flags.push(format!("/I{}", cpp.join("stockfish").display()));
    if env::var_os("CARGO_FEATURE_VNNI").is_some() {
        flags.extend(["/DUSE_VNNI", "/D_mm256_dpbusd_epi32=_mm256_dpbusd_avx_epi32"].map(String::from));
    }
    let ok = Command::new(tool(&vars, "cl.exe")).args(&flags).args(UNITS.map(|u| cpp.join(u))).env_clear().envs(&vars).current_dir(&out).status().expect("cl.exe").success();
    assert!(ok, "C++ compilation failed");
    let objs = UNITS.map(|u| out.join(Path::new(u).with_extension("obj").file_name().unwrap()));
    let ok = Command::new(tool(&vars, "lib.exe")).args(["/nologo", "/LTCG", "/out:neurone_nnue.lib"]).args(objs).env_clear().envs(&vars).current_dir(&out).status().expect("lib.exe").success();
    assert!(ok, "lib.exe failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=neurone_nnue");
    println!("cargo:rustc-link-lib=dylib={}", if fixed { "libcpmt" } else { "msvcprt" });
    println!("cargo:rustc-link-arg=/LTCG");
}
