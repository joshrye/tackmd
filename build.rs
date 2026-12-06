use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tackmd.manifest");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        println!("cargo:rerun-if-changed=tackmd.manifest");

        let icon = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tackmd.ico");
        println!("cargo:rerun-if-changed=tackmd.ico");
        let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
        let script = out.join("tackmd.rc");
        let resource = out.join("tackmd.res");
        let icon_path = icon.to_string_lossy().replace('\\', "/");
        fs::write(&script, format!("1 ICON \"{icon_path}\"\n"))
            .expect("write Windows icon resource script");
        let compiler = find_resource_compiler();
        let status = Command::new(compiler)
            .args(["/nologo", "/fo"])
            .arg(&resource)
            .arg(&script)
            .status()
            .expect("run Windows resource compiler");
        assert!(status.success(), "Windows resource compiler failed");
        println!("cargo:rustc-link-arg={}", resource.display());
    }
}

fn find_resource_compiler() -> PathBuf {
    if let Ok(path) = env::var("RC") {
        return PathBuf::from(path);
    }
    if let Some(path) = env::var_os("PATH").and_then(|path| {
        env::split_paths(&path)
            .map(|dir| dir.join("rc.exe"))
            .find(|path| path.is_file())
    }) {
        return path;
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates = fs::read_dir(kits)
        .ok()
        .into_iter()
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    candidates.sort();
    candidates.pop().expect("find Windows resource compiler")
}
