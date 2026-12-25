//! The program's logic: opened pictures, what is shown, and what the buttons do.

use crate::engine::{Look, Pick};
use crate::exchange::{self, DropEvent, Offer, Offers};
use crate::models::{Id, MODELS, model};
use crate::parts::Mask;
use crate::picture::{Area, Picture, Plane};
use crate::settings::*;
use crate::ui::{self, DocItem, ModelItem, PartItem, image};
use crate::winutil;
use crate::worker::{self, Job, News, Piece, View, Worker};
use anyhow::{Context, Result};
use slint::{ComponentHandle, Image, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// A picture without its background, made by one of the models.
struct Cut {
    id: Id,
    clean: bool,
    alpha: Arc<Plane>,
    out: Arc<Picture>,
    view: Image,
    thumb: Image,
    /// Written ahead of time, so that dragging starts at once. Belongs to this trim setting.
    file: Option<(bool, PathBuf)>,
}

struct Part {
    id: u64,
    name: String,
    mask: Arc<Mask>,
    out: Arc<Picture>,
    at: Area,
    thumb: Image,
    selected: bool,
    /// Has precise borders, made with this model and setting.
    refined: Option<(Id, bool)>,
    /// The precise borders are on their way.
    asked: bool,
    /// Whatever no other part covers.
    rest: bool,
    /// Its borders could not be made precise and stay as they are.
    rough: bool,
}

struct Doc {
    id: u64,
    name: String,
    pic: Arc<Picture>,
    original: Image,
    thumb: Image,
    cuts: Vec<Cut>,
    /// The model that is working on it.
    cutting: Option<(Id, bool)>,
    failed: bool,
    look: Option<Arc<Look>>,
    looking: bool,
    splitting: bool,
    split_done: bool,
    parts: Vec<Part>,
    /// What a click at the pointer would select.
    hover: Option<Arc<Mask>>,
    hover_part: Option<u64>,
    /// The part made with the last clicks, which more clicks can change.
    trail: Option<(u64, Pick)>,
}

impl Doc {
    fn cut(&self, id: Id) -> Option<&Cut> {
        self.cuts.iter().find(|c| c.id == id)
    }

    fn part(&mut self, id: u64) -> Option<&mut Part> {
        self.parts.iter_mut().find(|p| p.id == id)
    }

    fn selected(&self) -> usize {
        self.parts.iter().filter(|p| p.selected).count()
    }

    /// The smallest part of some at a position between 0 and 1.
    fn smallest_at(&self, x: f32, y: f32, of: impl Fn(&Part) -> bool) -> Option<&Part> {
        let (px, py) = ((x * self.pic.w as f32) as u32, (y * self.pic.h as f32) as u32);
        self.parts.iter().filter(|p| of(p) && p.opacity(px, py) > 100).min_by_key(|p| p.at.w as u64 * p.at.h as u64)
    }

    /// The part that a click means. "Everything else" lies under everything that splitting missed, so it does not count
    /// until it is selected. Otherwise nobody could click what is missing.
    fn part_at(&self, x: f32, y: f32) -> Option<&Part> {
        self.smallest_at(x, y, |p| !p.rest || p.selected)
    }

    fn busy(&self) -> bool {
        self.cutting.is_some() || self.splitting || self.looking
    }
}

impl Part {
    fn opacity(&self, x: u32, y: u32) -> u8 {
        let a = self.at;
        if x < a.x || y < a.y || x >= a.x + a.w || y >= a.y + a.h {
            return 0;
        }
        self.out.px[((y - a.y) as usize * a.w as usize + (x - a.x) as usize) * 4 + 3]
    }

    fn new(id: u64, name: String, p: Piece) -> Part {
        Part { id, name, mask: p.mask, out: p.out, at: p.at, thumb: image(p.thumb), selected: false, refined: None, asked: false, rest: false, rough: false }
    }

    fn set(&mut self, p: Piece) {
        (self.mask, self.out, self.at, self.thumb) = (p.mask, p.out, p.at, image(p.thumb));
    }
}

struct Download {
    stop: Arc<AtomicBool>,
    done: u64,
}

#[derive(Clone)]
enum Action {
    Show(PathBuf),
    Page(Id),
    Try(Id),
    /// Takes the closest guess of a search in a picture.
    Guess(u64, String, Vec<Piece>),
}

/// What has to wait until the borders are precise.
#[derive(Clone, Copy, PartialEq)]
enum Then {
    Copy,
    Save,
}

struct Toast {
    text: String,
    action: Option<(&'static str, Action)>,
    bad: bool,
}

struct State {
    settings: Settings,
    docs: Vec<Doc>,
    current: Option<u64>,
    next: u64,
    downloads: HashMap<Id, Download>,
    /// Models that failed to download. They are not tried again until the user says so.
    given_up: Vec<Id>,
    opening: usize,
    busy: Option<(&'static str, Option<f32>)>,
    toast: Option<Toast>,
    warned_slow: bool,
    /// Numbers of the last questions about the pointer's position and about a click.
    ask_hover: u64,
    ask_click: Option<(u64, u64, Pick, Option<u64>)>,
    words: String,
    /// To be done as soon as the borders are precise.
    waiting: Vec<Then>,
}

pub struct Inner {
    pub ui: ui::App,
    s: RefCell<State>,
    worker: Worker,
    docs: Rc<VecModel<DocItem>>,
    parts: Rc<VecModel<PartItem>>,
    cutters: Rc<VecModel<ModelItem>>,
    models: Rc<VecModel<ModelItem>>,
    toast_timer: Timer,
    memory_timer: Timer,
    dragging: Cell<bool>,
}

thread_local! {
    static APP: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
}

/// Runs something on the interface thread, from any thread.
fn on_ui(f: impl FnOnce(&Rc<Inner>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(a) = APP.with_borrow(Weak::upgrade) {
            f(&a);
        }
    });
}

/// Changes only the rows that differ, so that the list keeps its scroll position and hovering stays smooth.
fn sync<T: Clone + PartialEq + 'static>(m: &VecModel<T>, new: Vec<T>) {
    while m.row_count() > new.len() {
        m.remove(m.row_count() - 1);
    }
    for (i, v) in new.into_iter().enumerate() {
        match m.row_data(i) {
            Some(old) if old == v => {}
            Some(_) => m.set_row_data(i, v),
            None => m.push(v),
        }
    }
}

fn megabytes(b: u64) -> String {
    if b >= 1_000_000_000 { format!("{:.1} GB", b as f64 / 1e9) } else { format!("{} MB", b / 1_000_000) }
}

const CUTTERS: [Cutter; 2] = [Cutter::Ben3, Cutter::Lucida];
/// More parts than this get their precise borders only once they are selected.
const REFINE_ALL: usize = 40;

/// Trims the picture if wanted. An empty picture stays as it is.
fn trimmed(p: &Picture, trim: bool) -> Picture {
    match p.visible() {
        Some(a) if trim => p.crop(a),
        _ => p.clone(),
    }
}

/// Puts parts back to their places in a picture of the original size.
fn assemble(pic: &Picture, parts: &[&Part]) -> Picture {
    let mut o = Picture::new(pic.w, pic.h);
    for p in parts {
        o.over(&p.out, (p.at.x, p.at.y));
    }
    o
}

fn new_temp_dir() -> Result<PathBuf> {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    let d = temp_dir().join(format!("out-{} {}-{}", winutil::timestamp(), std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&d).with_context(|| format!("could not create {}", d.display()))?;
    Ok(d)
}

impl Inner {
    fn model_item(&self, s: &State, id: Id) -> ModelItem {
        let m = model(id);
        let d = s.downloads.get(&id);
        ModelItem {
            key: MODELS.iter().position(|x| x.id == id).unwrap_or(0) as i32,
            name: m.name.into(),
            about: m.about.into(),
            detail: format!("{} download, uses up to {:.1} GB of graphics memory", megabytes(m.size()), m.memory as f32 / 1000.0).into(),
            installed: d.is_none() && m.installed(),
            loading: d.is_some(),
            progress: d.map_or(0.0, |d| d.done as f32 / m.size() as f32),
            licence: m.licence.into(),
        }
    }

    /// Shows the current state.
    pub fn refresh(&self) {
        let s = self.s.borrow();
        let u = &self.ui;
        let cutter = s.settings.cutter.id();
        let doc = s.docs.iter().find(|d| Some(d.id) == s.current);
        sync(&self.models, MODELS.iter().map(|m| self.model_item(&s, m.id)).collect());
        sync(
            &self.cutters,
            CUTTERS
                .iter()
                .map(|c| {
                    let mut i = self.model_item(&s, c.id());
                    i.detail = megabytes(model(c.id()).size()).into();
                    i
                })
                .collect(),
        );
        let mut words = self.model_item(&s, Id::Sam3);
        words.detail = format!("{} download", megabytes(model(Id::Sam3).size())).into();
        u.set_words_model(words);
        u.set_cutter(MODELS.iter().position(|m| m.id == cutter).unwrap_or(0) as i32);
        u.set_clean(s.settings.clean_edges);
        u.set_trim(s.settings.trim);
        u.set_fine(s.settings.fine_parts);
        u.set_folder(s.settings.folder.to_string_lossy().to_string().into());
        u.set_device(s.settings.processor as i32);
        u.set_keep(s.settings.keep as i32);
        sync(
            &self.docs,
            s.docs
                .iter()
                .map(|d| {
                    let c = d.cut(cutter);
                    DocItem {
                        id: d.id as i32,
                        name: d.name.as_str().into(),
                        thumb: c.map_or(&d.thumb, |c| &c.thumb).clone(),
                        state: if d.failed { 2 } else { (c.is_some() || !d.parts.is_empty()) as i32 },
                        current: Some(d.id) == s.current,
                    }
                })
                .collect(),
        );
        u.set_filled(doc.is_some());
        let cut = doc.and_then(|d| d.cut(cutter));
        u.set_has_result(cut.is_some());
        u.set_original(doc.map(|d| d.original.clone()).unwrap_or_default());
        u.set_result(cut.map(|c| c.view.clone()).unwrap_or_default());
        u.set_result_thumb(cut.map(|c| c.thumb.clone()).unwrap_or_default());
        let parts = doc.map_or(&[][..], |d| &d.parts);
        sync(
            &self.parts,
            parts
                .iter()
                .map(|p| PartItem {
                    id: p.id as i32,
                    name: p.name.as_str().into(),
                    detail: format!("{} x {}{}", p.at.w, p.at.h, if p.asked { ", refining edges" } else { "" }).into(),
                    thumb: p.thumb.clone(),
                    selected: p.selected,
                    hovered: doc.is_some_and(|d| d.hover_part == Some(p.id)),
                })
                .collect(),
        );
        u.set_selected(parts.iter().filter(|p| p.selected).count() as i32);
        u.set_overlay(match doc {
            Some(d) if u.get_mode() == 1 => image(overlay(d)),
            _ => Image::default(),
        });
        // Downloads that something waits for come first.
        let loading = s.downloads.iter().next();
        let (text, share, stop) = if let Some((id, d)) = loading.filter(|_| s.busy.is_none()) {
            let m = model(*id);
            if d.done >= m.size() {
                (format!("Preparing {}", m.name), -1.0, false)
            } else {
                (format!("Downloading {}, only once: {} of {}", m.name, megabytes(d.done), megabytes(m.size())), d.done as f32 / m.size() as f32, true)
            }
        } else if s.opening > 0 {
            ("Opening".to_string(), -1.0, false)
        } else if let Some((t, k)) = s.busy {
            (t.to_string(), k.unwrap_or(-1.0), doc.is_some_and(|d| d.splitting))
        } else {
            (String::new(), -1.0, false)
        };
        u.set_busy(text.into());
        u.set_busy_share(share);
        u.set_busy_stop(stop);
        let t = s.toast.as_ref();
        u.set_toast(t.map_or("", |t| &t.text).into());
        u.set_toast_action(t.and_then(|t| t.action.as_ref()).map_or("", |a| a.0).into());
        u.set_toast_bad(t.is_some_and(|t| t.bad));
    }

    fn toast(self: &Rc<Self>, text: impl Into<String>, action: Option<(&'static str, Action)>, bad: bool) {
        let mut text: String = text.into();
        if let Some(c) = text.get(..1) {
            text = c.to_uppercase() + &text[1..];
        }
        let long = bad || matches!(action, Some((_, Action::Guess(..))));
        self.s.borrow_mut().toast = Some(Toast { text, action, bad });
        let w = Rc::downgrade(self);
        self.toast_timer.start(TimerMode::SingleShot, Duration::from_secs(if long { 14 } else { 6 }), move || {
            if let Some(a) = w.upgrade() {
                a.s.borrow_mut().toast = None;
                a.refresh();
            }
        });
        self.refresh();
    }

    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Settings)) {
        let r = {
            let mut s = self.s.borrow_mut();
            f(&mut s.settings);
            self.worker.configure(s.settings.keep, s.settings.processor);
            s.settings.save()
        };
        if let Err(e) = r {
            self.toast(format!("The settings could not be saved: {e:#}"), None, true);
        }
        self.ensure();
    }

    /// Opens pictures, one after another in the background. Web addresses are downloaded first.
    pub fn open(self: &Rc<Self>, offers: Offers) {
        if offers.is_empty() {
            return self.toast("There is no picture in it", None, true);
        }
        {
            let mut s = self.s.borrow_mut();
            s.opening += offers.len();
            // Perhaps the internet is back.
            s.given_up.clear();
        }
        self.refresh();
        std::thread::spawn(move || {
            // Of several pictures the first one that works comes into view.
            let mut front = true;
            for ways in offers {
                let r = std::panic::catch_unwind(|| exchange::open_best(&ways)).unwrap_or_else(|_| Err(anyhow::anyhow!("the picture is damaged")));
                let r = r.map(|(p, name)| (worker::full_view(&p), worker::thumb(&p), Arc::new(p), name));
                let show = front && r.is_ok();
                front &= r.is_err();
                on_ui(move |a| {
                    a.s.borrow_mut().opening -= 1;
                    match r {
                        Ok((v, t, p, name)) => a.add(p, name, v, t, show),
                        Err(e) => a.toast(format!("{e:#}"), None, true),
                    }
                });
            }
        });
    }

    fn add(self: &Rc<Self>, pic: Arc<Picture>, name: String, v: View, t: View, show: bool) {
        {
            let mut s = self.s.borrow_mut();
            s.next += 1;
            let id = s.next;
            s.docs.push(Doc {
                id,
                name: if name.is_empty() { "Picture".into() } else { name },
                pic,
                original: image(v),
                thumb: image(t),
                cuts: vec![],
                cutting: None,
                failed: false,
                look: None,
                looking: false,
                splitting: false,
                split_done: false,
                parts: vec![],
                hover: None,
                hover_part: None,
                trail: None,
            });
            if show {
                s.current = Some(id);
            }
            if s.toast.as_ref().is_some_and(|t| t.bad) {
                s.toast = None;
            }
        }
        if show {
            self.ui.invoke_reset_view();
        }
        self.ensure();
    }

    /// Starts whatever is missing for what the user currently looks at.
    pub fn ensure(self: &Rc<Self>) {
        let mode = self.ui.get_mode();
        let mut need = vec![];
        {
            let mut s = self.s.borrow_mut();
            let (cutter, clean, fine) = (s.settings.cutter.id(), s.settings.clean_edges, s.settings.fine_parts);
            let ready = |s: &State, id: Id| !s.downloads.contains_key(&id) && model(id).installed();
            let (cutter_ready, sam_ready) = (ready(&s, cutter), ready(&s, Id::Sam2));
            // Any installed background model can refine borders.
            let refiner = std::iter::once(cutter).chain(CUTTERS.map(Cutter::id)).find(|id| ready(&s, *id));
            let current = s.current;
            if mode == 0 {
                for d in &mut s.docs {
                    let have = d.cut(cutter).map(|c| c.clean);
                    if have == Some(clean) || d.failed || d.cutting == Some((cutter, clean)) {
                        continue;
                    }
                    if !cutter_ready && have.is_none() {
                        need.push(cutter);
                        break;
                    }
                    d.cutting = Some((cutter, clean));
                    let alpha = d.cut(cutter).map(|c| c.alpha.clone());
                    self.worker.push(Job::Cut { doc: d.id, pic: d.pic.clone(), id: cutter, clean, alpha });
                }
            } else if let Some(d) = s.docs.iter_mut().find(|d| Some(d.id) == current) {
                if !d.failed && !d.split_done && !d.splitting && d.parts.is_empty() {
                    if sam_ready {
                        d.splitting = true;
                        self.worker.push(Job::Split { doc: d.id, pic: d.pic.clone(), look: d.look.clone(), fine });
                    } else {
                        need.push(Id::Sam2);
                    }
                } else if sam_ready && d.look.is_none() && !d.looking && !d.splitting && !d.failed {
                    d.looking = true;
                    self.worker.push(Job::Look { doc: d.id, pic: d.pic.clone() });
                }
                match refiner {
                    Some(id) => {
                        let many = d.parts.len() > REFINE_ALL;
                        for p in d.parts.iter_mut().filter(|p| !p.rest && !p.rough && !p.asked && p.refined != Some((id, clean)) && (p.selected || !many)) {
                            p.asked = true;
                            self.worker.push(Job::Refine { doc: d.id, part: p.id, pic: d.pic.clone(), mask: p.mask.clone(), id, clean });
                        }
                    }
                    None if !d.parts.is_empty() => need.push(cutter),
                    None => {}
                }
            }
        }
        for id in need {
            if !self.s.borrow().given_up.contains(&id) {
                self.download(id);
            }
        }
        self.refresh();
    }

    fn download(self: &Rc<Self>, id: Id) {
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut s = self.s.borrow_mut();
            if s.downloads.contains_key(&id) || model(id).installed() {
                return;
            }
            s.given_up.retain(|g| *g != id);
            s.downloads.insert(id, Download { stop: stop.clone(), done: 0 });
        }
        self.refresh();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                model(id).download(&stop, |done| {
                    on_ui(move |a| {
                        if let Some(d) = a.s.borrow_mut().downloads.get_mut(&id) {
                            d.done = done;
                        }
                        a.refresh();
                    })
                })
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("something unexpected happened")));
            let stopped = stop.load(Ordering::Relaxed);
            on_ui(move |a| {
                a.s.borrow_mut().downloads.remove(&id);
                if let Err(e) = r {
                    a.s.borrow_mut().given_up.push(id);
                    if stopped {
                        a.toast(format!("The download of {} was stopped. It continues where it left off.", model(id).name), Some(("Continue", Action::Try(id))), false);
                    } else {
                        a.toast(format!("{e:#}"), Some(("Open the model's page", Action::Page(id))), true);
                    }
                }
                a.ensure();
            });
        });
    }

    fn news(self: &Rc<Self>, n: News) {
        match n {
            News::Busy(b) => {
                self.s.borrow_mut().busy = b;
                self.refresh();
            }
            News::Cut { doc, id, alpha, out, view, thumb, found } => {
                let mut empty = false;
                {
                    let mut s = self.s.borrow_mut();
                    let current = s.current == Some(doc);
                    let trim = s.settings.trim;
                    let Some(d) = s.docs.iter_mut().find(|d| d.id == doc) else { return };
                    let clean = d.cutting.filter(|c| c.0 == id).is_none_or(|c| c.1);
                    if d.cutting.is_some_and(|c| c.0 == id) {
                        d.cutting = None;
                    }
                    d.cuts.retain(|c| c.id != id);
                    d.cuts.push(Cut { id, clean, alpha, out: out.clone(), view: image(view), thumb: image(thumb), file: None });
                    empty = !found && current || empty;
                    let name = format!("{} cutout", d.name);
                    // Written ahead of time, because dragging has to start at once.
                    std::thread::spawn(move || {
                        let r = (|| -> Result<PathBuf> {
                            let f = new_temp_dir()?.join(format!("{name}.png"));
                            trimmed(&out, trim).save(&f)?;
                            Ok(f)
                        })();
                        if let Ok(f) = r {
                            on_ui(move |a| {
                                let mut s = a.s.borrow_mut();
                                let d = s.docs.iter_mut().find(|d| d.id == doc);
                                if let Some(c) = d.and_then(|d| d.cuts.iter_mut().find(|c| c.id == id && Arc::ptr_eq(&c.out, &out))) {
                                    c.file = Some((trim, f));
                                }
                            });
                        }
                    });
                }
                if empty {
                    let other = if id == Id::Ben3 { "Lucida" } else { "BEN3" };
                    self.toast(format!("{} sees no clear subject here. Try {other}, or \"Split into parts\" and click what you want.", model(id).name), None, false);
                }
                self.ensure();
            }
            News::Looked { doc, look } => {
                if let Some(d) = self.s.borrow_mut().docs.iter_mut().find(|d| d.id == doc) {
                    (d.look, d.looking) = (Some(look), false);
                }
                self.refresh();
            }
            News::Split { doc, pieces } => {
                {
                    let mut s = self.s.borrow_mut();
                    let mut next = s.next;
                    if let Some(d) = s.docs.iter_mut().find(|d| d.id == doc) {
                        (d.splitting, d.split_done, d.trail, d.hover, d.hover_part) = (false, true, None, None, None);
                        let last = pieces.len().saturating_sub(1);
                        d.parts = pieces
                            .into_iter()
                            .enumerate()
                            .map(|(i, p)| {
                                next += 1;
                                let mut part = Part::new(next, format!("Part {}", i + 1), p);
                                // The splitter puts the remainder last. It has no score of its own.
                                if i == last && part.mask.score == 0.0 {
                                    (part.name, part.rest) = ("Everything else".into(), true);
                                }
                                part
                            })
                            .collect();
                    }
                    s.next = next;
                }
                self.ensure();
            }
            News::Words { doc, text, pieces, sure } => {
                if sure {
                    return self.add_found(doc, text, pieces);
                }
                self.ensure();
                if pieces.is_empty() {
                    self.toast(format!("Nothing in the picture matches \"{text}\". A short name works best, or click the thing in the picture."), None, false);
                } else {
                    self.toast(format!("Nothing in the picture clearly matches \"{text}\""), Some(("Show the closest match", Action::Guess(doc, text, pieces))), false);
                }
            }
            News::Refined { doc, part, piece } => {
                {
                    let mut s = self.s.borrow_mut();
                    let (cutter, clean) = (s.settings.cutter.id(), s.settings.clean_edges);
                    let ready = |id: Id| model(id).installed();
                    let id = std::iter::once(cutter).chain(CUTTERS.map(Cutter::id)).find(|id| ready(*id)).unwrap_or(cutter);
                    if let Some(p) = s.docs.iter_mut().find(|d| d.id == doc).and_then(|d| d.part(part)) {
                        p.asked = false;
                        // More clicks may have changed the part in the meantime.
                        if Arc::ptr_eq(&p.mask, &piece.mask) {
                            p.set(piece);
                            p.refined = Some((id, clean));
                        }
                    }
                }
                self.ensure();
                self.go_on();
            }
            News::Picked { ticket, mask } => self.picked(ticket, mask),
            News::Failed { doc, part, text } => {
                {
                    let mut s = self.s.borrow_mut();
                    s.waiting.clear();
                    if doc == 0 {
                        // A click or hovering failed.
                        s.ask_click = None;
                    }
                    if let Some(d) = s.docs.iter_mut().find(|d| d.id == doc) {
                        match part.and_then(|p| d.part(p)) {
                            // The first version of the part stays usable.
                            Some(p) => (p.asked, p.rough) = (false, true),
                            None => (d.failed, d.cutting, d.splitting, d.looking) = (true, None, false, false),
                        }
                    }
                }
                self.toast(text, None, true);
            }
            News::FellBack => {
                let first = !std::mem::replace(&mut self.s.borrow_mut().warned_slow, true);
                if first {
                    self.toast("The graphics card could not do it, probably because its memory is full. The processor did the work instead, which takes longer.", None, false);
                }
            }
        }
    }

    /// Puts what a search has found on top of the list and selects it.
    fn add_found(self: &Rc<Self>, doc: u64, text: String, pieces: Vec<Piece>) {
        {
            let mut s = self.s.borrow_mut();
            let mut next = s.next;
            if let Some(d) = s.docs.iter_mut().find(|d| d.id == doc) {
                for (i, p) in pieces.into_iter().enumerate().rev() {
                    // The same thing may be in the list already, found by splitting.
                    if let Some(k) = d.parts.iter().position(|o| !o.rest && o.mask.likeness(&p.mask) > 0.8) {
                        d.parts.remove(k);
                    }
                    next += 1;
                    let mut part = Part::new(next, if i == 0 { text.clone() } else { format!("{text} {}", i + 1) }, p);
                    part.selected = true;
                    d.parts.insert(0, part);
                }
                d.trail = None;
            }
            s.next = next;
        }
        self.ensure();
    }

    fn with_doc<R>(&self, f: impl FnOnce(&mut Doc) -> R) -> Option<R> {
        let mut s = self.s.borrow_mut();
        let id = s.current;
        s.docs.iter_mut().find(|d| Some(d.id) == id).map(f)
    }

    fn hover(self: &Rc<Self>, x: f32, y: f32, on: bool) {
        if self.ui.get_mode() != 1 || self.dragging.get() {
            return;
        }
        let inside = on && (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
        let mut ask = None;
        let changed = {
            let mut s = self.s.borrow_mut();
            let id = s.current;
            let mut ticket = s.ask_hover;
            let Some(d) = s.docs.iter_mut().find(|d| Some(d.id) == id) else { return };
            let part = if inside { d.part_at(x, y).map(|p| p.id) } else { None };
            let before = (d.hover_part, d.hover.is_some());
            d.hover_part = part;
            if part.is_some() || !inside {
                d.hover = None;
                ticket += 1;
            } else if let Some(l) = &d.look {
                ticket += 1;
                ask = Some((ticket, l.clone(), Pick { points: vec![(x, y, true)], ..Default::default() }));
            }
            let after = (d.hover_part, d.hover.is_some());
            s.ask_hover = ticket;
            before != after
        };
        if let Some((t, l, p)) = ask {
            self.worker.pick(t, l, p, false);
        }
        if changed {
            self.refresh();
        }
    }

    /// Clicks have even bigger numbers, so that they never get mixed up with hovering.
    const CLICK: u64 = 1 << 40;

    fn ask(self: &Rc<Self>, pick: Pick, part: Option<u64>) {
        let ask = {
            let mut s = self.s.borrow_mut();
            s.ask_hover += 1;
            let ticket = s.ask_hover + Self::CLICK;
            let Some(d) = s.docs.iter().find(|d| Some(d.id) == s.current) else { return };
            let (id, look) = (d.id, d.look.clone());
            if look.is_some() {
                s.ask_click = Some((ticket, id, pick.clone(), part));
            }
            look.map(|l| (ticket, l))
        };
        match ask {
            Some((t, l)) => self.worker.pick(t, l, pick, true),
            None => self.toast("One moment, the picture is still being looked at", None, false),
        }
    }

    fn picked(self: &Rc<Self>, ticket: u64, mask: Arc<Mask>) {
        let click = self.s.borrow_mut().ask_click.take_if(|c| c.0 == ticket);
        let Some((_, doc, pick, part)) = click else {
            {
                let mut s = self.s.borrow_mut();
                if s.ask_hover != ticket {
                    return;
                }
                let id = s.current;
                let Some(d) = s.docs.iter_mut().find(|d| Some(d.id) == id) else { return };
                d.hover = Some(mask);
            }
            return self.refresh();
        };
        {
            let mut s = self.s.borrow_mut();
            s.next += 1;
            let next = s.next;
            let Some(d) = s.docs.iter_mut().find(|d| d.id == doc) else { return };
            let Some(piece) = worker::quick_piece(&d.pic, mask) else { return };
            match part.and_then(|p| d.part(p)) {
                Some(p) => {
                    p.set(piece);
                    (p.refined, p.asked, p.rough) = (None, false, false);
                    if let Some(t) = d.trail.as_mut().filter(|t| Some(t.0) == part) {
                        t.1 = pick;
                    }
                }
                None => {
                    let n = d.parts.iter().filter(|p| !p.rest).count() + 1;
                    let mut p = Part::new(next, format!("Part {n}"), piece);
                    p.selected = true;
                    d.parts.insert(0, p);
                    d.trail = Some((next, pick));
                }
            }
            d.hover = None;
        }
        self.ensure();
    }

    fn click(self: &Rc<Self>, x: f32, y: f32, more: bool, less: bool) {
        if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
            return;
        }
        if more || less {
            return self.correct(x, y, more);
        }
        let hit = self.with_doc(|d| {
            let id = d.part_at(x, y).map(|p| p.id);
            if let Some(p) = id.and_then(|i| d.part(i)) {
                p.selected = !p.selected;
            }
            id.is_some()
        });
        if hit == Some(true) {
            return self.ensure();
        }
        self.ask(Pick { points: vec![(x, y, true)], ..Default::default() }, None);
    }

    /// Adds whatever lies at a point to the selected part, or takes it away.
    fn correct(self: &Rc<Self>, x: f32, y: f32, add: bool) {
        let what = self.with_doc(|d| {
            let chosen: Vec<u64> = d.parts.iter().filter(|p| p.selected).map(|p| p.id).collect();
            let here = d.smallest_at(x, y, |p| p.selected).map(|p| p.id);
            let trail = d.trail.clone().filter(|(p, _)| chosen.contains(p));
            let id = match (add, here, &chosen[..], &trail) {
                (_, _, [], _) => return Err("First select the part you want to change. Then Shift+click adds to it and right-click takes away from it."),
                (false, None, ..) => return Err("Right-click takes something away from a selected part, and there is none at this spot"),
                // It is part of it already.
                (true, Some(_), ..) => return Ok(None),
                (false, Some(p), ..) => p,
                // After clicking something new, more clicks are about that.
                (true, None, _, Some((p, _))) => *p,
                (true, None, [p], _) => *p,
                (true, None, ..) => return Err("Shift+click adds to one part. Select only the one you want to change."),
            };
            if let Some(o) = d.part_at(x, y).filter(|_| add).map(|p| p.id) {
                return Ok(Some((id, Err(o))));
            }
            let pick = match trail {
                // The model knows all clicks that made this part, so it can weigh them together.
                Some((p, mut pick)) if p == id => {
                    pick.points.push((x, y, add));
                    pick
                }
                _ => Pick { points: vec![(x, y, true)], change: d.part(id).map(|p| (p.mask.clone(), add)), ..Default::default() },
            };
            Ok(Some((id, Ok(pick))))
        });
        match what {
            Some(Err(text)) => self.toast(text, None, false),
            Some(Ok(Some((id, Ok(pick))))) => self.ask(pick, Some(id)),
            Some(Ok(Some((id, Err(other))))) => self.unite(&[id, other]),
            _ => {}
        }
    }

    fn frame(self: &Rc<Self>, a: f32, b: f32, c: f32, d: f32) {
        let f = [a, b, c, d].map(|v| v.clamp(0.0, 1.0));
        if f[2] - f[0] > 0.004 && f[3] - f[1] > 0.004 {
            self.ask(Pick { frame: Some(f), ..Default::default() }, None);
        }
    }

    /// The finished files: name and picture. In the second mode these are the wanted parts.
    fn products(&self, wanted: impl Fn(&Part) -> bool) -> Vec<(String, Picture)> {
        let s = self.s.borrow();
        let Some(d) = s.docs.iter().find(|d| Some(d.id) == s.current) else { return vec![] };
        let trim = s.settings.trim;
        if self.ui.get_mode() == 0 {
            return d.cut(s.settings.cutter.id()).map(|c| (format!("{} cutout", d.name), trimmed(&c.out, trim))).into_iter().collect();
        }
        d.parts
            .iter()
            .filter(|p| wanted(p))
            .map(|p| (clean_name(&format!("{} {}", d.name, p.name)), if trim { trimmed(&p.out, true) } else { assemble(&d.pic, &[p]) }))
            .collect()
    }

    fn drag(self: &Rc<Self>, part: Option<u64>) {
        let ready = {
            let s = self.s.borrow();
            let d = s.docs.iter().find(|d| Some(d.id) == s.current);
            d.filter(|_| self.ui.get_mode() == 0).and_then(|d| d.cut(s.settings.cutter.id())).and_then(|c| c.file.clone()).filter(|(t, f)| *t == s.settings.trim && f.exists()).map(|f| f.1)
        };
        let all_selected = part.is_none_or(|i| self.with_doc(|d| d.part(i).is_some_and(|p| p.selected)).unwrap_or(false));
        let r = (|| -> Result<(Vec<PathBuf>, Picture)> {
            let list = self.products(|p| if all_selected { p.selected } else { Some(p.id) == part });
            let small = list.first().map(|l| l.1.fit(200)).context("there is nothing to drag yet")?;
            if let Some(f) = ready {
                return Ok((vec![f], small));
            }
            let dir = new_temp_dir()?;
            Ok((write_all(&dir, list)?, small))
        })();
        match (r, ui::hwnd(self.ui.window())) {
            (Ok((files, small)), Some(h)) => {
                self.dragging.set(true);
                let w = Rc::downgrade(self);
                exchange::drag_out(h, files, small, move |r| {
                    let Some(a) = w.upgrade() else { return };
                    a.dragging.set(false);
                    // Windows swallowed the release of the mouse button.
                    let position = slint::LogicalPosition::new(-1.0, -1.0);
                    a.ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button: slint::platform::PointerEventButton::Left });
                    a.ui.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
                    if let Err(e) = r {
                        a.toast(format!("Dragging failed: {e:#}"), None, true);
                    }
                });
            }
            (Err(e), _) => self.toast(format!("{e:#}"), None, true),
            _ => {}
        }
    }

    fn canvas_drag(self: &Rc<Self>, x: f32, y: f32) -> bool {
        if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
            return false;
        }
        if self.ui.get_mode() == 0 {
            if self.ui.get_has_result() {
                self.drag(None);
            }
            return self.ui.get_has_result();
        }
        let part = self.with_doc(|d| d.part_at(x, y).map(|p| p.id)).flatten();
        if part.is_some() {
            self.drag(part);
        }
        part.is_some()
    }

    /// Are the borders of the wanted parts still being worked on?
    fn unfinished(&self, then: Then) -> bool {
        self.ui.get_mode() == 1
            && self.with_doc(|d| {
                let all = then == Then::Save && d.selected() == 0;
                d.parts.iter().any(|p| (p.selected || all) && p.asked)
            }) == Some(true)
    }

    fn copy(self: &Rc<Self>) {
        if self.unfinished(Then::Copy) {
            return self.wait_for(Then::Copy, "Copying as soon as the edges are refined");
        }
        let mode = self.ui.get_mode();
        let p = {
            let s = self.s.borrow();
            let Some(d) = s.docs.iter().find(|d| Some(d.id) == s.current) else { return };
            if mode == 0 {
                d.cut(s.settings.cutter.id()).map(|c| (trimmed(&c.out, s.settings.trim), "Copied without the background".to_string()))
            } else {
                let sel: Vec<&Part> = d.parts.iter().filter(|p| p.selected).collect();
                let text = if sel.len() == 1 { format!("Copied \"{}\"", sel[0].name) } else { format!("Copied {} parts as one picture", sel.len()) };
                (!sel.is_empty()).then(|| (trimmed(&assemble(&d.pic, &sel), s.settings.trim), text))
            }
        };
        match p.map(|(p, text)| exchange::copy_picture(&p).map(|_| text)) {
            Some(Ok(text)) => self.toast(text, None, false),
            Some(Err(e)) => self.toast(format!("Copying failed: {e:#}"), None, true),
            None => self.toast(if mode == 0 { "There is no result to copy yet" } else { "Select the parts you want to copy first" }, None, false),
        }
    }

    fn save(self: &Rc<Self>) {
        if self.unfinished(Then::Save) {
            return self.wait_for(Then::Save, "Saving as soon as the edges are refined");
        }
        let any = self.with_doc(|d| d.selected() > 0).unwrap_or(false);
        let list = self.products(|p| p.selected || !any);
        self.write(list);
    }

    fn wait_for(self: &Rc<Self>, then: Then, text: &str) {
        {
            let mut s = self.s.borrow_mut();
            s.waiting.retain(|t| *t != then);
            s.waiting.push(then);
        }
        self.toast(text, None, false);
    }

    /// Does what had to wait for precise borders.
    fn go_on(self: &Rc<Self>) {
        let all = self.s.borrow().waiting.clone();
        for t in all.into_iter().filter(|t| !self.unfinished(*t)) {
            self.s.borrow_mut().waiting.retain(|w| *w != t);
            match t {
                Then::Copy => self.copy(),
                Then::Save => self.save(),
            }
        }
    }

    /// Writes into the save folder without holding up the window.
    fn write(self: &Rc<Self>, list: Vec<(String, Picture)>) {
        if list.is_empty() {
            return self.toast("There is nothing to save yet", None, false);
        }
        let dir = self.s.borrow().settings.folder.clone();
        std::thread::spawn(move || {
            let r = std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display())).and_then(|_| write_all(&dir, list));
            on_ui(move |a| match r {
                Ok(f) => {
                    let name = f[0].file_name().unwrap_or_default().to_string_lossy().to_string();
                    let text = if f.len() == 1 { format!("Saved as {name}") } else { format!("Saved {} pictures", f.len()) };
                    a.toast(text, Some(("Show in folder", Action::Show(f[0].clone()))), false);
                }
                Err(e) => a.toast(format!("Saving failed: {e:#}"), None, true),
            });
        });
    }

    fn save_as(self: &Rc<Self>) {
        let any = self.with_doc(|d| d.selected() == 1).unwrap_or(false);
        let mut list = self.products(|p| p.selected && any);
        if list.len() != 1 {
            return self.toast("Select exactly one part first", None, false);
        }
        let (name, p) = list.remove(0);
        let folder = self.s.borrow().settings.folder.clone();
        winutil::dialog(
            ui::hwnd(self.ui.window()),
            move |o| winutil::save_dialog(o, &folder, &name),
            move |f| {
                let r = p.save(&f);
                on_ui(move |a| match r {
                    Ok(()) => a.toast("Saved", Some(("Show in folder", Action::Show(f))), false),
                    Err(e) => a.toast(format!("Saving failed: {e:#}"), None, true),
                });
            },
        );
    }

    fn save_all(self: &Rc<Self>) {
        let (list, waiting) = {
            let s = self.s.borrow();
            let id = s.settings.cutter.id();
            let list: Vec<_> = s.docs.iter().filter_map(|d| d.cut(id).map(|c| (format!("{} cutout", d.name), trimmed(&c.out, s.settings.trim)))).collect();
            let n = s.docs.iter().filter(|d| !d.failed).count();
            (list, n)
        };
        if list.len() < waiting {
            return self.toast(format!("{} pictures are still being worked on", waiting - list.len()), None, false);
        }
        self.write(list);
    }

    fn close(self: &Rc<Self>, id: u64) {
        self.worker.cancel(id, |_| true);
        {
            let mut s = self.s.borrow_mut();
            let Some(i) = s.docs.iter().position(|d| d.id == id) else { return };
            s.docs.remove(i);
            if s.current == Some(id) {
                s.current = s.docs.get(i.min(s.docs.len().saturating_sub(1))).map(|d| d.id);
            }
        }
        self.ui.invoke_reset_view();
        self.ensure();
    }

    fn split_again(self: &Rc<Self>) {
        self.s.borrow_mut().given_up.retain(|g| *g != Id::Sam2);
        self.with_doc(|d| {
            if d.splitting {
                return;
            }
            self.worker.cancel(d.id, |j| matches!(j, Job::Refine { .. }));
            d.parts.clear();
            (d.split_done, d.failed, d.trail) = (false, false, None);
        });
        self.ensure();
    }

    fn find(self: &Rc<Self>, text: String) {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || !model(Id::Sam3).installed() {
            return;
        }
        self.s.borrow_mut().words = text.clone();
        self.with_doc(|d| {
            // What is found gets selected instead.
            d.parts.iter_mut().for_each(|p| p.selected = false);
            // "cat, dog" are two searches.
            for w in text.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                self.worker.push(Job::Words { doc: d.id, pic: d.pic.clone(), text: w.to_string() });
            }
        });
        // The words stay in the field, but the keyboard goes back to the shortcuts.
        self.refresh();
    }

    fn join(self: &Rc<Self>) {
        let chosen = self.with_doc(|d| d.parts.iter().filter(|p| p.selected).map(|p| p.id).collect::<Vec<_>>());
        self.unite(&chosen.unwrap_or_default());
    }

    /// Makes one part of several, which keeps the name and the place of the first one.
    fn unite(self: &Rc<Self>, ids: &[u64]) {
        {
            let mut s = self.s.borrow_mut();
            s.next += 1;
            let next = s.next;
            let id = s.current;
            let Some(d) = s.docs.iter_mut().find(|d| Some(d.id) == id) else { return };
            let all: Vec<&Part> = ids.iter().filter_map(|i| d.parts.iter().find(|p| p.id == *i)).collect();
            let Some(m) = Mask::joined(&all.iter().map(|p| &*p.mask).collect::<Vec<_>>()).filter(|_| all.len() > 1) else { return };
            let (name, rest) = (all[0].name.clone(), all.iter().any(|p| p.rest));
            let Some(piece) = worker::quick_piece(&d.pic, Arc::new(m)) else { return };
            let at = d.parts.iter().take_while(|p| p.id != ids[0]).filter(|p| !ids.contains(&p.id)).count();
            d.parts.retain(|p| !ids.contains(&p.id));
            let mut p = Part::new(next, name, piece);
            (p.selected, p.rest) = (true, rest);
            d.parts.insert(at, p);
            d.hover_part = None;
        }
        self.ensure();
    }

    fn remove_parts(self: &Rc<Self>, which: impl Fn(&Part) -> bool) {
        self.with_doc(|d| {
            d.parts.retain(|p| !which(p));
            d.hover_part = None;
            // An emptied list stays empty until the user splits again.
            d.split_done = true;
        });
        self.ensure();
    }

    fn stop(self: &Rc<Self>) {
        let mut s = self.s.borrow_mut();
        let current = s.current;
        if let Some(d) = s.docs.iter_mut().find(|d| Some(d.id) == current && d.splitting) {
            self.worker.cancel(d.id, |j| matches!(j, Job::Split { .. }));
            (d.splitting, d.split_done) = (false, true);
        } else {
            for d in s.downloads.values() {
                d.stop.store(true, Ordering::Relaxed);
            }
        }
        drop(s);
        self.refresh();
    }

    fn get_model(self: &Rc<Self>, i: i32) {
        let id = MODELS[i as usize].id;
        if let Some(d) = self.s.borrow().downloads.get(&id) {
            return d.stop.store(true, Ordering::Relaxed);
        }
        self.download(id);
    }

    fn remove_model(self: &Rc<Self>, i: i32) {
        let m = &MODELS[i as usize];
        self.s.borrow_mut().given_up.push(m.id);
        self.worker.unload();
        // The engine lets go of the file first.
        Timer::single_shot(Duration::from_millis(300), move || {
            on_ui(move |a| match m.remove() {
                Ok(()) => a.toast(format!("{} was deleted", m.name), None, false),
                Err(e) => a.toast(format!("{e:#}. Please try again in a moment."), None, true),
            })
        });
    }

    /// For automated checks: is everything done, and what is there?
    pub fn idle(&self) -> bool {
        let s = self.s.borrow();
        !self.dragging.get() && s.opening == 0 && s.downloads.is_empty() && s.busy.is_none() && s.ask_click.is_none() && s.docs.iter().all(|d| !d.busy() && d.parts.iter().all(|p| !p.asked))
    }

    pub fn toast_text(&self) -> String {
        self.s.borrow().toast.as_ref().map_or(String::new(), |t| t.text.clone())
    }

    /// Name, size, whether selected and whether refined of all parts.
    pub fn part_list(&self) -> Vec<(String, Area, bool, bool)> {
        self.with_doc(|d| d.parts.iter().map(|p| (p.name.clone(), p.at, p.selected, p.refined.is_some())).collect()).unwrap_or_default()
    }
}

/// Writes pictures under free names and returns the files.
fn write_all(dir: &Path, list: Vec<(String, Picture)>) -> Result<Vec<PathBuf>> {
    use rayon::prelude::*;
    let mut taken: Vec<PathBuf> = vec![];
    let jobs: Vec<(PathBuf, Picture)> = list
        .into_iter()
        .map(|(n, p)| {
            let mut f = free_name(dir, &n);
            let mut k = 2;
            while taken.contains(&f) {
                f = free_name(dir, &format!("{n} {k}"));
                k += 1;
            }
            taken.push(f.clone());
            (f, p)
        })
        .collect();
    jobs.into_par_iter().map(|(f, p)| p.save(&f).map(|_| f)).collect()
}

/// Marks the selected parts and whatever lies under the pointer.
fn overlay(d: &Doc) -> View {
    let k = (1100.0 / d.pic.w.max(d.pic.h) as f32).min(1.0);
    let (w, h) = (((d.pic.w as f32 * k) as u32).max(1), ((d.pic.h as f32 * k) as u32).max(1));
    let n = (w * h) as usize;
    let (mut chosen, mut hovered) = (vec![0u8; n], vec![0u8; n]);
    let paint = |p: &Part, to: &mut [u8]| {
        let range = |a: u32, len: u32, all: u32| ((a as f32 * k) as u32, (((a + len) as f32 * k).ceil() as u32).min(all));
        let ((x0, x1), (y0, y1)) = (range(p.at.x, p.at.w, w), range(p.at.y, p.at.h, h));
        for y in y0..y1 {
            for x in x0..x1 {
                let o = &mut to[(y * w + x) as usize];
                *o = (*o).max(p.opacity(((x as f32 + 0.5) / k) as u32, ((y as f32 + 0.5) / k) as u32));
            }
        }
    };
    let any = d.selected() > 0;
    for p in d.parts.iter().filter(|p| p.selected) {
        paint(p, &mut chosen);
    }
    if let Some(p) = d.hover_part.and_then(|i| d.parts.iter().find(|p| p.id == i)) {
        paint(p, &mut hovered);
    } else if let Some(m) = &d.hover {
        for (o, v) in hovered.iter_mut().zip(m.values.scale(w, h).v) {
            *o = (crate::matting::ramp(v, -1.0, 1.0) * 255.0) as u8;
        }
    }
    let edge = |a: &[u8], i: usize, x: u32, y: u32| {
        let on = a[i] > 127;
        let other = |j: usize| (a[j] > 127) != on;
        (x > 0 && other(i - 1)) || (x + 1 < w && other(i + 1)) || (y > 0 && other(i - w as usize)) || (y + 1 < h && other(i + w as usize))
    };
    let mut v = View::new(w, h);
    for (i, o) in v.make_mut_bytes().chunks_exact_mut(4).enumerate() {
        let (x, y) = (i as u32 % w, i as u32 / w);
        // Everything here is multiplied with its opacity already.
        let c = if edge(&hovered, i, x, y) {
            [255, 255, 255, 255]
        } else if any && edge(&chosen, i, x, y) {
            [94, 158, 255, 255]
        } else {
            let t = hovered[i] as u32 * 90 / 255;
            let dark = if any { (255 - chosen[i] as u32) * 165 / 255 } else { 0 };
            let dark = dark * (255 - t) / 255;
            [(94 * t / 255 + 12 * dark / 255) as u8, (158 * t / 255 + 13 * dark / 255) as u8, (t + 16 * dark / 255) as u8, (t + dark) as u8]
        };
        o.copy_from_slice(&c);
    }
    v
}

/// Creates the window and everything behind it.
pub fn start() -> Result<Rc<Inner>> {
    let settings = Settings::load();
    let u = ui::App::new()?;
    let worker = Worker::start(settings.keep, settings.processor, |n| on_ui(move |a| a.news(n)));
    let a = Rc::new(Inner {
        ui: u,
        s: RefCell::new(State {
            settings,
            docs: vec![],
            current: None,
            next: 0,
            downloads: HashMap::new(),
            given_up: vec![],
            opening: 0,
            busy: None,
            toast: None,
            warned_slow: false,
            ask_hover: 0,
            ask_click: None,
            words: String::new(),
            waiting: vec![],
        }),
        worker,
        docs: Default::default(),
        parts: Default::default(),
        cutters: Default::default(),
        models: Default::default(),
        toast_timer: Default::default(),
        memory_timer: Default::default(),
        dragging: Cell::new(false),
    });
    APP.set(Rc::downgrade(&a));
    let u = &a.ui;
    u.set_docs(ModelRc::from(a.docs.clone()));
    u.set_parts(ModelRc::from(a.parts.clone()));
    u.set_cutters(ModelRc::from(a.cutters.clone()));
    u.set_models(ModelRc::from(a.models.clone()));
    u.set_version(env!("CARGO_PKG_VERSION").into());

    /// Connects a callback of the window to a line of code that may use `a`.
    macro_rules! on {
        ($name:ident, |$a:ident $(, $p:ident)*| $body:expr) => {{
            let w = Rc::downgrade(&a);
            u.$name(move |$($p),*| {
                let Some($a) = w.upgrade() else { return Default::default() };
                $body
            });
        }};
    }
    on!(on_open, |a| winutil::dialog(ui::hwnd(a.ui.window()), winutil::open_dialog, |f: Vec<PathBuf>| on_ui(move |a| a.open_files(f))));
    on!(on_paste, |a| {
        let o = exchange::read_clipboard();
        if o.is_empty() { a.toast("There is no picture on the clipboard", None, false) } else { a.open(o) }
    });
    on!(on_mode_picked, |a, _i| {
        // Trying again is what switching back and forth is for.
        a.with_doc(|d| d.failed = false);
        a.ensure()
    });
    on!(on_doc_picked, |a, i| {
        a.s.borrow_mut().current = Some(i as u64);
        a.ui.invoke_reset_view();
        a.ensure()
    });
    on!(on_doc_closed, |a, i| a.close(i as u64));
    on!(on_choose_cutter, |a, i| {
        let id = MODELS[i as usize].id;
        a.s.borrow_mut().given_up.retain(|g| *g != id);
        a.with_doc(|d| d.failed = false);
        a.change(|s| s.cutter = if id == Id::Lucida { Cutter::Lucida } else { Cutter::Ben3 })
    });
    on!(on_set_clean, |a, on| a.change(|s| s.clean_edges = on));
    on!(on_set_trim, |a, on| a.change(|s| s.trim = on));
    on!(on_set_fine, |a, on| {
        a.change(|s| s.fine_parts = on);
        if a.with_doc(|d| d.split_done && !d.parts.is_empty()) == Some(true) {
            a.split_again();
        }
    });
    on!(on_drag_result, |a| a.drag(None));
    on!(on_copy, |a| a.copy());
    on!(on_save, |a| a.save());
    on!(on_save_as, |a| a.save_as());
    on!(on_save_all, |a| a.save_all());
    on!(on_split, |a| a.split_again());
    on!(on_find, |a, t| a.find(t.to_string()));
    on!(on_part_clicked, |a, i| {
        a.with_doc(|d| {
            if let Some(p) = d.part(i as u64) {
                p.selected = !p.selected;
            }
        });
        a.ensure()
    });
    on!(on_part_hover, |a, i, on| {
        a.with_doc(|d| {
            if on {
                (d.hover_part, d.hover) = (Some(i as u64), None);
            } else if d.hover_part == Some(i as u64) {
                d.hover_part = None;
            }
        });
        a.refresh()
    });
    on!(on_part_drag, |a, i| a.drag(Some(i as u64)));
    on!(on_part_remove, |a, i| a.remove_parts(|p| p.id == i as u64));
    on!(on_select_all, |a| {
        a.with_doc(|d| {
            let all = d.selected() < d.parts.len();
            d.parts.iter_mut().for_each(|p| p.selected = all);
        });
        a.ensure()
    });
    on!(on_join, |a| a.join());
    on!(on_hover, |a, x, y, on| a.hover(x, y, on));
    on!(on_click, |a, x, y, more, less| a.click(x, y, more, less));
    on!(on_frame, |a, x, y, x2, y2| a.frame(x, y, x2, y2));
    on!(on_canvas_drag, |a, x, y| a.canvas_drag(x, y));
    on!(on_stop, |a| a.stop());
    on!(on_free_memory, |a| a.worker.unload());
    on!(on_toast_clicked, |a| {
        let t = a.s.borrow_mut().toast.take();
        match t.and_then(|t| t.action).map(|t| t.1) {
            Some(Action::Show(f)) => winutil::reveal(&f),
            Some(Action::Page(id)) => winutil::open_page(model(id).page),
            Some(Action::Try(id)) => a.download(id),
            Some(Action::Guess(doc, text, pieces)) => a.add_found(doc, text, pieces),
            None => {}
        }
        a.refresh()
    });
    on!(on_toast_closed, |a| {
        a.s.borrow_mut().toast = None;
        a.refresh()
    });
    on!(on_pick_folder, |a| winutil::dialog(ui::hwnd(a.ui.window()), winutil::folder_dialog, |f| on_ui(move |a| a.change(|s| s.folder = f))));
    on!(on_open_folder, |a| winutil::open_folder(&a.s.borrow().settings.folder));
    on!(on_set_device, |a, i| {
        a.worker.unload();
        a.change(|s| s.processor = i == 1)
    });
    on!(on_set_keep, |a, i| a.change(|s| s.keep = [Keep::Never, Keep::Minute, Keep::TenMinutes][i.clamp(0, 2) as usize]));
    on!(on_get_model, |a, i| a.get_model(i));
    on!(on_remove_model, |a, i| a.remove_model(i));
    on!(on_model_page, |_a, i| winutil::open_page(MODELS[i as usize].page));
    on!(on_model_licence, |_a, i| winutil::open_page(MODELS[i as usize].licence_page));
    on!(on_licences, |a| {
        let f = data_dir().join("licences.txt");
        match std::fs::create_dir_all(data_dir()).and_then(|_| std::fs::write(&f, crate::licences::text())) {
            Ok(()) => winutil::open_text(&f),
            Err(e) => a.toast(format!("The licences could not be written: {e}"), None, true),
        }
    });
    on!(on_key_remove, |a| a.remove_parts(|p| p.selected));
    on!(on_key_clear, |a| {
        a.with_doc(|d| d.parts.iter_mut().for_each(|p| p.selected = false));
        a.refresh()
    });

    let (w, meter) = (Rc::downgrade(&a), crate::vram::Meter::new());
    let show_memory = move || {
        if let Some(a) = w.upgrade() {
            let b = meter.used();
            a.ui.set_memory(megabytes(b).into());
            // The window itself needs a little as well.
            a.ui.set_memory_used(b > 250_000_000);
        }
    };
    show_memory();
    a.memory_timer.start(TimerMode::Repeated, Duration::from_millis(1000), show_memory);
    a.refresh();
    Ok(a)
}

impl Inner {
    pub fn open_files(self: &Rc<Self>, f: Vec<PathBuf>) {
        if !f.is_empty() {
            self.open(f.into_iter().map(|p| vec![Offer::File(p)]).collect());
        }
    }

    /// Prepares the native window: colours of the title bar and receiving drops.
    pub fn attach(self: &Rc<Self>) {
        let w = Rc::downgrade(self);
        ui::with_hwnd(&self.ui, move |h| {
            winutil::dark_caption(h, ui::CAPTION);
            let w2 = w.clone();
            let r = exchange::receive_drops(
                h,
                Rc::new(move |e| {
                    let Some(a) = w2.upgrade() else { return };
                    match e {
                        DropEvent::Over(on) => a.ui.set_drop_hover(on),
                        DropEvent::Dropped(o) => a.open(o),
                    }
                }),
            );
            if let (Err(e), Some(a)) = (r, w.upgrade()) {
                a.toast(format!("Dropping pictures does not work: {e:#}"), None, true);
            }
        });
    }
}

/// Set for a second attempt without OpenGL, which is missing in some remote sessions and virtual machines.
const SOFTWARE: &str = "BACKGROUND_REMOVER_SOFTWARE";

pub fn run(files: Vec<PathBuf>) -> Result<()> {
    let software = std::env::var_os(SOFTWARE).is_some();
    ui::init_backend(software)?;
    let a = start()?;
    if let Err(e) = a.ui.show() {
        if software {
            return Err(e.into());
        }
        std::process::Command::new(std::env::current_exe()?).args(files).env(SOFTWARE, "1").spawn()?;
        return Ok(());
    }
    a.attach();
    a.open_files(files);
    std::thread::spawn(clean_temp);
    slint::run_event_loop()?;
    // Unfinished downloads continue next time.
    for d in a.s.borrow().downloads.values() {
        d.stop.store(true, Ordering::Relaxed);
    }
    Ok(())
}
