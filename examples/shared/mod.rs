//! Helpers for testing windows and dragging on a desktop that is never shown, so that the user's pointer, windows and
//! clipboard stay untouched.
#![allow(dead_code)]

use background_remover::exchange::*;
use background_remover::picture::Picture;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::SetKeyboardState;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub fn name_of(o: HANDLE) -> String {
    let mut name = [0u16; 128];
    unsafe { GetUserObjectInformationW(o, UOI_NAME, Some(name.as_mut_ptr() as *mut _), 256, None).unwrap() };
    String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap()])
}

/// Moves this program to a window station of its own, which has its own clipboard. Must come before everything else.
pub fn private_station() {
    unsafe {
        let station = CreateWindowStationW(PCWSTR::null(), 0, 0x37f | 0x000f_0000, None).expect("no private window station");
        SetProcessWindowStation(station).expect("could not switch");
        let name = name_of(HANDLE(GetProcessWindowStation().unwrap().0));
        assert!(!name.is_empty() && !name.eq_ignore_ascii_case("WinSta0"), "still on {name}, stopping");
        println!("using the private station {name}");
    }
}

/// Moves this thread to the unseen desktop.
pub fn hidden_desktop() {
    unsafe {
        let desk = CreateDesktopW(w!("br_test"), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1ff | 0x000f_0000, None).expect("no desktop");
        SetThreadDesktop(desk).expect("could not switch desktop");
        let now = name_of(HANDLE(GetThreadDesktop(GetCurrentThreadId()).unwrap().0));
        assert_eq!(now, "br_test", "still on the user's desktop, stopping");
    }
}

unsafe extern "system" fn window_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// A window that covers all screens.
pub fn window(order: HWND) -> HWND {
    unsafe {
        let i = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(window_proc), hInstance: i.into(), lpszClassName: w!("br_test"), ..Default::default() };
        RegisterClassW(&class);
        let [x, y, w, h] = everything();
        let win = CreateWindowExW(Default::default(), w!("br_test"), w!(""), WS_POPUP | WS_VISIBLE, x, y, w, h, None, None, Some(i.into()), None).unwrap();
        SetWindowPos(win, Some(order), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).unwrap();
        win
    }
}

pub fn pump(until: impl Fn() -> bool, ms: u64) {
    let t = std::time::Instant::now();
    let mut m = MSG::default();
    while !until() && t.elapsed().as_millis() < ms as u128 {
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// A window in front of everything on the unseen desktop that opens whatever is dropped on it. It has a thread of its
/// own, like another program would.
pub fn receiver() -> Receiver<(Picture, String)> {
    let ((tx, rx), (ready, wait)) = (channel(), channel());
    std::thread::spawn(move || {
        hidden_desktop();
        let h = window(HWND_TOPMOST);
        let gone = Rc::new(std::cell::Cell::new(false));
        let g = gone.clone();
        receive_drops(
            h,
            Rc::new(move |e| {
                if let DropEvent::Dropped(o) = e {
                    for w in o {
                        g.set(tx.send(open_best(&w).expect("dropped something unreadable")).is_err() || g.get());
                    }
                }
            }),
        )
        .unwrap();
        ready.send(()).unwrap();
        pump(|| gone.get(), 8000);
        unsafe { DestroyWindow(h).unwrap() };
    });
    wait.recv().unwrap();
    rx
}

/// Acts as if the left mouse button is held down in this thread and let go a moment later.
pub fn hold_and_release() {
    unsafe {
        let mut keys = [0u8; 256];
        keys[1] = 0x80;
        let _ = SetKeyboardState(&keys);
        // The button goes up after a moment. If that does not end the drag, Escape does.
        let me = GetCurrentThreadId();
        std::thread::spawn(move || {
            hidden_desktop();
            let _ = AttachThreadInput(GetCurrentThreadId(), me, true);
            for i in 0..40 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
                let _ = GetGUIThreadInfo(me, &mut g);
                let send = |m, w, l| {
                    let _ = if g.hwndCapture.is_invalid() { PostThreadMessageW(me, m, WPARAM(w), LPARAM(l)) } else { PostMessageW(Some(g.hwndCapture), m, WPARAM(w), LPARAM(l)) };
                };
                match i {
                    0..8 => send(WM_MOUSEMOVE, 1, 0),
                    8..25 => {
                        let _ = SetKeyboardState(&[0u8; 256]);
                        send(WM_LBUTTONUP, 0, 0);
                    }
                    _ => send(WM_KEYDOWN, 0x1b, 1),
                }
            }
        });
    }
}

/// Another program from which files are dragged onto whatever lies under the pointer. Tells whether they were taken.
pub fn drag_in(files: Vec<std::path::PathBuf>) -> Receiver<bool> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        hidden_desktop();
        let h = window(HWND_BOTTOM);
        receive_drops(h, Rc::new(|_| {})).unwrap();
        hold_and_release();
        let done = Rc::new(std::cell::Cell::new(false));
        let d = done.clone();
        let small = Picture::load(&files[0]).unwrap().fit(100);
        drag_out(h, files, small, move |r| {
            let _ = tx.send(r.unwrap());
            d.set(true);
        });
        pump(|| done.get(), 8000);
        unsafe { DestroyWindow(h).unwrap() };
    });
    rx
}

fn everything() -> [i32; 4] {
    [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|m| unsafe { GetSystemMetrics(m) })
}

/// Lets a window cover the whole unseen desktop, so that it lies under the pointer.
pub fn cover(h: HWND) {
    let [x, y, w, t] = everything();
    unsafe { SetWindowPos(h, Some(HWND_TOPMOST), x, y, w, t, SWP_NOACTIVATE).unwrap() };
}
