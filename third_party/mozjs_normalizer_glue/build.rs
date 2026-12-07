// Writes the header cbindgen 0.29.4 generated from src/lib.rs (see Cargo.toml).
fn main() {
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let include_dir = out_dir.join("include");
    std::fs::create_dir_all(&include_dir).unwrap();
    println!("cargo:include={}", include_dir.to_str().unwrap());
    println!("cargo:rerun-if-changed=normalizer_glue.h");
    std::fs::write(include_dir.join("normalizer_glue.h"), include_str!("normalizer_glue.h")).unwrap();
}
