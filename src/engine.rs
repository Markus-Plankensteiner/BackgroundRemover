//! Runs the models. Only one large model holds graphics memory at a time.

use crate::matting;
use crate::models::{Id, model};
use crate::parts::{self, Mask};
use crate::picture::{Area, Picture, Plane};
use crate::words::{LENGTH, Words, describe};
use anyhow::{Context, Result, anyhow, bail};
use ort::environment::Environment;
use ort::ep;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::{DynValue, Tensor};
use rayon::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Net {
    Cutter(Id),
    Look,
    Pick,
    Look3,
    Words3,
    Find3,
}

impl Net {
    fn file(self) -> PathBuf {
        match self {
            Net::Cutter(id) => model(id).file("model.onnx"),
            Net::Look => model(Id::Sam2).file("encoder.onnx"),
            Net::Pick => model(Id::Sam2).file("decoder.onnx"),
            Net::Look3 => model(Id::Sam3).file("vision.onnx"),
            Net::Words3 => model(Id::Sam3).file("text.onnx"),
            Net::Find3 => model(Id::Sam3).file("detector.onnx"),
        }
    }

    /// May two nets stay loaded side by side?
    fn goes_with(self, o: Net) -> bool {
        self == o || matches!((self, o), (Net::Words3 | Net::Find3, Net::Words3 | Net::Find3))
    }
}

/// What SAM 2.1 saw in a picture. Finding things in it afterwards is quick.
pub struct Look([DynValue; 3]);
/// The same for SAM 3.
pub struct Look3([DynValue; 3]);

/// Which things to look for. Positions run from 0 to 1.
#[derive(Clone, Debug, Default)]
pub struct Pick {
    /// Position and whether it belongs to the thing.
    pub points: Vec<(f32, f32, bool)>,
    /// Left, top, right, bottom.
    pub frame: Option<[f32; 4]>,
    /// Adds what is found to this mask (true) or takes it away from it.
    pub change: Option<(Arc<Mask>, bool)>,
}

/// Answer to a search by words.
pub struct Found {
    pub all: Vec<Mask>,
    /// If not, there is at most the closest guess.
    pub sure: bool,
}

/// What SAM 3 suggests for some words, best first.
struct Search {
    /// How likely the picture contains anything like it.
    there: f32,
    all: Vec<Mask>,
}

impl Search {
    fn certain(&self) -> Vec<Mask> {
        parts::distinct(self.all.iter().filter(|m| m.score * self.there > 0.5).cloned().collect(), 0.7)
    }
}

/// How well a thing has to fit a description, 0 to 1.
const FITS: f32 = 0.4;
/// How much of something has to be next to its owner. The handle of an axe is enough.
const TOUCH: f32 = 0.02;

const RGB_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const RGB_SPREAD: [f32; 3] = [0.229, 0.224, 0.225];
/// Points handled together while splitting. More would be hardly faster but need more memory.
const ROWS: usize = 32;
/// Points per side of the grid that is laid over the picture for splitting.
const SPLIT_GRID: usize = 32;

fn open(env: &Environment, net: Net, gpu: bool) -> ort::Result<Session> {
    let mut b = Session::builder(env)?
        .with_optimization_level(GraphOptimizationLevel::All)?
        // DirectML requires these two.
        .with_memory_pattern(false)?
        .with_parallel_execution(false)?;
    if gpu {
        b = b
            // Joining steps would need up to a gigabyte more.
            .with_config_entry("ep.dml.disable_graph_fusion", "1")?
            .with_execution_providers([ep::DirectML::default().with_performance_preference(ep::directml::PerformancePreference::HighPerformance).build().error_on_failure()])?;
    } else {
        // Half of the processor stays free for other programs.
        b = b.with_intra_threads(std::thread::available_parallelism().map_or(4, |n| n.get().div_ceil(2)))?;
    }
    b.commit_from_file(net.file())
}

/// Colours as the models expect them: one plane per colour, stretched to a square.
fn input(p: &Picture, side: u32, mean: [f32; 3], spread: [f32; 3]) -> Vec<f32> {
    let p = p.scale(side, side);
    let n = (side * side) as usize;
    let mut v = vec![0.0f32; 3 * n];
    v.par_chunks_exact_mut(n).enumerate().for_each(|(c, o)| {
        for (o, px) in o.iter_mut().zip(p.px.chunks_exact(4)) {
            *o = (px[c] as f32 / 255.0 - mean[c]) / spread[c];
        }
    });
    v
}

fn square(v: Vec<f32>, side: i64) -> ort::Result<Tensor<f32>> {
    Tensor::from_array((vec![1, 3, side, side], v))
}

/// The models know no transparency.
fn opaque(p: &Picture) -> std::borrow::Cow<'_, Picture> {
    if p.has_transparency() { std::borrow::Cow::Owned(p.on([255; 3])) } else { std::borrow::Cow::Borrowed(p) }
}

/// Numbers of 16 bits can overflow on some graphics cards. That must count as a failure, not as an empty picture.
fn valid(v: &[f32]) -> ort::Result<&[f32]> {
    if v.par_iter().all(|v| v.is_finite()) { Ok(v) } else { Err(ort::Error::new("the result contains invalid numbers")) }
}

/// Runs SAM 2.1's second half. All picks need the same number of points. Returns three suggestions with a score each.
fn decode(s: &mut Session, look: &Look, picks: &[Pick]) -> ort::Result<Vec<[(f32, Vec<f32>); 3]>> {
    let (rows, points) = (picks.len(), picks[0].points.len());
    // A frame alone still needs one point. The label -1 marks it as empty.
    let slots = points.max(1);
    let mut at = Vec::with_capacity(rows * slots * 2);
    let mut label = Vec::with_capacity(rows * slots);
    for p in picks {
        if points == 0 {
            at.extend([0.0f32, 0.0]);
            label.push(-1i64);
        }
        for (x, y, on) in &p.points {
            at.extend([x * 1024.0, y * 1024.0]);
            label.push(*on as i64);
        }
    }
    let frames: Vec<f32> = picks.iter().filter_map(|p| p.frame).flatten().map(|v| v * 1024.0).collect();
    let per_row = (frames.len() / 4 / rows) as i64;
    let boxes = if per_row == 0 { Tensor::<f32>::new(s.allocator(), [rows as i64, 0, 4])? } else { Tensor::from_array((vec![rows as i64, per_row, 4], frames))? };
    let out = s.run(ort::inputs![
        "input_points" => Tensor::from_array((vec![rows as i64, 1, slots as i64, 2], at))?,
        "input_labels" => Tensor::from_array((vec![rows as i64, 1, slots as i64], label))?,
        "input_boxes" => boxes,
        "image_embeddings.0" => &look.0[0],
        "image_embeddings.1" => &look.0[1],
        "image_embeddings.2" => &look.0[2],
    ])?;
    let scores = valid(out["iou_scores"].try_extract_tensor::<f32>()?.1)?;
    let (_, masks) = out["pred_masks"].try_extract_tensor::<f32>()?;
    let n = 256 * 256;
    Ok((0..rows).map(|r| std::array::from_fn(|k| (scores[r * 3 + k], masks[(r * 3 + k) * n..(r * 3 + k + 1) * n].to_vec()))).collect())
}

pub struct Engine {
    env: Environment,
    open: Vec<(Net, bool, Session)>,
    used: Instant,
    words: Option<Words>,
    /// The user wants the processor instead of the graphics card.
    pub processor: bool,
    /// The graphics card failed during the last call, so the processor did the work.
    pub fell_back: bool,
}

impl Engine {
    pub fn new(env: Environment) -> Engine {
        Engine { env, open: vec![], used: Instant::now(), words: None, processor: false, fell_back: false }
    }

    /// Gives all graphics memory back.
    pub fn unload(&mut self) {
        self.open.clear();
        self.words = None;
    }

    pub fn loaded(&self) -> bool {
        !self.open.is_empty()
    }

    pub fn idle(&self) -> Duration {
        self.used.elapsed()
    }

    fn attempt<T>(&mut self, net: Net, gpu: bool, f: &mut dyn FnMut(&mut Session) -> ort::Result<T>) -> ort::Result<T> {
        self.open.retain(|(n, g, _)| n.goes_with(net) && *g == gpu);
        if !self.open.iter().any(|o| o.0 == net) {
            let s = open(&self.env, net, gpu)?;
            self.open.push((net, gpu, s));
        }
        let s = &mut self.open.iter_mut().find(|o| o.0 == net).expect("just opened").2;
        let r = f(s);
        self.used = Instant::now();
        r
    }

    fn run<T>(&mut self, net: Net, mut f: impl FnMut(&mut Session) -> ort::Result<T>) -> Result<T> {
        if !net.file().exists() {
            bail!("the model is not installed");
        }
        if !self.processor {
            // Another program may just have taken the memory or restarted the driver, so try twice.
            for _ in 0..2 {
                match self.attempt(net, true, &mut f) {
                    Ok(v) => return Ok(v),
                    Err(e) => {
                        eprintln!("graphics card: {e}");
                        self.open.clear();
                    }
                }
            }
            self.fell_back = true;
        }
        self.attempt(net, false, &mut f).map_err(|e| anyhow!("the model failed: {e}"))
    }

    /// How much of every pixel belongs to the foreground. The result has the size of the picture.
    pub fn matte(&mut self, id: Id, p: &Picture) -> Result<Plane> {
        let name = if id == Id::Lucida { "image" } else { "input" };
        let x = square(input(&opaque(p), 1024, RGB_MEAN, RGB_SPREAD), 1024).map_err(|e| anyhow!("{e}"))?;
        let v = self.run(Net::Cutter(id), |s| {
            let out = s.run(ort::inputs![name => &x])?;
            Ok(valid(out["alpha"].try_extract_tensor::<f32>()?.1)?.to_vec())
        })?;
        let mut a = Plane::from_values(1024, 1024, v).scale(p.w, p.h);
        a.v.par_iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0));
        Ok(a)
    }

    /// Lets SAM 2.1 look at a picture.
    pub fn look(&mut self, p: &Picture) -> Result<Look> {
        let x = square(input(&opaque(p), 1024, RGB_MEAN, RGB_SPREAD), 1024).map_err(|e| anyhow!("{e}"))?;
        self.run(Net::Look, |s| {
            let mut out = s.run(ort::inputs!["pixel_values" => &x])?;
            valid(out["image_embeddings.2"].try_extract_tensor::<f32>()?.1)?;
            Ok(Look([0, 1, 2].map(|i| out.remove(format!("image_embeddings.{i}")).expect("known output"))))
        })
    }

    /// Finds everything in the picture. `step` gets the share done and says whether to go on.
    pub fn split(&mut self, look: &Look, step: &dyn Fn(f32) -> bool) -> Result<Option<Vec<Mask>>> {
        let at = |i: usize| (i as f32 + 0.5) / SPLIT_GRID as f32;
        let picks: Vec<Pick> = (0..SPLIT_GRID * SPLIT_GRID).map(|i| Pick { points: vec![(at(i % SPLIT_GRID), at(i / SPLIT_GRID), true)], ..Default::default() }).collect();
        let mut found = vec![];
        for (i, rows) in picks.chunks(ROWS).enumerate() {
            if !step((i * ROWS) as f32 / picks.len() as f32) {
                return Ok(None);
            }
            let all = self.run(Net::Pick, |s| decode(s, look, rows))?;
            let good: Vec<Mask> = all
                .into_par_iter()
                .flat_map_iter(|r| r.into_iter())
                .filter(|(score, v)| *score > 0.8 && parts::steadiness(v) > 0.9)
                .map(|(score, v)| Mask::new(256, v, score))
                .filter(|m| m.share() > 0.0008)
                .collect();
            found.extend(good);
            // Neighbouring points find the same things. Dropping those early keeps the list short.
            found = parts::distinct(found, 0.85);
        }
        Ok(Some(found))
    }

    /// Lets SAM 3 look at a picture.
    pub fn look3(&mut self, p: &Picture) -> Result<Look3> {
        let x = square(input(&opaque(p), 1008, [0.5; 3], [0.5; 3]), 1008).map_err(|e| anyhow!("{e}"))?;
        self.run(Net::Look3, |s| {
            let mut out = s.run(ort::inputs!["pixel_values" => &x])?;
            valid(out["features_72"].try_extract_tensor::<f32>()?.1)?;
            Ok(Look3(["features_288", "features_144", "features_72"].map(|n| out.remove(n).expect("known output"))))
        })
    }

    /// Asks SAM 3 for one name or description.
    fn search(&mut self, look: &Look3, text: &str) -> Result<Search> {
        if self.words.is_none() {
            self.words = Some(Words::load(&model(Id::Sam3).file("tokenizer.json"))?);
        }
        let (ids, used) = self.words.as_ref().expect("just loaded").encode(text);
        let row = |v: &[i64]| Tensor::from_array((vec![1i64, LENGTH as i64], v.to_vec()));
        let meaning = self.run(Net::Words3, |s| {
            let mut out = s.run(ort::inputs!["input_ids" => row(&ids)?, "attention_mask" => row(&used)?])?;
            Ok(out.remove("text_features").expect("known output"))
        })?;
        let (there, found) = self.run(Net::Find3, |s| {
            let out = s.run(ort::inputs![
                "features_288" => &look.0[0],
                "features_144" => &look.0[1],
                "features_72" => &look.0[2],
                "text_features" => &meaning,
                "text_mask" => row(&used)?,
            ])?;
            let sure = |v: f32| 1.0 / (1.0 + (-v).exp());
            let there = sure(valid(out["presence_logits"].try_extract_tensor::<f32>()?.1)?[0]);
            let all = out["pred_masks"].try_extract_tensor::<f32>()?.1;
            let n = 288 * 288;
            let scores = valid(out["pred_logits"].try_extract_tensor::<f32>()?.1)?;
            let good: Vec<(f32, Vec<f32>)> = scores.iter().map(|v| sure(*v)).enumerate().filter(|(_, v)| *v > 0.2).map(|(i, v)| (v, all[i * n..(i + 1) * n].to_vec())).collect();
            Ok((there, good))
        })?;
        let mut all: Vec<Mask> = found.into_par_iter().map(|(v, m)| Mask::new(288, m, v).tidy()).filter(|m| m.share() > 0.0).collect();
        all.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(Search { there, all })
    }

    /// Finds everything that matches a name or a description.
    ///
    /// SAM 3 says how well each thing fits, and also whether the picture contains anything like it at all. It denies the
    /// latter for most descriptions, even though the right thing gets the best score. So the plain name decides what is
    /// there, and the whole description only which of those things is meant.
    pub fn find(&mut self, look: &Look3, text: &str) -> Result<Found> {
        let d = describe(text);
        let whole = self.search(look, text)?;
        let direct = whole.certain();
        let top = |all: &[Mask]| all.first().map_or(0.0, |m| m.score);
        if d.several.len() > 1 {
            let mut each = vec![];
            for thing in &d.several {
                let s = self.search(look, thing)?;
                each.push((top(&s.all) * s.there, s.certain()));
            }
            // "man and woman" are two things, "black and white cat" is one.
            if each.iter().all(|e| !e.1.is_empty() && e.0 > top(&direct) * whole.there) {
                return Ok(Found { all: parts::distinct(each.into_iter().flat_map(|e| e.1).collect(), 0.7), sure: true });
            }
        }
        if !d.detailed && !direct.is_empty() {
            return Ok(Found { all: direct, sure: true });
        }
        let mut guess = whole.all.first().filter(|m| m.score > 0.5).cloned();
        for thing in &d.things {
            let known = self.search(look, thing)?.certain();
            if known.is_empty() {
                continue;
            }
            let mut fit: Vec<f32> = known.iter().map(|k| whole.all.iter().map(|w| w.score * w.likeness(k)).fold(0.0, f32::max)).collect();
            // Whatever it wears or holds belongs to the thing it touches most.
            let mut extras: Vec<(usize, Mask)> = vec![];
            for e in &d.extras {
                // Whoever describes it that way knows that it is there, so the score alone counts.
                let seen: Vec<Mask> = self.search(look, e)?.all.into_iter().filter(|m| m.score > 0.5).collect();
                let owner = |m: &Mask| {
                    let near = known.par_iter().map(|k| if m.share() < k.share() * 1.5 { m.close_to(k) } else { 0.0 }).collect::<Vec<_>>();
                    (0..known.len()).max_by(|a, b| near[*a].total_cmp(&near[*b])).filter(|i| near[*i] > TOUCH)
                };
                let owned: Vec<(usize, Mask)> = seen.into_iter().filter_map(|m| Some((owner(&m)?, m))).collect();
                let many = e.ends_with('s') && !e.ends_with("ss");
                for (i, f) in fit.iter_mut().enumerate() {
                    let mut own = owned.iter().filter(|o| o.0 == i);
                    // The best one comes first. "axe" means only that one, "guns" all that are about as certain.
                    if let Some(first) = own.next() {
                        *f += first.1.score / d.extras.len() as f32;
                        extras.push(first.clone());
                        extras.extend(own.filter(|o| many && o.1.score > first.1.score * 0.8).cloned());
                    }
                }
            }
            let best = fit.iter().copied().fold(0.0, f32::max);
            let with_extras = |i: usize| {
                let own = extras.iter().filter(|e| e.0 == i).map(|e| &e.1);
                Mask::joined(&std::iter::once(&known[i]).chain(own).collect::<Vec<_>>()).expect("at least one")
            };
            // A man with a dog needs a dog. And if only the short name was found, this may be a car, but not a red one.
            let right = if !d.detailed { whole.there > 0.3 } else { d.extras.is_empty() || !extras.is_empty() || whole.there > 0.5 };
            if best >= FITS && right {
                return Ok(Found { all: (0..known.len()).filter(|i| fit[*i] >= FITS.max(best * 0.75)).map(with_extras).collect(), sure: true });
            }
            guess = (0..known.len()).max_by(|a, b| fit[*a].total_cmp(&fit[*b])).filter(|i| fit[*i] > 0.2).map(with_extras).or(guess);
            break;
        }
        if !direct.is_empty() {
            return Ok(Found { all: direct, sure: true });
        }
        Ok(Found { all: guess.into_iter().collect(), sure: false })
    }

    /// Cuts a selected thing out with precise borders. Returns the opacity and where it lies in the picture.
    pub fn refine(&mut self, id: Id, p: &Picture, m: &Mask) -> Result<(Plane, Area)> {
        let b = m.bounds(p.w, p.h).context("nothing is selected")?;
        let area = b.grow((b.w.max(b.h) / 10).max(12), p.w, p.h);
        let crop = p.crop(area);
        let fine = self.matte(id, &crop)?;
        Ok((matting::join(&crop, &rough(m, p, area), &fine, border(p)), area))
    }
}

/// How far the border of a mask may be off, in pixels of the picture.
fn border(p: &Picture) -> usize {
    ((p.w.max(p.h) as f32 / 256.0 * 1.5).ceil() as usize).max(2)
}

/// The mask in the size of an area of the picture, 0 to 1.
fn rough(m: &Mask, p: &Picture, a: Area) -> Plane {
    let (w, h) = (p.w as f64, p.h as f64);
    let mut o = m.values.scale_part([a.x as f64 / w, a.y as f64 / h, a.w as f64 / w, a.h as f64 / h], a.w, a.h);
    o.v.par_iter_mut().for_each(|v| *v = 1.0 / (1.0 + (-*v * 1.5).exp()));
    o
}

/// The same without the background model: quick, for the first impression.
pub fn preview(p: &Picture, m: &Mask) -> Result<(Plane, Area)> {
    let b = m.bounds(p.w, p.h).context("nothing is selected")?;
    let area = b.grow(border(p) as u32 * 2, p.w, p.h);
    let crop = p.crop(area);
    let e = matting::follow_edges(&crop, &rough(m, p, area), border(p));
    Ok((Plane { v: e.v.iter().map(|v| matting::ramp(*v, 0.25, 0.75)).collect(), ..e }, area))
}

/// Answers clicks. Runs on the processor, so it needs no graphics memory and never waits for the engine.
pub struct Picker {
    env: Environment,
    s: Option<Session>,
    used: Instant,
}

impl Picker {
    pub fn new(env: Environment) -> Picker {
        Picker { env, s: None, used: Instant::now() }
    }

    pub fn pick(&mut self, look: &Look, p: &Pick) -> Result<Mask> {
        if p.points.is_empty() && p.frame.is_none() {
            bail!("nothing to look for");
        }
        let env = &self.env;
        let mut go = || -> ort::Result<_> {
            if self.s.is_none() {
                self.s = Some(open(env, Net::Pick, false)?);
            }
            decode(self.s.as_mut().expect("just opened"), look, std::slice::from_ref(p))
        };
        let r = go().map_err(|e| anyhow!("the model failed: {e}"))?.remove(0);
        self.used = Instant::now();
        // Of a hat, a head and a whole person, SAM usually scores the one best that is meant.
        let mut all: Vec<Mask> = r.into_iter().map(|(score, v)| Mask::new(256, v, score).tidy()).collect();
        all.sort_by(|a, b| b.score.total_cmp(&a.score));
        match &p.change {
            None => Ok(all.swap_remove(0)),
            Some((m, true)) => Ok(Mask::joined(&[&**m, &all[0]]).expect("two masks")),
            Some((m, false)) => {
                // Here the whole person cannot be meant, because nothing would be left.
                let less = all.iter().find(|a| m.inside(a) < 0.7).context("There is nothing separate at this spot that could be taken away")?;
                Ok(m.cut_off(less))
            }
        }
    }

    pub fn unload_after(&mut self, t: Duration) {
        if self.used.elapsed() > t {
            self.s = None;
        }
    }
}
