use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("..\\..\\assets");
    let rc_path = assets_dir.join("appdir.rc");
    let ico_path = assets_dir.join("appdir.ico");

    println!("cargo:rerun-if-changed={}", rc_path.display());
    println!("cargo:rerun-if-changed={}", ico_path.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let obj_path = out_dir.join("appdir_res.o");
        let status = Command::new("windres")
            .arg("-I")
            .arg(&assets_dir)
            .arg("-i")
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&obj_path)
            .status()
            .expect("failed to invoke windres");
        assert!(status.success(), "windres failed with {status}");
        println!("cargo:rustc-link-arg={}", obj_path.display());
    } else if target_env == "msvc" {
        let res_path = out_dir.join("appdir_res.res");
        let status = Command::new("rc")
            .arg("/fo")
            .arg(&res_path)
            .arg(&rc_path)
            .status()
            .expect("failed to invoke rc.exe");
        assert!(status.success(), "rc.exe failed with {status}");
        println!("cargo:rustc-link-arg={}", res_path.display());
    }
}
