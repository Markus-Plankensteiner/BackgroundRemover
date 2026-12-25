//! Small Windows helpers shared by the rest of the app.

use crate::picture::{Picture, check_size};
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// "2026-12-24 21-55-24" in local time.
pub fn timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Dark title bar in the app's own background colour.
pub fn dark_caption(h: HWND, rgb: (u8, u8, u8)) {
    let set = |attr, v: u32| unsafe {
        let _ = DwmSetWindowAttribute(h, attr, &v as *const u32 as *const _, 4);
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_CAPTION_COLOR, rgb.0 as u32 | (rgb.1 as u32) << 8 | (rgb.2 as u32) << 16);
}

pub fn message_box(title: &str, text: &str) {
    unsafe {
        MessageBoxW(None, PCWSTR(wide(text).as_ptr()), PCWSTR(wide(title).as_ptr()), MB_OK | MB_ICONWARNING | MB_TOPMOST);
    }
}

/// Runs a file dialog on its own thread, so the window behind it stays alive.
pub fn dialog<T: Send + 'static>(owner: Option<HWND>, show: impl FnOnce(Option<HWND>) -> Option<T> + Send + 'static, done: impl FnOnce(T) + Send + 'static) {
    let owner = owner.map(|h| h.0 as isize);
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        if let Some(p) = show(owner.map(|h| HWND(h as *mut _))) {
            done(p);
        }
        unsafe { CoUninitialize() };
    });
}

fn filter(label: &str, spec: &str) -> (Vec<u16>, Vec<u16>) {
    (wide(label), wide(spec))
}

pub fn open_dialog(owner: Option<HWND>) -> Option<Vec<PathBuf>> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let f = [filter("Pictures", "*.png;*.jpg;*.jpeg;*.webp;*.avif;*.heic;*.gif;*.bmp;*.tif;*.tiff;*.jfif"), filter("All files", "*.*")];
        let specs: Vec<_> = f.iter().map(|(a, b)| COMDLG_FILTERSPEC { pszName: PCWSTR(a.as_ptr()), pszSpec: PCWSTR(b.as_ptr()) }).collect();
        d.SetFileTypes(&specs).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST).ok()?;
        d.Show(owner).ok()?;
        let all = d.GetResults().ok()?;
        Some((0..all.GetCount().ok()?).filter_map(|i| shell_path(&all.GetItemAt(i).ok()?)).collect())
    }
}

/// Asks where to save. None when the user cancels.
pub fn save_dialog(owner: Option<HWND>, folder: &Path, name: &str) -> Option<PathBuf> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let (label, spec) = filter("PNG picture", "*.png");
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(label.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }]).ok()?;
        d.SetDefaultExtension(w!("png")).ok()?;
        d.SetFileName(PCWSTR(wide(name).as_ptr())).ok()?;
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide(&folder.to_string_lossy()).as_ptr()), None) {
            let _ = d.SetDefaultFolder(&i);
        }
        d.Show(owner).ok()?;
        shell_path(&d.GetResult().ok()?)
    }
}

pub fn folder_dialog(owner: Option<HWND>) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.Show(owner).ok()?;
        shell_path(&d.GetResult().ok()?)
    }
}

unsafe fn shell_path(i: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

pub fn open_folder(p: &Path) {
    let _ = std::fs::create_dir_all(p);
    let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
}

/// Opens Explorer with the file selected.
pub fn reveal(p: &Path) {
    use std::os::windows::process::CommandExt;
    let p = std::path::absolute(p).unwrap_or_else(|_| p.into());
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", p.display())).spawn();
}

/// Opens a web page in the user's browser.
pub fn open_page(url: &str) {
    if crate::web::is_web(url) {
        unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide(url).as_ptr()), None, None, SW_SHOWNORMAL) };
    }
}

/// Opens a text file in the user's editor.
pub fn open_text(p: &Path) {
    unsafe { ShellExecuteW(None, w!("open"), PCWSTR(wide(&p.to_string_lossy()).as_ptr()), None, None, SW_SHOWNORMAL) };
}

/// Reads a picture with the codecs Windows has, which covers AVIF, HEIC and camera files.
pub fn decode_with_windows(data: &[u8]) -> Result<Picture> {
    use windows::Win32::Graphics::Imaging::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let f: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let s = f.CreateStream()?;
        s.InitializeFromMemory(data)?;
        let d = f.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = d.GetFrame(0)?;
        let c = f.CreateFormatConverter()?;
        c.Initialize(&frame, &GUID_WICPixelFormat32bppRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        check_size(w, h)?;
        if w == 0 || h == 0 {
            return Err(anyhow!("empty picture"));
        }
        let mut p = Picture::new(w, h);
        c.CopyPixels(std::ptr::null(), w * 4, &mut p.px)?;
        Ok(p)
    }
}
