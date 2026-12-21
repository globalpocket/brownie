use std::{env, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=BROWNIE_VOICE_LIB_DIR");
    if env::var_os("CARGO_FEATURE_LOCALVQE").is_none() {
        return;
    }
    let dir = env::var("BROWNIE_VOICE_LIB_DIR").expect("set BROWNIE_VOICE_LIB_DIR");
    assert!(
        Path::new(&dir).is_absolute()
            && !dir.contains([',', '\n', '\r'])
            && Path::new(&dir).is_dir(),
        "expected an absolute native library directory without commas or newlines"
    );
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-arg-bin=brownie-voice-vqe=-Wl,-rpath,{dir}");
}
