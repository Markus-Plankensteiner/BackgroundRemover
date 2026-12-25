//! Starts the finished program like on a new computer: with an empty data folder and a picture to open. It has to
//! fetch its runtime and the model and remove the background without any help. Runs on a desktop that is never shown.
//! OpenGL does not work there, so this also checks that the program then draws with the processor.
//!
//! Usage: first_start <background-remover.exe> <new data folder> <picture> <output picture>
//! With a folder that contains nothing but models, it only checks that the program starts and works, without a download.

#[path = "shared/mod.rs"]
mod shared;

use background_remover::picture::Picture;
use background_remover::winutil::wide;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR};

fn cutout(dir: &Path) -> Option<PathBuf> {
    let folders = std::fs::read_dir(dir.join("temp")).ok()?.flatten();
    folders.filter_map(|f| std::fs::read_dir(f.path()).ok()).flat_map(|f| f.flatten()).map(|f| f.path()).find(|f| f.extension().is_some_and(|e| e == "png"))
}

/// The program's window on the unseen desktop.
fn window() -> Option<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let mut t = [0u16; 100];
        unsafe {
            let n = GetWindowTextW(h, &mut t) as usize;
            if IsWindowVisible(h).as_bool() && String::from_utf16_lossy(&t[..n]) == "Background Remover" {
                *(l.0 as *mut HWND) = h;
                return false.into();
            }
        }
        true.into()
    }
    let mut h = HWND::default();
    unsafe {
        let d = windows::Win32::System::StationsAndDesktops::GetThreadDesktop(GetCurrentThreadId()).unwrap();
        let _ = windows::Win32::System::StationsAndDesktops::EnumDesktopWindows(Some(d), Some(each), LPARAM(&mut h as *mut _ as isize));
    }
    (!h.is_invalid()).then_some(h)
}

fn main() -> anyhow::Result<()> {
    let a: Vec<PathBuf> = std::env::args_os().skip(1).map(|p| std::path::absolute(p).unwrap()).collect();
    let (exe, data, picture, out) = (&a[0], &a[1], &a[2], &a[3]);
    let only_models = std::fs::read_dir(data).is_ok_and(|mut d| d.all(|f| f.is_ok_and(|f| f.file_name() == "models")));
    anyhow::ensure!(!data.exists() || only_models, "{} exists already", data.display());
    shared::hidden_desktop();
    // Only this program and what it starts gets to see the folder.
    unsafe { std::env::set_var("BACKGROUND_REMOVER_DATA", data) };
    let t = Instant::now();
    unsafe {
        let mut desk = wide("WinSta0\\br_test");
        let mut line = wide(&format!("\"{}\" \"{}\"", exe.display(), picture.display()));
        let s = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desk.as_mut_ptr()), ..Default::default() };
        let mut p = PROCESS_INFORMATION::default();
        CreateProcessW(None, Some(PWSTR(line.as_mut_ptr())), None, None, false, Default::default(), None, None, &s, &mut p)?;
        let _ = (CloseHandle(p.hThread), CloseHandle(p.hProcess));
    }
    let (mut seen, mut found) = (false, None);
    while found.is_none() && t.elapsed() < Duration::from_secs(100) {
        std::thread::sleep(Duration::from_millis(50));
        if !seen && window().is_some() {
            seen = true;
            println!("window after {:.1} s", t.elapsed().as_secs_f32());
        }
        found = cutout(data).filter(|_| seen);
    }
    println!("result after {:.1} s: {}", t.elapsed().as_secs_f32(), found.is_some());
    std::thread::sleep(Duration::from_millis(300));
    if let Some(f) = &found {
        let p = Picture::load(f)?;
        println!("{} x {}, transparent: {}", p.w, p.h, p.has_transparency());
        p.save(out)?;
    }
    if let Some(h) = window() {
        unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))? };
        let t = Instant::now();
        while window().is_some() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("closed: {}", window().is_none());
    }
    println!("errors.log: {}", data.join("errors.log").exists());
    anyhow::ensure!(found.is_some(), "no result");
    Ok(())
}
