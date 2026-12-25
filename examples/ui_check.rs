//! Opens the window on a desktop that is never shown, uses it with simulated mouse input on real pictures, and
//! saves pictures of all of it. The models have to be in the data folder.
//!
//! Usage: BACKGROUND_REMOVER_DATA=<data> ui_check <output folder> <picture with two cats> <other picture> [keys | "find=<words>" | download | offline]
//! "keys" checks the keyboard and clicks that correct a part. "find=man with hat" searches the other picture
//! with Lucida and small details, and copies the result. Both use a clipboard of their own, never the user's. "download" needs an empty data folder and stops and continues the first download. "offline" does as well, and expects
//! that it fails, for instance with HTTPS_PROXY=http://127.0.0.1:9

#[path = "shared/mod.rs"]
mod shared;

use background_remover::app::{self, Inner};
use background_remover::exchange;
use background_remover::picture::Picture;
use background_remover::settings::{Settings, data_dir};
use background_remover::ui;
use slint::platform::{Key, PointerEventButton as B, WindowEvent as E};
use slint::{ComponentHandle, LogicalPosition as P, LogicalSize, Model, PhysicalPosition, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

type Step = (&'static str, Box<dyn FnOnce(&Rc<Inner>)>);

/// The field for words in the second mode.
const FIELD: P = P::new(1040.0, 194.0);

/// Where a point of the picture lies in the window, for a window of 1240 x 800 without the film strip.
fn at(x: f32, y: f32, pic: (f32, f32)) -> P {
    let (cw, ch) = (1240.0 - 304.0, 800.0 - 56.0);
    let k = 3f32.min((cw - 48.0) / pic.0).min((ch - 48.0) / pic.1);
    P::new((cw - pic.0 * k) / 2.0 + x * pic.0 * k, 56.0 + (ch - pic.1 * k) / 2.0 + y * pic.1 * k)
}

fn click(a: &Inner, p: P, button: B) {
    let w = a.ui.window();
    w.dispatch_event(E::PointerMoved { position: p });
    w.dispatch_event(E::PointerPressed { position: p, button });
    w.dispatch_event(E::PointerReleased { position: p, button });
}

fn drag(a: &Inner, from: P, to: P) {
    let w = a.ui.window();
    w.dispatch_event(E::PointerMoved { position: from });
    w.dispatch_event(E::PointerPressed { position: from, button: B::Left });
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        w.dispatch_event(E::PointerMoved { position: P::new(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t) });
    }
    w.dispatch_event(E::PointerReleased { position: to, button: B::Left });
}

thread_local! {
    static TAKEN: RefCell<Option<Receiver<bool>>> = const { RefCell::new(None) };
    static RECEIVED: RefCell<Option<Receiver<(Picture, String)>>> = const { RefCell::new(None) };
}

/// Presses the button and moves. From then on Windows is in charge, until the button goes up over the receiver.
fn drag_to_receiver(a: &Inner, from: P) {
    RECEIVED.set(Some(shared::receiver()));
    shared::hold_and_release();
    let w = a.ui.window();
    w.dispatch_event(E::PointerMoved { position: from });
    w.dispatch_event(E::PointerPressed { position: from, button: B::Left });
    for i in 1..=6 {
        w.dispatch_event(E::PointerMoved { position: P::new(from.x + i as f32 * 4.0, from.y + i as f32 * 2.0) });
    }
}

/// Presses a key while others are held down.
fn key(a: &Inner, held: &[Key], text: impl Into<SharedString>) {
    let (w, text) = (a.ui.window(), text.into());
    held.iter().for_each(|k| w.dispatch_event(E::KeyPressed { text: (*k).into() }));
    w.dispatch_event(E::KeyPressed { text: text.clone() });
    w.dispatch_event(E::KeyReleased { text });
    held.iter().for_each(|k| w.dispatch_event(E::KeyReleased { text: (*k).into() }));
}

fn shift_click(a: &Inner, p: P) {
    a.ui.window().dispatch_event(E::KeyPressed { text: Key::Shift.into() });
    click(a, p, B::Left);
    a.ui.window().dispatch_event(E::KeyReleased { text: Key::Shift.into() });
}

/// The picture on the clipboard of this window station.
fn copied() -> Option<Picture> {
    exchange::read_clipboard().first().and_then(|w| exchange::open_best(w).ok()).map(|p| p.0)
}

fn selected(a: &Inner) -> Vec<(String, u32, u32)> {
    a.part_list().into_iter().filter(|p| p.2).map(|p| (p.0, p.1.w, p.1.h)).collect()
}

fn received(name: &str, n: usize) {
    let got: Vec<_> = RECEIVED.take().unwrap().try_iter().collect();
    for (p, n) in &got {
        println!("     the other window got \"{n}\" with {} x {} pixels", p.w, p.h);
    }
    assert!(got.len() == n && got.iter().all(|g| g.1.starts_with(name) && g.0.has_transparency()), "wrong or missing files");
}

fn saved(dir: &Path) -> Vec<PathBuf> {
    let mut f: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    f.sort();
    f
}

fn list(a: &Inner) {
    for (n, at, sel, fine) in a.part_list() {
        println!("     {n}: {} x {} at {},{}{}{}", at.w, at.h, at.x, at.y, if sel { ", selected" } else { "" }, if fine { ", refined" } else { "" });
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let (out, cats, other) = (args[0].clone(), args[1].clone(), args[2].clone());
    anyhow::ensure!(std::env::var_os("BACKGROUND_REMOVER_DATA").is_some(), "set BACKGROUND_REMOVER_DATA, so that your own settings stay as they are");
    let folder = out.join("saved");
    std::fs::create_dir_all(&folder)?;
    for f in saved(&folder) {
        std::fs::remove_file(f)?;
    }
    println!("data in {}", data_dir().display());
    Settings { folder: folder.clone(), ..Default::default() }.save()?;
    if args.get(3).is_some_and(|a| a == "keys" || a.to_string_lossy().starts_with("find=")) {
        shared::private_station();
    }
    shared::hidden_desktop();
    // OpenGL does not work on such a desktop.
    ui::init_backend(true)?;
    let a = app::start()?;
    a.ui.window().set_size(LogicalSize::new(1240.0, 800.0));
    a.ui.window().set_position(PhysicalPosition::new(20, 20));
    a.ui.show()?;
    a.attach();
    let size = Picture::load(&cats).map(|p| (p.w as f32, p.h as f32))?;
    // Used by all steps until the program ends.
    let (out, cats, other, folder): (&'static PathBuf, &'static PathBuf, &'static PathBuf, &'static PathBuf) = (Box::leak(out.into()), Box::leak(cats.into()), Box::leak(other.into()), Box::leak(folder.into()));
    let snap = move |a: &Inner, n: &str| ui::snapshot(a.ui.window()).and_then(|p| p.save(&out.join(format!("ui-{n}.png")))).unwrap();
    let mut steps: VecDeque<Step> = VecDeque::new();
    macro_rules! step {
        ($n:literal, |$a:ident| $b:expr) => {{
            steps.push_back(($n, Box::new(move |$a: &Rc<Inner>| { $b; })));
        }};
    }
    let extra = args.get(3).map(|a| a.to_string_lossy().to_string());
    if extra.as_deref() == Some("download") {
        step!("first picture", |a| {
            a.open_files(vec![cats.clone()]);
            let w = a.ui.as_weak();
            Timer::single_shot(Duration::from_millis(1800), move || {
                let u = w.unwrap();
                println!("     {}", u.get_busy());
                assert!(u.get_busy().contains("Downloading BEN3") && u.get_busy_stop());
                ui::snapshot(u.window()).and_then(|p| p.save(&out.join("ui-20-download.png"))).unwrap();
                u.invoke_stop();
            })
        });
        step!("stopped", |a| {
            println!("     {}", a.toast_text());
            assert!(!a.ui.get_has_result() && a.toast_text().contains("was stopped"));
            snap(a, "21-stopped");
            a.ui.invoke_toast_clicked()
        });
        step!("continued and finished", |a| assert!(a.ui.get_has_result()));
    }
    if extra.as_deref() == Some("offline") {
        step!("first picture", |a| a.open_files(vec![cats.clone()]));
        step!("download failed", |a| {
            println!("     {}", a.toast_text());
            assert!(!a.ui.get_has_result() && a.ui.get_toast_bad() && !a.ui.get_toast_action().is_empty());
            snap(a, "22-offline")
        });
    }
    if extra.as_deref() == Some("keys") {
        step!("open a picture", |a| a.open_files(vec![cats.clone()]));
        step!("background removed", |a| key(a, &[Key::Control], "c"));
        step!("Ctrl+C right after opening", |a| {
            println!("     {}, {:?}", a.toast_text(), copied().map(|p| (p.w, p.h)));
            assert!(copied().is_some_and(|p| p.has_transparency()));
            a.ui.set_mode(1);
            a.ui.invoke_mode_picked(1)
        });
        step!("split into parts", |a| {
            snap(a, "30-keys");
            // Into the field for words.
            click(a, FIELD, B::Left)
        });
        step!("typing", |a| {
            "cat".chars().for_each(|c| key(a, &[], c));
            println!("     the field says {:?}", a.ui.get_words());
            assert_eq!(a.ui.get_words(), "cat");
            key(a, &[], Key::Return)
        });
        step!("found by words", |a| {
            list(a);
            assert_eq!(selected(a).len(), 2);
            key(a, &[Key::Control], "c")
        });
        step!("Ctrl+C after a search", |a| {
            println!("     {}, {:?}", a.toast_text(), copied().map(|p| (p.w, p.h)));
            assert!(a.toast_text().contains("2 parts"), "nothing was copied");
            click(a, FIELD, B::Left)
        });
        step!("back in the field", |a| click(a, at(0.72, 0.4, size), B::Left));
        step!("clicked a cat", |a| {
            assert_eq!(selected(a).len(), 1);
            key(a, &[Key::Control], "c")
        });
        step!("Ctrl+C after a click in the picture", |a| {
            println!("     {}, {:?}", a.toast_text(), copied().map(|p| (p.w, p.h)));
            let (_, w, h) = selected(a).remove(0);
            assert_eq!(copied().map(|p| (p.w, p.h)), Some((w, h)), "the copy is not the selected part");
            assert_eq!(a.ui.get_words(), "cat", "the key went to the text field");
            click(a, FIELD, B::Left);
            key(a, &[Key::Control], "c")
        });
        step!("Ctrl+C inside the field without marked text", |a| {
            assert!(a.toast_text().starts_with("Copied"), "{}", a.toast_text());
            // The other mode, with the button at the top.
            click(a, P::new(550.0, 28.0), B::Left)
        });
        step!("back to the first mode", |a| {
            assert_eq!(a.ui.get_mode(), 0);
            a.ui.invoke_toast_closed();
            key(a, &[Key::Control], "c")
        });
        step!("Ctrl+C after switching", |a| {
            println!("     {}, {:?}", a.toast_text(), copied().map(|p| (p.w, p.h)));
            assert!(a.toast_text().contains("without the background"), "nothing was copied");
            click(a, P::new(700.0, 28.0), B::Left);
            a.ui.invoke_key_clear();
            shift_click(a, at(0.2, 0.5, size))
        });
        step!("Shift+click without a selection", |a| {
            println!("     {}", a.toast_text());
            assert!(a.toast_text().starts_with("First select"));
            click(a, at(0.2, 0.5, size), B::Left);
            shift_click(a, at(0.72, 0.4, size))
        });
        step!("Shift+click adds the other cat", |a| {
            list(a);
            assert_eq!(selected(a).len(), 1);
            assert!(selected(a)[0].1 as f32 > size.0 * 0.8, "both cats are as wide as the picture");
            snap(a, "31-added");
            click(a, at(0.72, 0.4, size), B::Right)
        });
        step!("right-click takes it away again", |a| {
            println!("     {}", a.toast_text());
            list(a);
            snap(a, "32-taken");
            assert!((selected(a)[0].1 as f32) < size.0 * 0.5, "something of the other cat is left");
            click(a, at(0.95, 0.95, size), B::Right)
        });
        step!("right-click beside it", |a| {
            println!("     {}", a.toast_text());
            assert!(a.toast_text().starts_with("Right-click takes"));
            a.ui.invoke_find("dog".into())
        });
        step!("no dog", |a| {
            println!("     {}", a.toast_text());
            assert!(a.toast_text().contains("clearly matches") && selected(a).is_empty());
            snap(a, "33-guess");
            a.ui.invoke_toast_clicked()
        });
        step!("the closest match", |a| {
            list(a);
            assert_eq!(selected(a).len(), 1);
            a.ui.invoke_find("cat, remote control".into());
        });
        step!("two searches at once", |a| {
            list(a);
            assert_eq!(selected(a).len(), 4)
        });
    }
    if let Some(words) = extra.as_deref().and_then(|e| e.strip_prefix("find=")).map(str::to_string) {
        step!("open a picture", |a| {
            a.ui.invoke_choose_cutter(1);
            a.ui.invoke_set_fine(true);
            a.ui.set_mode(1);
            a.ui.invoke_mode_picked(1);
            a.open_files(vec![other.clone()])
        });
        step!("split into parts", |a| {
            println!("     {} parts", a.part_list().len());
            click(a, FIELD, B::Left)
        });
        step!("typing", |a| {
            words.chars().for_each(|c| key(a, &[], c));
            key(a, &[], Key::Return)
        });
        step!("found by words", |a| {
            println!("     {:?} {}", selected(a), a.toast_text());
            snap(a, "40-find");
            key(a, &[Key::Control], "c")
        });
        step!("copied", |a| {
            println!("     {}", a.toast_text());
            copied().expect("nothing was copied").save(&out.join("ui-41-copied.png")).unwrap()
        });
    }
    // The special checks leave out everything after this.
    let end = if extra.is_some() { steps.len() } else { usize::MAX };
    step!("empty window", |a| snap(a, "01-empty"));
    step!("open a picture", |a| a.open_files(vec![cats.clone()]));
    step!("background removed", |a| {
        assert!(a.ui.get_has_result(), "no result: {}", a.toast_text());
        snap(a, "02-cutout");
        a.ui.invoke_save()
    });
    step!("saved", |a| {
        let f = saved(folder);
        assert_eq!(f.len(), 1, "{f:?}");
        let p = Picture::load(&f[0]).unwrap();
        println!("     {} with {} x {} pixels", f[0].display(), p.w, p.h);
        assert!(p.has_transparency() && p.px.chunks_exact(4).filter(|c| c[3] > 200).count() > 10_000);
        std::fs::remove_file(&f[0]).unwrap();
        snap(a, "03-saved");
        drag_to_receiver(a, P::new(1080.0, 650.0))
    });
    step!("dragged the result out", |a| {
        received("cats cutout", 1);
        // The window has to know that the button is up again, or it would go on dragging.
        drag_to_receiver(a, at(0.72, 0.4, size))
    });
    step!("dragged out of the picture itself", |a| {
        received("cats cutout", 1);
        a.ui.invoke_choose_cutter(1)
    });
    step!("Lucida", |a| {
        assert!(a.ui.get_has_result());
        snap(a, "04-lucida");
        a.ui.invoke_choose_cutter(0);
        a.ui.set_mode(1);
        a.ui.invoke_mode_picked(1)
    });
    step!("split into parts", |a| {
        list(a);
        assert!(a.part_list().len() >= 5);
        snap(a, "05-parts");
        a.ui.window().dispatch_event(E::PointerMoved { position: at(0.72, 0.4, size) })
    });
    step!("pointer over a cat", |a| {
        snap(a, "06-hover");
        click(a, at(0.72, 0.4, size), B::Left);
        click(a, at(0.2, 0.5, size), B::Left)
    });
    step!("two cats selected", |a| {
        assert_eq!(a.part_list().iter().filter(|p| p.2).count(), 2);
        snap(a, "07-selected");
        a.ui.invoke_save()
    });
    step!("both saved", |a| {
        let f = saved(folder);
        println!("     {:?}", f.iter().map(|f| f.file_name().unwrap()).collect::<Vec<_>>());
        assert_eq!(f.len(), 2);
        drag_to_receiver(a, at(0.72, 0.4, size))
    });
    step!("dragged both selected parts out", |a| {
        received("cats Part", 2);
        assert_eq!(a.part_list().iter().filter(|p| p.2).count(), 2, "dragging must not change the selection");
        a.ui.invoke_join()
    });
    step!("joined", |a| {
        list(a);
        assert_eq!(a.part_list().iter().filter(|p| p.2).count(), 1);
        snap(a, "08-joined");
        // Clear the list and select by hand.
        a.ui.invoke_select_all();
        a.ui.invoke_key_remove()
    });
    step!("list is empty", |a| {
        assert!(a.part_list().is_empty());
        a.ui.window().dispatch_event(E::PointerMoved { position: at(0.2, 0.5, size) })
    });
    step!("pointer over a cat without parts", |a| {
        snap(a, "09-hover-live");
        click(a, at(0.2, 0.5, size), B::Left)
    });
    step!("clicked a cat", |a| {
        list(a);
        assert_eq!(a.part_list().len(), 1);
        assert!(a.part_list()[0].3, "the part has precise borders");
        drag(a, at(0.5, 0.02, size), at(0.995, 0.86, size))
    });
    step!("frame around the other cat", |a| {
        list(a);
        assert_eq!(a.part_list().len(), 2);
        snap(a, "10-clicked");
        a.ui.invoke_find("remote control".into())
    });
    step!("found by words", |a| {
        list(a);
        assert_eq!(a.part_list().iter().filter(|p| p.0.starts_with("remote control")).count(), 2);
        snap(a, "11-words");
        a.ui.set_settings_open(true)
    });
    step!("settings", |a| {
        snap(a, "12-settings");
        a.ui.set_settings_open(false);
        a.ui.set_mode(0);
        a.ui.invoke_mode_picked(0);
        a.open_files(vec![other.clone(), PathBuf::from("does not exist.png")])
    });
    step!("second picture and a missing one", |a| {
        println!("     message: {}", a.toast_text());
        assert!(a.toast_text().contains("does not exist.png"));
        snap(a, "13-two");
        shared::cover(ui::hwnd(a.ui.window()).unwrap());
        TAKEN.set(Some(shared::drag_in(vec![cats.clone(), other.clone()])))
    });
    step!("two files are dropped on the window", |a| assert!(a.ui.get_filled()));
    step!("both are open", |a| {
        assert_eq!(TAKEN.take().unwrap().try_recv(), Ok(true), "the window did not take the files");
        let current: Vec<bool> = a.ui.get_docs().iter().map(|d| d.current).collect();
        assert_eq!(current, [false, false, true, false], "the first of the new ones comes into view");
        snap(a, "14-dropped");
        a.ui.invoke_free_memory()
    });
    step!("memory is free again", |a| println!("     {}", a.ui.get_memory()));

    steps.truncate(end);
    let steps = Rc::new(RefCell::new(steps));
    let (timer, since) = (Rc::new(Timer::default()), Rc::new(RefCell::new((Instant::now(), Instant::now()))));
    let t0 = Instant::now();
    timer.clone().start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let _ = &timer;
        let (calm, started) = *since.borrow();
        if !a.idle() {
            since.borrow_mut().0 = Instant::now();
            assert!(started.elapsed() < Duration::from_secs(40), "stuck: {}", a.ui.get_busy());
            return;
        }
        // Live answers to hovering are not counted as work, so leave them a moment.
        if calm.elapsed() < Duration::from_millis(1200) {
            return;
        }
        let next = steps.borrow_mut().pop_front();
        match next {
            Some((n, f)) => {
                println!("{:5.1} s  {n}  [{}]", t0.elapsed().as_secs_f32(), a.ui.get_memory());
                f(&a);
                *since.borrow_mut() = (Instant::now(), Instant::now());
            }
            None => {
                let _ = slint::quit_event_loop();
            }
        }
    });
    slint::run_event_loop()?;
    println!("all fine");
    Ok(())
}
