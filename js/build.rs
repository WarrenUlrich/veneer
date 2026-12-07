//! mozjs-sys links `Dbghelp.lib`; the Windows SDK cargo-xwin downloads has `DBGHELP.lib`, and a
//! Linux file system tells them apart. For a Windows target, links the one under the other name
//! in OUT_DIR and adds it to the linker's search path.

fn main() {
    println!("cargo:rerun-if-env-changed=LIB");
    if !std::env::var("TARGET").is_ok_and(|target| target.ends_with("windows-msvc")) {
        return;
    }
    let Some(dirs) = std::env::var_os("LIB") else { return };
    let found = std::env::split_paths(&dirs).chain(dirs.to_string_lossy().split(';').map(Into::into)).find_map(|dir| {
        let entries = std::fs::read_dir(&dir).ok()?;
        let mut names = entries.filter_map(|entry| entry.ok()).map(|entry| entry.path());
        names.find(|path| path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("dbghelp.lib")))
    });
    let Some(found) = found else { return };
    if found.file_name().is_some_and(|name| name == "Dbghelp.lib") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let link = out.join("Dbghelp.lib");
    let _ = std::fs::remove_file(&link);
    #[cfg(unix)]
    if std::os::unix::fs::symlink(&found, &link).is_err() {
        return;
    }
    #[cfg(not(unix))]
    if std::fs::copy(&found, &link).is_err() {
        return;
    }
    println!("cargo:rustc-link-search=native={}", out.display());
}
