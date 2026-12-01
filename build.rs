use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let assets_dir = manifest_dir.join("assets");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("app-icon.res");
    let resource_compiler =
        find_resource_compiler().expect("Windows SDK resource compiler rc.exe was not found");

    let status = Command::new(resource_compiler)
        .current_dir(&assets_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&output)
        .arg("app.rc")
        .status()
        .expect("failed to start Windows resource compiler");
    assert!(status.success(), "failed to compile Windows icon resource");
    println!("cargo:rustc-link-arg={}", output.display());
}

fn find_resource_compiler() -> Option<PathBuf> {
    if let Some(path) = env::var_os("RC") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    let program_files = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let bin_dir = program_files.join("Windows Kits").join("10").join("bin");
    let mut versions = fs::read_dir(bin_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    versions.sort();
    versions.reverse();
    versions
        .into_iter()
        .map(|version| version.join("x64").join("rc.exe"))
        .find(|candidate| candidate.is_file())
}
