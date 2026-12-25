//! Does the slow work on threads of its own and reports back.

use crate::engine::{Engine, Look, Look3, Pick, Picker, preview};
use crate::matting::cut;
use crate::models::Id;
use crate::parts::{Mask, arrange};
use crate::picture::{Area, Picture, Plane};
use crate::settings::Keep;
use rayon::prelude::*;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// A picture ready to be shown. Can cross threads, unlike a Slint image.
pub type View = SharedPixelBuffer<Rgba8Pixel>;

/// Size of the small pictures in lists, in pixels.
const THUMB: u32 = 160;
/// Larger previews would only cost graphics memory.
const PREVIEW: u32 = 2560;

pub fn view(p: &Picture, side: u32) -> View {
    let p = p.fit(side);
    let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(p.w, p.h);
    for (o, c) in b.make_mut_bytes().chunks_exact_mut(4).zip(p.px.chunks_exact(4)) {
        let m = |v: u8| ((v as u32 * c[3] as u32 + 127) / 255) as u8;
        o.copy_from_slice(&[m(c[0]), m(c[1]), m(c[2]), c[3]]);
    }
    b
}

pub fn full_view(p: &Picture) -> View {
    view(p, PREVIEW)
}

pub fn thumb(p: &Picture) -> View {
    view(p, THUMB)
}

/// A part that is ready to be used.
#[derive(Clone)]
pub struct Piece {
    pub mask: Arc<Mask>,
    pub out: Arc<Picture>,
    /// Where it lies in the original.
    pub at: Area,
    pub thumb: View,
}

pub enum Job {
    /// Removes the background. With `alpha` only the colours are done again.
    Cut { doc: u64, pic: Arc<Picture>, id: Id, clean: bool, alpha: Option<Arc<Plane>> },
    /// Prepares a picture for clicks.
    Look { doc: u64, pic: Arc<Picture> },
    Split { doc: u64, pic: Arc<Picture>, look: Option<Arc<Look>>, fine: bool },
    Words { doc: u64, pic: Arc<Picture>, text: String },
    /// Gives one part precise borders.
    Refine { doc: u64, part: u64, pic: Arc<Picture>, mask: Arc<Mask>, id: Id, clean: bool },
}

impl Job {
    pub fn doc(&self) -> u64 {
        match self {
            Job::Cut { doc, .. } | Job::Look { doc, .. } | Job::Split { doc, .. } | Job::Words { doc, .. } | Job::Refine { doc, .. } => *doc,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Job::Cut { .. } => "Removing the background",
            Job::Look { .. } => "Looking at the picture",
            Job::Split { .. } => "Finding the parts",
            Job::Words { .. } => "Searching",
            Job::Refine { .. } => "Refining the edges",
        }
    }

    fn can_wait(&self) -> bool {
        matches!(self, Job::Refine { .. })
    }
}

pub enum News {
    /// What is going on, and the share done if known.
    Busy(Option<(&'static str, Option<f32>)>),
    Cut { doc: u64, id: Id, alpha: Arc<Plane>, out: Arc<Picture>, view: View, thumb: View, found: bool },
    Looked { doc: u64, look: Arc<Look> },
    Split { doc: u64, pieces: Vec<Piece> },
    /// Without being sure there is at most the closest guess.
    Words { doc: u64, text: String, pieces: Vec<Piece>, sure: bool },
    Refined { doc: u64, part: u64, piece: Piece },
    Failed { doc: u64, part: Option<u64>, text: String },
    /// The graphics card could not do it, so the processor did.
    FellBack,
    /// Answer to a pick, with the number it was asked with.
    Picked { ticket: u64, mask: Arc<Mask> },
}

struct Queue {
    jobs: VecDeque<Job>,
    /// Which document the worker is busy with right now.
    current: Option<u64>,
    cancel: bool,
    keep: Keep,
    processor: bool,
    unload: bool,
    quit: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

pub struct Worker {
    q: Shared,
    picks: Picks,
}

impl Worker {
    pub fn start(keep: Keep, processor: bool, tell: impl Fn(News) + Send + Sync + 'static) -> Worker {
        let q: Shared = Arc::new((Mutex::new(Queue { jobs: VecDeque::new(), current: None, cancel: false, keep, processor, unload: false, quit: false }), Condvar::new()));
        let picks: Picks = Default::default();
        let tell = Arc::new(tell);
        let (q2, p2, t2) = (q.clone(), picks.clone(), tell.clone());
        std::thread::Builder::new().name("engine".into()).spawn(move || engine_thread(q2, p2, t2)).expect("a thread");
        Worker { q, picks }
    }

    pub fn push(&self, j: Job) {
        let mut q = self.q.0.lock().unwrap();
        // Whatever the user waits for goes before polishing edges.
        let at = if j.can_wait() { q.jobs.len() } else { q.jobs.iter().position(Job::can_wait).unwrap_or(q.jobs.len()) };
        q.jobs.insert(at, j);
        self.q.1.notify_all();
    }

    /// Forgets waiting work, and stops what is running if it belongs to it.
    pub fn cancel(&self, doc: u64, drop: impl Fn(&Job) -> bool) {
        let mut q = self.q.0.lock().unwrap();
        q.jobs.retain(|j| j.doc() != doc || !drop(j));
        if q.current == Some(doc) {
            q.cancel = true;
        }
    }

    pub fn configure(&self, keep: Keep, processor: bool) {
        let mut q = self.q.0.lock().unwrap();
        (q.keep, q.processor) = (keep, processor);
        self.q.1.notify_all();
    }

    /// Gives the graphics memory back as soon as the current work is done.
    pub fn unload(&self) {
        self.q.0.lock().unwrap().unload = true;
        self.q.1.notify_all();
    }

    /// Asks what lies at some points. Every click gets an answer, of the questions while hovering only the latest.
    pub fn pick(&self, ticket: u64, look: Arc<Look>, p: Pick, click: bool) {
        let mut q = self.picks.0.lock().unwrap();
        if click {
            q.clicks.push_back((ticket, look, p));
        } else {
            q.hover = Some((ticket, look, p));
        }
        self.picks.1.notify_all();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.q.0.lock().unwrap().quit = true;
        self.q.1.notify_all();
    }
}

type Tell = Arc<dyn Fn(News) + Send + Sync>;
type Question = (u64, Arc<Look>, Pick);

#[derive(Default)]
struct Questions {
    clicks: VecDeque<Question>,
    hover: Option<Question>,
}

type Picks = Arc<(Mutex<Questions>, Condvar)>;

fn pick_thread(mut picker: Picker, picks: Picks, tell: Tell) {
    loop {
        let job = {
            let (mut g, _) = picks.1.wait_timeout_while(picks.0.lock().unwrap(), Duration::from_secs(20), |q| q.clicks.is_empty() && q.hover.is_none()).unwrap();
            g.clicks.pop_front().or_else(|| g.hover.take())
        };
        match job {
            Some((ticket, look, p)) => match picker.pick(&look, &p) {
                Ok(m) => tell(News::Picked { ticket, mask: Arc::new(m) }),
                Err(e) => tell(News::Failed { doc: 0, part: None, text: format!("{e:#}") }),
            },
            None => picker.unload_after(Duration::from_secs(120)),
        }
    }
}

fn engine_thread(q: Shared, picks: Picks, tell: Arc<impl Fn(News) + Send + Sync + 'static>) {
    let tell: Tell = tell;
    let mut engine: Option<Engine> = None;
    // Pictures SAM 3 has seen lately. One is enough, because it takes over 100 MB.
    let mut seen3: Option<(u64, Look3)> = None;
    loop {
        let job = {
            let mut g = q.0.lock().unwrap();
            loop {
                if g.quit {
                    return;
                }
                if let Some(j) = g.jobs.pop_front() {
                    (g.current, g.cancel) = (Some(j.doc()), false);
                    break j;
                }
                g.current = None;
                let loaded = engine.as_ref().is_some_and(Engine::loaded);
                if loaded {
                    let left = g.keep.time().saturating_sub(engine.as_ref().expect("checked").idle());
                    if g.unload || left.is_zero() {
                        engine.as_mut().expect("checked").unload();
                        seen3 = None;
                        g.unload = false;
                        continue;
                    }
                    g = q.1.wait_timeout(g, left).unwrap().0;
                } else {
                    g.unload = false;
                    g = q.1.wait(g).unwrap();
                }
            }
        };
        tell(News::Busy(Some((job.label(), None))));
        if engine.is_none() {
            match crate::runtime::start() {
                Ok(env) => {
                    let (p, pk, t) = (Picker::new(env.clone()), picks.clone(), tell.clone());
                    std::thread::Builder::new().name("picker".into()).spawn(move || pick_thread(p, pk, t)).expect("a thread");
                    engine = Some(Engine::new(env));
                }
                Err(e) => {
                    tell(News::Failed { doc: job.doc(), part: None, text: format!("{e:#}") });
                    tell(News::Busy(None));
                    continue;
                }
            }
        }
        let e = engine.as_mut().expect("just started");
        e.processor = q.0.lock().unwrap().processor;
        e.fell_back = false;
        let (doc, part) = (job.doc(), if let Job::Refine { part, .. } = &job { Some(*part) } else { None });
        // A bug in one picture must not take the whole app down.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(e, &mut seen3, job, &q, &tell))).unwrap_or_else(|_| Err(anyhow::anyhow!("something unexpected happened. Details are in errors.log.")));
        if let Err(e) = r {
            tell(News::Failed { doc, part, text: format!("{e:#}") });
        }
        if e.fell_back {
            tell(News::FellBack);
        }
        if q.0.lock().unwrap().jobs.is_empty() {
            tell(News::Busy(None));
        }
    }
}

fn piece(p: &Picture, mask: Arc<Mask>, alpha: &Plane, at: Area, clean: bool) -> Piece {
    let mut out = cut(&p.crop(at), alpha, clean);
    let mut at = at;
    // The area had some room around the part.
    if let Some(v) = out.visible().filter(|v| (v.w, v.h) != (at.w, at.h)) {
        out = out.crop(v);
        at = Area { x: at.x + v.x, y: at.y + v.y, ..v };
    }
    Piece { thumb: thumb(&out), mask, out: Arc::new(out), at }
}

fn pieces(p: &Picture, all: Vec<Mask>) -> Vec<Piece> {
    all.into_par_iter()
        .filter_map(|m| {
            let (a, at) = preview(p, &m).ok()?;
            Some(piece(p, Arc::new(m), &a, at, false))
        })
        .collect()
}

/// A first version of a picked part, until the precise one is ready.
pub fn quick_piece(p: &Picture, m: Arc<Mask>) -> Option<Piece> {
    let (a, at) = preview(p, &m).ok()?;
    Some(piece(p, m, &a, at, false))
}

fn work(e: &mut Engine, seen3: &mut Option<(u64, Look3)>, job: Job, q: &Shared, tell: &Tell) -> anyhow::Result<()> {
    let stopped = || q.0.lock().unwrap().cancel;
    match job {
        Job::Cut { doc, pic, id, clean, alpha } => {
            let alpha = match alpha {
                Some(a) => a,
                None => Arc::new(e.matte(id, &pic)?),
            };
            if stopped() {
                return Ok(());
            }
            let out = cut(&pic, &alpha, clean);
            // Less than a thousandth of the picture is no subject, just noise.
            let found = alpha.v.par_iter().filter(|v| **v > 0.5).count() * 1000 > alpha.v.len();
            tell(News::Cut { doc, id, alpha, view: full_view(&out), thumb: thumb(&out), out: Arc::new(out), found });
        }
        Job::Look { doc, pic } => {
            let look = Arc::new(e.look(&pic)?);
            tell(News::Looked { doc, look });
        }
        Job::Split { doc, pic, look, fine } => {
            let look = match look {
                Some(l) => l,
                None => {
                    let l = Arc::new(e.look(&pic)?);
                    tell(News::Looked { doc, look: l.clone() });
                    l
                }
            };
            let step = |k: f32| {
                tell(News::Busy(Some(("Finding the parts", Some(k)))));
                !stopped()
            };
            if let Some(all) = e.split(&look, &step)? {
                tell(News::Split { doc, pieces: pieces(&pic, arrange(all, fine)) });
            }
        }
        Job::Words { doc, pic, text } => {
            if seen3.as_ref().is_none_or(|s| s.0 != doc) {
                *seen3 = None;
                *seen3 = Some((doc, e.look3(&pic)?));
            }
            let f = e.find(&seen3.as_ref().expect("just filled").1, &text)?;
            tell(News::Words { doc, text, pieces: pieces(&pic, f.all), sure: f.sure });
        }
        Job::Refine { doc, part, pic, mask, id, clean } => {
            let (a, at) = e.refine(id, &pic, &mask)?;
            if !stopped() {
                tell(News::Refined { doc, part, piece: piece(&pic, mask, &a, at, clean) });
            }
        }
    }
    Ok(())
}
