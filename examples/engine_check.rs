//! Runs every model on real pictures and writes the results as files. Models that are missing are downloaded.
//!
//! Usage: engine_check <output folder> <picture> [ben3|lucida|split|fine|click=0.5,0.5|"words=cat;man with hat"|refine|cpu ...]

use background_remover::engine::{Engine, Pick, Picker, preview};
use background_remover::matting::cut;
use background_remover::models::{Id, model};
use background_remover::parts::{Mask, arrange};
use background_remover::picture::Picture;
use background_remover::{runtime, vram};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn install(id: Id) -> anyhow::Result<()> {
    let m = model(id);
    if !m.installed() {
        let t = Instant::now();
        m.download(&Default::default(), |_| {})?;
        println!("{} downloaded, checked and optimized in {:.1} s", m.name, t.elapsed().as_secs_f32());
    }
    Ok(())
}

/// The result on a checkerboard, so that transparency is visible.
fn show(p: &Picture, to: &Path) -> anyhow::Result<()> {
    let p = p.fit(900);
    let mut b = Picture::new(p.w, p.h);
    for (i, c) in b.px.chunks_exact_mut(4).enumerate() {
        let v = if (i as u32 % p.w / 12 + i as u32 / p.w / 12) % 2 == 0 { 90 } else { 130 };
        c.copy_from_slice(&[v, v, v, 255]);
    }
    b.over(&p, (0, 0));
    b.save(to)
}

fn parts(p: &Picture, all: &[Mask], to: &Path) -> anyhow::Result<()> {
    let mut o = p.fit(900);
    let (w, h) = (o.w, o.h);
    for (i, c) in o.px.chunks_exact_mut(4).enumerate() {
        let (x, y) = ((i as u32 % w) as f32 / w as f32, (i as u32 / w) as f32 / h as f32);
        if let Some(k) = all.iter().position(|m| m.contains(x, y)) {
            let h = k as f32 * 2.4;
            for (j, c) in c[..3].iter_mut().enumerate() {
                *c = (*c as f32 * 0.4 + 0.6 * (127.0 + 127.0 * (h + j as f32 * 2.1).sin())) as u8;
            }
        }
    }
    o.save(to)
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, file) = (PathBuf::from(&args[0]), PathBuf::from(&args[1]));
    std::fs::create_dir_all(&out)?;
    let name = file.file_stem().unwrap().to_string_lossy().to_string();
    let p = Picture::load(&file)?;
    println!("{name}: {} x {}", p.w, p.h);
    let t = Instant::now();
    let env = runtime::start()?;
    println!("runtime started in {:.2} s", t.elapsed().as_secs_f32());
    let mut e = Engine::new(env.clone());
    e.processor = args.iter().any(|a| a == "cpu");
    let refine = args.iter().any(|a| a == "refine");
    let save = |e: &mut Engine, all: &[Mask], what: &str| -> anyhow::Result<()> {
        println!("{what}: {} parts, shares {:?}", all.len(), all.iter().map(|m| (m.share() * 1000.0).round() / 10.0).collect::<Vec<_>>());
        parts(&p, all, &out.join(format!("{name}-{what}.png")))?;
        for (i, m) in all.iter().enumerate().take(6) {
            let t = Instant::now();
            let (a, area) = if refine { e.refine(Id::Ben3, &p, m)? } else { preview(&p, m)? };
            let c = cut(&p.crop(area), &a, true);
            println!("   part {i}: {area:?} in {:.2} s", t.elapsed().as_secs_f32());
            show(&c, &out.join(format!("{name}-{what}-{i}.png")))?;
        }
        Ok(())
    };
    for a in &args[2..] {
        let peak = vram::Peak::start();
        let t = Instant::now();
        match a.as_str() {
            "ben3" | "lucida" => {
                let id = if a == "ben3" { Id::Ben3 } else { Id::Lucida };
                install(id)?;
                for round in 0..2 {
                    let t = Instant::now();
                    let m = e.matte(id, &p)?;
                    let took = t.elapsed();
                    let c = cut(&p, &m, true);
                    println!("{a} round {round}: {:.2} s, colours {:.2} s", took.as_secs_f32(), (t.elapsed() - took).as_secs_f32());
                    if round == 1 {
                        show(&c, &out.join(format!("{name}-{a}.png")))?;
                    }
                }
            }
            "split" | "fine" => {
                install(Id::Sam2)?;
                let t = Instant::now();
                let l = e.look(&p)?;
                println!("look {:.2} s", t.elapsed().as_secs_f32());
                let all = e.split(&l, &|_| true)?.unwrap();
                println!("split {:.2} s, {} masks", t.elapsed().as_secs_f32(), all.len());
                save(&mut e, &arrange(all, a == "fine"), a)?;
            }
            _ if a.starts_with("click=") => {
                install(Id::Sam2)?;
                let l = e.look(&p)?;
                let mut k = Picker::new(env.clone());
                let points = a[6..].split(';').map(|p| p.split(',').map(|v| v.parse::<f32>().unwrap()).collect::<Vec<_>>()).map(|v| (v[0], v[1], v.get(2).is_none_or(|k| *k > 0.0))).collect();
                k.pick(&l, &Pick { points, ..Default::default() })?;
                let t = Instant::now();
                let f = Pick { frame: Some([0.02, 0.1, 0.5, 0.98]), ..Default::default() };
                let framed = k.pick(&l, &f)?;
                println!("a click takes {:.3} s", t.elapsed().as_secs_f32());
                let points = a[6..].split(';').map(|p| p.split(',').map(|v| v.parse::<f32>().unwrap()).collect::<Vec<_>>()).map(|v| (v[0], v[1], v.get(2).is_none_or(|k| *k > 0.0))).collect();
                let m = k.pick(&l, &Pick { points, ..Default::default() })?;
                save(&mut e, &[m, framed], "click")?;
            }
            _ if a.starts_with("words=") => {
                install(Id::Sam3)?;
                let t = Instant::now();
                let l = e.look3(&p)?;
                println!("look {:.2} s", t.elapsed().as_secs_f32());
                for w in a[6..].split(';') {
                    let t = Instant::now();
                    let f = e.find(&l, w)?;
                    println!("\"{w}\" {:.2} s, {}, scores {:?}", t.elapsed().as_secs_f32(), if f.sure { "found" } else { "only a guess" }, f.all.iter().map(|m| m.score).collect::<Vec<_>>());
                    save(&mut e, &f.all, &format!("words-{}", w.replace(' ', "-")))?;
                }
            }
            _ => {}
        }
        println!("[{a}] {:.2} s, peak {:.0} MB{}", t.elapsed().as_secs_f32(), peak.finish() as f64 / 1e6, if e.fell_back { ", FELL BACK TO THE PROCESSOR" } else { "" });
    }
    e.unload();
    println!("after unloading {:.0} MB", vram::current() as f64 / 1e6);
    Ok(())
}
