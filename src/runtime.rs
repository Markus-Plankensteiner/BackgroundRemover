//! Microsoft's ONNX Runtime with DirectML, packed into the program and unpacked on first use.
//!
//! DirectML runs the models on every DirectX 12 graphics card, whether NVIDIA, AMD or Intel.

use crate::settings::data_dir;
use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::LibraryLoader::*;
use windows::core::{PCWSTR, w};

/// All libraries behind each other: name, size, bytes. Made by build.rs.
static PACKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/runtime.zst"));
const VERSION: &str = env!("RUNTIME_ID");
/// Microsoft's C++ library, needed by ONNX Runtime. Order matters, each one needs those before it.
const CPP: [&str; 4] = ["vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll"];

fn unpack() -> Result<PathBuf> {
    let dir = data_dir().join("runtime").join(VERSION);
    if dir.join("complete").exists() {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let all = zstd::decode_all(PACKED)?;
    let mut at = 0;
    while at < all.len() {
        let n = all[at] as usize;
        let name = std::str::from_utf8(&all[at + 1..at + 1 + n])?;
        at += 1 + n;
        let size = u64::from_le_bytes(all[at..at + 8].try_into()?) as usize;
        at += 8;
        std::fs::write(dir.join(name), &all[at..at + size]).with_context(|| format!("could not write {name}"))?;
        at += size;
    }
    std::fs::write(dir.join("complete"), b"")?;
    // Libraries of earlier versions of this program.
    for e in std::fs::read_dir(data_dir().join("runtime")).into_iter().flatten().flatten() {
        if e.file_name() != VERSION {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    Ok(dir)
}

fn load(p: &Path) -> Result<HMODULE> {
    let w = crate::winutil::wide(&p.to_string_lossy());
    unsafe { LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }.with_context(|| format!("could not load {}", p.display()))
}

fn file_version(p: &Path) -> u64 {
    let w = crate::winutil::wide(&p.to_string_lossy());
    unsafe {
        let n = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        let mut b = vec![0u8; n as usize];
        let (mut info, mut len) = (std::ptr::null_mut(), 0);
        if n == 0
            || GetFileVersionInfoW(PCWSTR(w.as_ptr()), None, n, b.as_mut_ptr() as *mut _).is_err()
            || !VerQueryValueW(b.as_ptr() as *const _, w!("\\"), &mut info, &mut len).as_bool()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return 0;
        }
        let i = &*(info as *const VS_FIXEDFILEINFO);
        (i.dwFileVersionMS as u64) << 32 | i.dwFileVersionLS as u64
    }
}

/// Unpacks and starts the runtime. Must run before anything else touches a model.
pub fn start() -> Result<ort::environment::Environment> {
    let dir = unpack().context("the AI runtime could not be unpacked")?;
    // ONNX Runtime crashes with an outdated C++ library, and most computers have some version of it.
    // The newer one wins.
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32");
    if file_version(&dir.join("msvcp140.dll")) > file_version(&system.join("msvcp140.dll")) {
        for n in CPP {
            load(&dir.join(n))?;
        }
    }
    // Windows has an older DirectML of its own, so load ours first.
    load(&dir.join("DirectML.dll"))?;
    load(&dir.join("onnxruntime.dll"))?;
    ort::init_from(dir.join("onnxruntime.dll"))
        .map_err(|e| anyhow!("{e}"))?
        .with_telemetry(false)
        .build()
        .map_err(|e| anyhow!("the AI runtime did not start: {e}"))
}
