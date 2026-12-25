//! Soft edges: smoothing masks along the picture's real edges, joining a rough mask with a fine one, and taking
//! the old background's colour out of half transparent pixels.

use crate::picture::{Picture, Plane};
use rayon::prelude::*;

/// Average over a square of `2 r + 1` pixels around every pixel. Outside the picture nothing is counted.
pub fn blur(p: &Plane, r: usize) -> Plane {
    let (w, h) = (p.w as usize, p.h as usize);
    if r == 0 || w == 0 || h == 0 {
        return p.clone();
    }
    let mut rows = vec![0.0f32; w * h];
    rows.par_chunks_exact_mut(w).zip(p.v.par_chunks_exact(w)).for_each(|(o, i)| {
        // Double precision, because the running sum would drift otherwise.
        let mut sum: f64 = i[..r.min(w)].iter().map(|v| *v as f64).sum();
        for x in 0..w {
            if x + r < w {
                sum += i[x + r] as f64;
            }
            if x > r {
                sum -= i[x - r - 1] as f64;
            }
            o[x] = (sum / ((x + r).min(w - 1) - x.saturating_sub(r) + 1) as f64) as f32;
        }
    });
    // Columns in strips, so that every strip stays in the processor's cache.
    let strip = 64;
    let strips: Vec<Vec<f32>> = (0..w.div_ceil(strip))
        .into_par_iter()
        .map(|s| {
            let (x0, n) = (s * strip, strip.min(w - s * strip));
            let mut sum = vec![0.0f64; n];
            let mut o = vec![0.0f32; n * h];
            for y in 0..r.min(h) {
                for x in 0..n {
                    sum[x] += rows[y * w + x0 + x] as f64;
                }
            }
            for y in 0..h {
                let k = 1.0 / ((y + r).min(h - 1) - y.saturating_sub(r) + 1) as f64;
                for x in 0..n {
                    if y + r < h {
                        sum[x] += rows[(y + r) * w + x0 + x] as f64;
                    }
                    if y > r {
                        sum[x] -= rows[(y - r - 1) * w + x0 + x] as f64;
                    }
                    o[y * n + x] = (sum[x] * k) as f32;
                }
            }
            o
        })
        .collect();
    let mut out = Plane::new(p.w, p.h);
    out.v.par_chunks_exact_mut(w).enumerate().for_each(|(y, row)| {
        for (s, part) in strips.iter().enumerate() {
            let (x0, n) = (s * strip, strip.min(w - s * strip));
            row[x0..x0 + n].copy_from_slice(&part[y * n..(y + 1) * n]);
        }
    });
    out
}

fn each2(a: &Plane, b: &Plane, f: impl Fn(f32, f32) -> f32 + Sync) -> Plane {
    Plane { w: a.w, h: a.h, v: a.v.par_iter().zip(&b.v).map(|(a, b)| f(*a, *b)).collect() }
}

fn grey(p: &Picture) -> Plane {
    let v = p.px.par_chunks_exact(4).map(|c| (c[0] as f32 * 0.3 + c[1] as f32 * 0.59 + c[2] as f32 * 0.11) / 255.0).collect();
    Plane { w: p.w, h: p.h, v }
}

/// Moves the border of a rough mask onto the edges of the picture (a guided filter).
pub fn follow_edges(p: &Picture, mask: &Plane, r: usize) -> Plane {
    let g = grey(p);
    let (mg, mm) = (blur(&g, r), blur(mask, r));
    let gg = blur(&each2(&g, &g, |a, b| a * b), r);
    let gm = blur(&each2(&g, mask, |a, b| a * b), r);
    let var = each2(&gg, &mg, |a, b| (a - b * b).max(0.0));
    let cov = Plane { w: g.w, h: g.h, v: (0..g.v.len()).into_par_iter().map(|i| gm.v[i] - mg.v[i] * mm.v[i]).collect() };
    let a = each2(&cov, &var, |c, v| c / (v + 0.0004));
    let b = Plane { w: g.w, h: g.h, v: (0..g.v.len()).into_par_iter().map(|i| mm.v[i] - a.v[i] * mg.v[i]).collect() };
    let (a, b) = (blur(&a, r), blur(&b, r));
    Plane { w: g.w, h: g.h, v: (0..g.v.len()).into_par_iter().map(|i| (a.v[i] * g.v[i] + b.v[i]).clamp(0.0, 1.0)).collect() }
}

pub fn ramp(v: f32, from: f32, to: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Finds other things next to the selected one that the background model also takes for foreground, 0 to 1.
///
/// Hair is thin, and fur fades out close to the object. Something thick that goes on beyond `reach`, or that is not
/// connected with the object at all, belongs to somebody else.
fn strangers(mask: &Plane, fine: &Plane, reach: &Plane, r: usize) -> Plane {
    // A coarse grid is enough and quick. `r` is about four cells long.
    let cell = (r / 4).max(1) as u32;
    let k = r.div_ceil(cell as usize);
    let (w, h) = (mask.w.div_ceil(cell), mask.h.div_ceil(cell));
    let (m, f, far) = (mask.scale(w, h), fine.scale(w, h), reach.scale(w, h));
    let n = (w * h) as usize;
    let plane = |on: &dyn Fn(usize) -> bool| Plane { w, h, v: (0..n).map(|i| on(i) as u8 as f32).collect() };
    let outside = |i: usize| m.v[i] < 0.5;
    // Leaves only what is thicker than the error that the mask's border may have.
    let half = (k * 5 / 8).max(1);
    let core = blur(&plane(&|i| outside(i) && f.v[i] > 0.5), half);
    let thick = blur(&plane(&|i| core.v[i] > 0.999), half);
    let thick = |i: usize| thick.v[i] > 1e-4 && outside(i) && f.v[i] > 0.5;
    let spread = |from: Vec<usize>, steps: usize, through: &dyn Fn(usize) -> bool| -> Vec<bool> {
        let mut seen = vec![false; n];
        from.iter().for_each(|i| seen[*i] = true);
        let mut edge = from;
        for _ in 0..steps {
            let mut next = vec![];
            for i in edge {
                let (x, y) = (i % w as usize, i / w as usize);
                for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w as usize, i + 1), (y > 0, i.wrapping_sub(w as usize)), (y + 1 < h as usize, i + w as usize)] {
                    if ok && !seen[j] && through(j) {
                        seen[j] = true;
                        next.push(j);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            edge = next;
        }
        seen
    };
    // The strip that `reach` covers is about three times `r` wide.
    let beyond = spread((0..n).filter(|i| thick(*i) && far.v[*i] < 0.005).collect(), k * 5, &thick);
    let own = spread((0..n).filter(|i| !outside(*i)).collect(), usize::MAX, &|i| f.v[i] > 0.3);
    let found: Vec<usize> = (0..n).filter(|i| beyond[*i] || thick(*i) && !own[*i]).collect();
    if found.is_empty() {
        return Plane::new(mask.w, mask.h);
    }
    // Their soft edges go with them, and so do thin pieces that only hang together with them, such as a blade in a hand.
    let soft = spread(found.clone(), k * 2, &|i| outside(i) && f.v[i] > 0.03);
    let thin = spread(found, k * 4, &|i| outside(i) && f.v[i] > 0.03 && !own[i]);
    let near = blur(&plane(&|i| soft[i] || thin[i]), k / 2);
    Plane { w, h, v: near.v.iter().map(|v| ramp(*v, 0.0, 0.5)).collect() }.scale(mask.w, mask.h)
}

/// Joins what is selected (`mask`, reliable about which object, but with coarse borders) with what the background
/// model says (`fine`, precise borders, but it knows nothing about the selection).
///
/// `r` is how far the mask's border may be off, in pixels.
pub fn join(p: &Picture, mask: &Plane, fine: &Plane, r: usize) -> Plane {
    let r = r.max(1);
    let near = blur(mask, r);
    let far = blur(&blur(mask, 2 * r), r);
    let edges = follow_edges(p, mask, r);
    // What the background model thinks of the object's inside and of what lies around it, looked at close by.
    let share = |inside: bool| {
        let w = each2(mask, mask, |m, _| if inside == (m > 0.5) { 1.0 } else { 0.0 });
        let reach = 3 * r;
        let (s, n) = (blur(&each2(&w, fine, |w, f| w * f), reach), blur(&w, reach));
        each2(&s, &n, |s, n| if n > 1e-4 { s / n } else { -1.0 })
    };
    let (inner, outer) = (share(true), share(false));
    let others = strangers(mask, fine, &far, r);
    let v = (0..mask.v.len())
        .into_par_iter()
        .map(|i| {
            // The models agree here if the object counts as foreground and its surroundings do not.
            let trust = ramp(inner.v[i], 0.55, 0.85) * (1.0 - ramp(outer.v[i], 0.3, 0.6)) * (1.0 - others.v[i].clamp(0.0, 1.0));
            // Fine hair may reach out further than the coarse mask does.
            let reach = ramp(far.v[i], 0.0, 0.08);
            // Firmly inside the selection nothing gets lost, unless the fine model sees glass or a gap there.
            let fine_v = fine.v[i] * reach;
            // Without agreement the picture's own edges decide, sharpened, because the filter leaves them soft.
            let own = ramp(edges.v[i], 0.25, 0.75) * ramp(near.v[i], 0.0, 0.25);
            trust * fine_v + (1.0 - trust) * own
        })
        .collect();
    Plane { w: mask.w, h: mask.h, v }
}

/// Estimates the object's own colours in half transparent pixels, so that no trace of the old background
/// stays in hair or glass. After "Fast Multi-Level Foreground Estimation" (Germer et al., 2020).
pub fn clean_colours(p: &Picture, alpha: &Plane) -> Picture {
    let (w, h) = (p.w as usize, p.h as usize);
    let n = w * h;
    if !alpha.v.par_iter().any(|a| *a > 0.004 && *a < 0.996) {
        return p.clone();
    }
    let img: Vec<[f32; 3]> = p.px.par_chunks_exact(4).map(|c| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]).collect();
    let mean = |fg: bool| {
        let (s, k) = img
            .par_iter()
            .zip(&alpha.v)
            .filter(|(_, a)| if fg { **a > 0.9 } else { **a < 0.1 })
            .fold(|| ([0f64; 3], 0f64), |(mut s, k), (c, _)| {
                for i in 0..3 {
                    s[i] += c[i] as f64;
                }
                (s, k + 1.0)
            })
            .reduce(|| ([0.0; 3], 0.0), |a, b| ([a.0[0] + b.0[0], a.0[1] + b.0[1], a.0[2] + b.0[2]], a.1 + b.1));
        if k > 0.0 { s.map(|v| (v / k) as f32) } else { [0.5; 3] }
    };
    let levels = (w.max(h) as f32).log2().ceil().max(1.0) as u32;
    let (mut fw, mut fh) = (1usize, 1usize);
    let (mut f, mut b) = (vec![mean(true)], vec![mean(false)]);
    for level in 0..=levels {
        let t = level as f32 / levels as f32;
        let (lw, lh) = (((w as f32).powf(t).round() as usize).clamp(1, w), ((h as f32).powf(t).round() as usize).clamp(1, h));
        let full = (lw, lh) == (w, h);
        let pick = |x: usize, lx: usize, x_all: usize| (x * x_all / lx).min(x_all - 1);
        let (small_i, small_a);
        let (li, la): (&[[f32; 3]], &[f32]) = if full {
            (&img, &alpha.v)
        } else {
            small_i = (0..lw * lh).map(|k| img[pick(k / lw, lh, h) * w + pick(k % lw, lw, w)]).collect::<Vec<_>>();
            small_a = (0..lw * lh).map(|k| alpha.v[pick(k / lw, lh, h) * w + pick(k % lw, lw, w)]).collect::<Vec<_>>();
            (&small_i, &small_a)
        };
        let enlarge = |v: &Vec<[f32; 3]>| -> Vec<[f32; 3]> { (0..lw * lh).into_par_iter().map(|k| v[pick(k / lw, lh, fh) * fw + pick(k % lw, lw, fw)]).collect() };
        (f, b) = (enlarge(&f), enlarge(&b));
        (fw, fh) = (lw, lh);
        for _ in 0..if lw <= 32 && lh <= 32 { 10 } else { 2 } {
            let step = |k: usize| -> ([f32; 3], [f32; 3]) {
                let (x, y) = (k % lw, k / lw);
                let a0 = la[k];
                if full && (a0 >= 0.996 || a0 <= 0.0) {
                    // Nothing to estimate: this is the object itself, or it stays invisible.
                    return if a0 >= 0.996 { (li[k], b[k]) } else { (f[k], li[k]) };
                }
                let (mut a00, mut a11) = (a0 * a0 + 1e-6, (1.0 - a0) * (1.0 - a0) + 1e-6);
                let a01 = a0 * (1.0 - a0);
                let (mut fb, mut bb) = ([0f32; 3], [0f32; 3]);
                for c in 0..3 {
                    fb[c] = a0 * li[k][c];
                    bb[c] = (1.0 - a0) * li[k][c];
                }
                for j in [if x > 0 { k - 1 } else { k }, if x + 1 < lw { k + 1 } else { k }, if y > 0 { k - lw } else { k }, if y + 1 < lh { k + lw } else { k }] {
                    // Colours change slowly, except where the opacity changes.
                    let d = 1e-5 + (a0 - la[j]).abs();
                    a00 += d;
                    a11 += d;
                    for c in 0..3 {
                        fb[c] += d * f[j][c];
                        bb[c] += d * b[j][c];
                    }
                }
                let det = 1.0 / (a00 * a11 - a01 * a01);
                let mut o = ([0f32; 3], [0f32; 3]);
                for c in 0..3 {
                    o.0[c] = ((a11 * fb[c] - a01 * bb[c]) * det).clamp(0.0, 1.0);
                    o.1[c] = ((a00 * bb[c] - a01 * fb[c]) * det).clamp(0.0, 1.0);
                }
                o
            };
            (f, b) = (0..lw * lh).into_par_iter().map(step).unzip();
        }
    }
    let mut o = p.clone();
    debug_assert_eq!(f.len(), n);
    o.px.par_chunks_exact_mut(4).enumerate().for_each(|(i, c)| {
        if alpha.v[i] < 0.996 {
            for k in 0..3 {
                c[k] = (f[i][k] * 255.0 + 0.5) as u8;
            }
        }
    });
    o
}

/// Cuts the picture out. Transparency the picture already had stays.
pub fn cut(p: &Picture, alpha: &Plane, clean: bool) -> Picture {
    let mut o = if clean { clean_colours(p, alpha) } else { p.clone() };
    o.px.par_chunks_exact_mut(4).zip(&alpha.v).for_each(|(c, a)| {
        // Remains of a percent or less are noise and would only make the file larger.
        let a = ((a - 0.01) / 0.98).clamp(0.0, 1.0);
        c[3] = (c[3] as f32 * a + 0.5) as u8;
        if c[3] == 0 {
            c.fill(0);
        }
    });
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_matches_a_plain_average() {
        let (w, h) = (90usize, 37usize);
        let p = Plane::from_values(w as u32, h as u32, (0..w * h).map(|i| ((i * 7919) % 101) as f32 / 100.0).collect());
        for r in [1usize, 5, 40, 200] {
            let b = blur(&p, r);
            for (x, y) in [(0, 0), (89, 36), (44, 18), (64, 3), (63, 36)] {
                let (mut s, mut n) = (0.0f64, 0.0);
                for yy in y.max(r) - r..=(y + r).min(h - 1) {
                    for xx in x.max(r) - r..=(x + r).min(w - 1) {
                        s += p.v[yy * w + xx] as f64;
                        n += 1.0;
                    }
                }
                assert!((b.v[y * w + x] as f64 - s / n).abs() < 1e-4, "r {r} at {x},{y}");
            }
        }
    }

    /// A red disc with a soft edge on a green background.
    fn disc(n: u32) -> (Picture, Plane) {
        let (mut p, mut a) = (Picture::new(n, n), Plane::new(n, n));
        let c = n as f32 / 2.0;
        for y in 0..n {
            for x in 0..n {
                let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
                let v = ((c * 0.6 - d) / 10.0 + 0.5).clamp(0.0, 1.0);
                let i = (y * n + x) as usize;
                a.v[i] = v;
                p.px[i * 4..i * 4 + 4].copy_from_slice(&[(220.0 * v) as u8, (220.0 * (1.0 - v)) as u8, 20, 255]);
            }
        }
        (p, a)
    }

    #[test]
    fn soft_edges_lose_the_old_background() {
        let (p, a) = disc(120);
        let c = clean_colours(&p, &a);
        let (mut worst_before, mut worst) = (0, 0);
        for (i, v) in a.v.iter().enumerate() {
            if *v > 0.2 && *v < 0.9 {
                worst_before = worst_before.max(p.px[i * 4 + 1]);
                worst = worst.max(c.px[i * 4 + 1]);
                assert!(c.px[i * 4] > 180, "red got lost: {} at opacity {v}", c.px[i * 4]);
            }
        }
        assert!(worst_before > 150 && worst < 45, "green left: {worst}, before {worst_before}");
    }

    #[test]
    fn cutting_keeps_solid_pixels_and_clears_empty_ones() {
        let (p, a) = disc(60);
        let c = cut(&p, &a, true);
        let mid = (30 * 60 + 30) * 4;
        assert_eq!(c.px[mid..mid + 4], p.px[mid..mid + 4]);
        assert_eq!(c.px[..4], [0, 0, 0, 0]);
    }

    #[test]
    fn a_rough_mask_gets_precise_borders() {
        let (p, fine) = disc(200);
        // The mask is a coarse version of the same disc, two pixels off.
        let rough = Plane { v: fine.scale(24, 24).scale(200, 200).v.iter().map(|v| ramp(*v, 0.3, 0.7)).collect(), ..fine.clone() };
        let j = join(&p, &rough, &fine, 8);
        let err = |a: &Plane| a.v.iter().zip(&fine.v).map(|(a, b)| (a - b).abs()).sum::<f32>() / a.v.len() as f32;
        assert!(err(&j) < 0.004 && err(&j) < err(&rough) * 0.5, "{} rough {}", err(&j), err(&rough));
        // The background model sees a much larger object: the selection must win.
        let all = Plane { v: vec![1.0; 200 * 200], ..fine.clone() };
        let j = join(&p, &rough, &all, 8);
        assert!(j.v[0] < 0.01 && j.v[100 * 200 + 100] > 0.99 && err(&j) < 0.02, "{}", err(&j));
    }

    /// A disc is selected. The background model sees the same disc and also whatever `more` adds.
    fn joined_with(more: impl Fn(i32, i32) -> bool) -> (Plane, Plane) {
        let (p, disc) = disc(200);
        let mut fine = disc.clone();
        for i in 0..fine.v.len() {
            if more((i % 200) as i32, (i / 200) as i32) {
                fine.v[i] = 1.0;
            }
        }
        (join(&p, &disc, &fine, 8), disc)
    }

    #[test]
    fn a_neighbour_leaves_no_scraps() {
        // The disc ends at 160. One neighbour touches it and goes on to the border, the other one has a gap in between.
        for from in [150, 166] {
            let (j, disc) = joined_with(|x, y| x >= from && (90..115).contains(&y));
            let left = (0..j.v.len()).filter(|i| i % 200 > 165).map(|i| j.v[i]).fold(0.0, f32::max);
            assert!(left < 0.1, "from {from}: {left} is left");
            let lost = (0..j.v.len()).filter(|i| disc.v[*i] > 0.99).map(|i| 1.0 - j.v[i]).fold(0.0, f32::max);
            assert!(lost < 0.1, "from {from}: the object lost {lost}");
        }
    }

    #[test]
    fn hair_stays() {
        // Strands three pixels wide that reach out further than the mask.
        let (j, _) = joined_with(|x, y| (150..172).contains(&x) && (80..120).contains(&y) && y % 10 < 3);
        for y in [81, 91, 101, 111] {
            assert!(j.v[y * 200 + 166] > 0.9, "strand at {y}: {}", j.v[y * 200 + 166]);
        }
    }
}
