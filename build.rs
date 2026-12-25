use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

/// Has to match the names in src/runtime.rs.
const LIBRARIES: [&str; 6] = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll", "DirectML.dll", "onnxruntime.dll"];

/// Packs the AI runtime into one file that becomes part of the program.
fn pack_runtime() {
    println!("cargo:rerun-if-changed=runtime");
    let mut all = Vec::new();
    for n in LIBRARIES {
        let b = std::fs::read(Path::new("runtime").join(n)).unwrap_or_else(|_| panic!("runtime/{n} is missing. Run tools/get-runtime.ps1 first."));
        all.push(n.len() as u8);
        all.extend(n.as_bytes());
        all.extend((b.len() as u64).to_le_bytes());
        all.extend(b);
    }
    let mut h = DefaultHasher::new();
    all.hash(&mut h);
    println!("cargo:rustc-env=RUNTIME_ID={:016x}", h.finish());
    // Strong compression takes a while, so it is only for the version people download.
    let level = if std::env::var("PROFILE").as_deref() == Ok("release") { 19 } else { 1 };
    let packed = zstd::encode_all(&all[..], level).expect("packing the runtime");
    std::fs::write(Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("runtime.zst"), packed).expect("writing the runtime");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    pack_runtime();
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        if Path::new("assets/icon.ico").exists() {
            res.set_icon("assets/icon.ico");
        }
        res.set("ProductName", "Background Remover");
        res.set("FileDescription", "Background Remover");
        res.compile().expect("Windows resources failed to compile");
    }
}
