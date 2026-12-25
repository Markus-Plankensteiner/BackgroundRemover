//! Checks the clipboard and dragging in both directions without touching the user's clipboard or pointer.
//!
//! Usage: exchange_check clipboard | drag | web
//! "clipboard" runs in a private window station, which has a clipboard of its own. "drag" runs on a desktop that is
//! never shown. "web" downloads two pictures the way a drop from a browser would.

#[path = "shared/mod.rs"]
mod shared;

use background_remover::exchange::*;
use background_remover::picture::Picture;
use shared::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::WindowsAndMessaging::HWND_BOTTOM;

fn check(ok: bool, what: &str) {
    println!("{}  {what}", if ok { "ok   " } else { "FAIL " });
}

fn sample() -> Picture {
    let (w, h) = (7u32, 5u32); // Odd sizes catch wrong row padding.
    Picture { w, h, px: (0..w * h).flat_map(|i| [(i * 7) as u8, 255 - i as u8, (i * 3) as u8, if i % 3 == 0 { 255 } else { (i * 5 + 20) as u8 }]).collect() }
}

fn clipboard() {
    unsafe {
        private_station();
        hidden_desktop();
        OleInitialize(None).unwrap();
        copy_picture(&sample()).unwrap();
        let got = read_clipboard();
        check(got.len() == 1 && got[0].len() >= 3, "a copied picture is there as PNG and as two kinds of bitmap");
        check(got.first().is_some_and(|w| w.iter().take(2).all(|o| o.open().is_ok_and(|p| p.0 == sample()))), "PNG and new bitmap keep every pixel and the transparency");
        let old = got.first().and_then(|w| w.last()).and_then(|o| o.open().ok());
        check(old.is_some_and(|p| p.0.w == 7 && p.0.px[..3] == sample().px[..3]), "the old bitmap is the right way up");
        let dir = std::env::temp_dir().join(format!("br_check_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let files = [dir.join("one ä.png"), dir.join("two.png")];
        files.iter().for_each(|f| sample().save(f).unwrap());
        copy_files(&files).unwrap();
        let got = read_clipboard();
        check(got.len() == 2 && got.iter().all(|w| open_best(w).is_ok_and(|p| p.0 == sample())), "copied files are found again");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Runs a real drag from one window to another. Both cover an unseen desktop, so nothing the user sees is involved.
fn drag() {
    let rx = receiver();
    hidden_desktop();
    let h = window(HWND_BOTTOM);
    let own = Rc::new(RefCell::new(0));
    let o = own.clone();
    receive_drops(h, Rc::new(move |e| *o.borrow_mut() += matches!(e, DropEvent::Dropped(_)) as i32)).unwrap();
    let f = std::env::temp_dir().join(format!("br_drag_{}.png", std::process::id()));
    sample().save(&f).unwrap();
    let ended = Rc::new(Cell::new(None));
    let e = ended.clone();
    hold_and_release();
    drag_out(h, vec![f.clone()], sample(), move |taken| e.set(Some(taken.unwrap())));
    check(ended.get().is_none(), "starting a drag returns at once, so the window stays alive");
    pump(|| ended.get().is_some(), 6000);
    std::thread::sleep(std::time::Duration::from_millis(200));
    let got: Vec<_> = rx.try_iter().collect();
    check(ended.get() == Some(true), "the drag ends and the file was taken");
    check(got.len() == 1 && got[0].0 == sample(), "the receiver opens the same picture");
    check(*own.borrow() == 0, "own pictures do not come back in");
    let _ = std::fs::remove_file(&f);
}

fn web() {
    let cases = [
        ("a picture's address", vec![Offer::Address("https://upload.wikimedia.org/wikipedia/commons/4/47/PNG_transparency_demonstration_1.png".into())]),
        ("a page that names its main picture", vec![Offer::Address("https://github.com/slint-ui/slint".into())]),
        ("a missing picture", vec![Offer::Address("https://example.com/none.png".into())]),
        ("a dropped file that is gone", vec![Offer::File(PathBuf::from("C:/none.png"))]),
    ];
    for (what, ways) in cases {
        match open_best(&ways) {
            Ok((p, n)) => println!("{what}: {} x {}, transparent: {}, name \"{n}\"", p.w, p.h, p.has_transparency()),
            Err(e) => println!("{what}: {e:#}"),
        }
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("clipboard") => clipboard(),
        Some("drag") => drag(),
        _ => web(),
    }
}
