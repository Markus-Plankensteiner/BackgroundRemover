//! Decides which of SAM's many masks become the parts of a picture.

use crate::picture::{Area, Plane};
use std::sync::Arc;

/// Masks are compared on a grid of this size, whatever size they have themselves.
pub const GRID: usize = 256;
const CELLS: usize = GRID * GRID;

/// One selected thing. Positive values lie inside. The mask covers the whole picture, stretched to a square.
#[derive(Clone, Debug)]
pub struct Mask {
    pub values: Arc<Plane>,
    pub score: f32,
    bits: Vec<u64>,
}

impl Mask {
    pub fn new(side: u32, values: Vec<f32>, score: f32) -> Mask {
        let mut m = Mask { values: Arc::new(Plane::from_values(side, side, values)), score, bits: vec![] };
        m.count();
        m
    }

    fn count(&mut self) {
        let n = self.values.w as usize;
        self.bits = vec![0; CELLS / 64];
        for i in 0..CELLS {
            let (x, y) = ((i % GRID * 2 + 1) * n / (GRID * 2), (i / GRID * 2 + 1) * n / (GRID * 2));
            if self.values.v[y * n + x] > 0.0 {
                self.bits[i / 64] |= 1 << (i % 64);
            }
        }
    }

    fn from_bits(bits: Vec<u64>) -> Mask {
        let v = (0..CELLS).map(|i| if bits[i / 64] >> (i % 64) & 1 == 1 { 4.0 } else { -4.0 }).collect();
        // Slightly blurred, so that enlarging does not show the grid.
        let p = crate::matting::blur(&Plane::from_values(GRID as u32, GRID as u32, v), 1);
        Mask { values: Arc::new(p), score: 0.0, bits }
    }

    pub fn has(&self, i: usize) -> bool {
        self.bits[i / 64] >> (i % 64) & 1 == 1
    }

    /// Is this point selected? Both numbers run from 0 to 1.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let c = |v: f32| ((v * GRID as f32) as usize).min(GRID - 1);
        self.has(c(y) * GRID + c(x))
    }

    /// Share of the picture, 0 to 1.
    pub fn share(&self) -> f32 {
        self.cells() as f32 / CELLS as f32
    }

    fn cells(&self) -> u32 {
        self.bits.iter().map(|b| b.count_ones()).sum()
    }

    fn common(&self, o: &Mask) -> u32 {
        self.bits.iter().zip(&o.bits).map(|(a, b)| (a & b).count_ones()).sum()
    }

    /// How alike two masks are: 1 for the same, 0 for no overlap.
    pub fn likeness(&self, o: &Mask) -> f32 {
        let c = self.common(o) as f32;
        c / (self.cells() as f32 + o.cells() as f32 - c).max(1.0)
    }

    /// The share of this mask that lies inside another one.
    pub fn inside(&self, o: &Mask) -> f32 {
        self.common(o) as f32 / self.cells().max(1) as f32
    }

    /// Does a cell belong to the mask or lie right next to it?
    fn near(&self, i: usize) -> bool {
        const REACH: usize = 2;
        let (x, y) = (i % GRID, i / GRID);
        (y.saturating_sub(REACH)..(y + REACH + 1).min(GRID)).any(|y| (x.saturating_sub(REACH)..(x + REACH + 1).min(GRID)).any(|x| self.has(y * GRID + x)))
    }

    /// The share of this mask that lies inside another one or right next to it.
    pub fn close_to(&self, o: &Mask) -> f32 {
        (0..CELLS).filter(|i| self.has(*i) && o.near(*i)).count() as f32 / self.cells().max(1) as f32
    }

    /// Takes something away for good. Its border is only almost outside, which would show as a faint outline.
    pub fn cut_off(&self, o: &Mask) -> Mask {
        let mut m = self.without(&[o]).tidy();
        let n = m.values.w as usize;
        let c = |k: usize| (k * 2 + 1) * GRID / (2 * n);
        let near: Vec<bool> = (0..CELLS).map(|i| m.near(i)).collect();
        for (i, x) in Arc::make_mut(&mut m.values).v.iter_mut().enumerate() {
            if !near[c(i / n) * GRID + c(i % n)] {
                *x = x.min(-4.0);
            }
        }
        m
    }

    /// Several masks as one.
    pub fn joined(all: &[&Mask]) -> Option<Mask> {
        let first = all.first()?;
        if all.len() == 1 {
            return Some((*first).clone());
        }
        if all.iter().any(|m| m.values.w != first.values.w) {
            let mut bits = vec![0; CELLS / 64];
            for m in all {
                bits.iter_mut().zip(&m.bits).for_each(|(a, b)| *a |= b);
            }
            return Some(Mask::from_bits(bits));
        }
        let mut v = first.values.v.clone();
        for m in &all[1..] {
            v.iter_mut().zip(&m.values.v).for_each(|(a, b)| *a = a.max(*b));
        }
        Some(Mask::new(first.values.w, v, all.iter().map(|m| m.score).fold(0.0, f32::max)))
    }

    /// This mask without the cells of others.
    pub fn without(&self, all: &[&Mask]) -> Mask {
        let n = self.values.w as usize;
        let mut v = self.values.v.clone();
        for m in all {
            for (i, x) in v.iter_mut().enumerate() {
                let o = if m.values.w == self.values.w {
                    m.values.v[i]
                } else {
                    let c = |k: usize| (k * 2 + 1) * GRID / (2 * n);
                    if m.has(c(i / n) * GRID + c(i % n)) { 4.0 } else { -4.0 }
                };
                *x = x.min(-o);
            }
        }
        Mask::new(self.values.w, v, self.score)
    }

    /// Drops loose specks, which SAM likes to leave far away from the object.
    pub fn tidy(mut self) -> Mask {
        let mut label = vec![0u32; CELLS];
        let mut sizes = vec![0u32];
        let mut todo = vec![];
        for s in 0..CELLS {
            if label[s] != 0 || !self.has(s) {
                continue;
            }
            let l = sizes.len() as u32;
            sizes.push(0);
            label[s] = l;
            todo.push(s);
            while let Some(i) = todo.pop() {
                sizes[l as usize] += 1;
                let (x, y) = (i % GRID, i / GRID);
                for (ok, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < GRID, i + 1), (y > 0, i.wrapping_sub(GRID)), (y + 1 < GRID, i + GRID)] {
                    if ok && label[j] == 0 && self.has(j) {
                        label[j] = l;
                        todo.push(j);
                    }
                }
            }
        }
        let largest = sizes.iter().copied().max().unwrap_or(0);
        let small = |l: u32| l != 0 && sizes[l as usize] * 20 < largest;
        if (1..sizes.len() as u32).any(small) {
            let n = self.values.w as usize;
            let c = |k: usize| (k * 2 + 1) * GRID / (2 * n);
            let v = Arc::make_mut(&mut self.values);
            for (i, x) in v.v.iter_mut().enumerate() {
                if small(label[c(i / n) * GRID + c(i % n)]) {
                    *x = x.min(-4.0);
                }
            }
            self.count();
        }
        self
    }

    /// The smallest area of a picture of this size that contains the selection.
    pub fn bounds(&self, w: u32, h: u32) -> Option<Area> {
        let (mut x0, mut y0, mut x1, mut y1) = (GRID, GRID, 0, 0);
        for i in (0..CELLS).filter(|i| self.has(*i)) {
            let (x, y) = (i % GRID, i / GRID);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
        if x1 <= x0 {
            return None;
        }
        let px = |v: usize, all: u32, up: bool| {
            let p = v as f64 * all as f64 / GRID as f64;
            (if up { p.ceil() } else { p.floor() } as u32).min(all)
        };
        let (l, t, r, b) = (px(x0, w, false), px(y0, h, false), px(x1, w, true), px(y1, h, true));
        Some(Area { x: l, y: t, w: (r - l).max(1), h: (b - t).max(1) })
    }

    fn touched_sides(&self) -> usize {
        let count = |f: &dyn Fn(usize) -> usize| (0..GRID).filter(|k| self.has(f(*k))).count() * 5 > GRID;
        [count(&|k| k), count(&|k| CELLS - GRID + k), count(&|k| k * GRID), count(&|k| k * GRID + GRID - 1)].iter().filter(|b| **b).count()
    }

    /// Walls, sky and floor rather than a thing.
    fn is_backdrop(&self) -> bool {
        self.share() > 0.6 || self.touched_sides() >= 3
    }
}

/// Would the mask change much with a slightly different threshold? 1 means not at all.
pub fn steadiness(values: &[f32]) -> f32 {
    let (mut hard, mut soft) = (0u32, 0u32);
    for v in values {
        hard += (*v > 1.0) as u32;
        soft += (*v > -1.0) as u32;
    }
    hard as f32 / soft.max(1) as f32
}

/// Keeps the best of all masks that show the same thing.
pub fn distinct(mut all: Vec<Mask>, alike: f32) -> Vec<Mask> {
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut keep: Vec<Mask> = vec![];
    for m in all {
        if keep.iter().all(|k| k.likeness(&m) < alike) {
            keep.push(m);
        }
    }
    keep
}

/// Splits a picture into parts that do not overlap. `fine` also takes things apart: a face into eyes and mouth.
/// The last part is whatever remains.
pub fn arrange(all: Vec<Mask>, fine: bool) -> Vec<Mask> {
    let mut all: Vec<Mask> = distinct(all, 0.7).into_iter().map(Mask::tidy).filter(|m| m.share() > 0.0008).collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.cells()));
    let backdrop: Vec<bool> = all.iter().map(Mask::is_backdrop).collect();
    // Sorted by size, so whatever contains a mask comes before it. The closest one counts.
    let owner: Vec<Option<usize>> = (0..all.len()).map(|i| (0..i).rev().find(|j| !backdrop[*j] && all[i].inside(&all[*j]) > 0.8)).collect();
    let mut parts: Vec<Mask> = vec![];
    for i in 0..all.len() {
        if !fine && (owner[i].is_some() || backdrop[i]) {
            continue;
        }
        // What lies on top belongs to its own part.
        let on_top: Vec<&Mask> = (i + 1..all.len())
            .filter(|j| if fine { all[*j].common(&all[i]) > 0 } else { owner[*j].is_none() && all[*j].common(&all[i]) > 0 })
            .map(|j| &all[j])
            .collect();
        let own = if on_top.is_empty() { all[i].clone() } else { all[i].without(&on_top).tidy() };
        // A frame around other parts is not worth showing.
        if own.share() > 0.0008 && own.cells() * 8 > all[i].cells() {
            parts.push(own);
        }
    }
    let mut left = vec![u64::MAX; CELLS / 64];
    for p in &parts {
        left.iter_mut().zip(&p.bits).for_each(|(a, b)| *a &= !b);
    }
    let rest = Mask::from_bits(left);
    if rest.share() > 0.02 {
        parts.push(rest);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: usize, y0: usize, x1: usize, y1: usize, score: f32) -> Mask {
        let v = (0..CELLS).map(|i| if (x0..x1).contains(&(i % GRID)) && (y0..y1).contains(&(i / GRID)) { 5.0 } else { -5.0 }).collect();
        Mask::new(GRID as u32, v, score)
    }

    #[test]
    fn whole_things_swallow_their_details() {
        let body = square(40, 40, 140, 200, 0.9);
        let same = square(41, 40, 140, 200, 0.8);
        let eye = square(60, 60, 80, 80, 0.95);
        let other = square(180, 100, 220, 180, 0.9);
        let wall = square(0, 0, 256, 256, 0.99);
        let all = vec![eye, body, same, other, wall];
        let whole = arrange(all.clone(), false);
        assert_eq!(whole.len(), 3, "body, other and the rest");
        assert!(whole[0].contains(0.27, 0.27), "the eye stays part of the body");
        assert!(whole[2].contains(0.02, 0.02) && !whole[2].contains(0.3, 0.5));
        let fine = arrange(all, true);
        assert_eq!(fine.len(), 4);
        // Nothing appears twice.
        for i in 0..CELLS {
            assert!(fine.iter().filter(|m| m.has(i)).count() <= 1);
        }
    }

    #[test]
    fn specks_disappear() {
        let mut v = square(50, 50, 150, 150, 1.0).values.v.clone();
        v[10 * GRID + 10] = 5.0;
        let m = Mask::new(GRID as u32, v, 1.0);
        assert!(m.contains(10.5 / 256.0, 10.5 / 256.0));
        let t = m.tidy();
        assert!(!t.contains(10.5 / 256.0, 10.5 / 256.0) && t.contains(0.3, 0.3));
        assert_eq!(t.bounds(512, 256), Some(Area { x: 100, y: 50, w: 200, h: 100 }));
    }

    #[test]
    fn masks_of_different_sizes_work_together() {
        let a = square(0, 0, 128, 256, 1.0);
        let b = Mask::new(288, (0..288 * 288).map(|i| if i % 288 >= 144 { 3.0 } else { -3.0 }).collect(), 1.0);
        assert!(a.likeness(&b) < 0.01 && b.share() > 0.49);
        assert!(Mask::joined(&[&a, &b]).unwrap().share() > 0.99);
        assert!(b.without(&[&a]).share() > 0.49);
        assert!(a.without(&[&a]).share() < 0.01);
    }

    #[test]
    fn touching_counts_as_close() {
        let (man, axe, tree) = (square(50, 50, 100, 200, 1.0), square(100, 100, 120, 110, 1.0), square(150, 0, 200, 200, 1.0));
        assert_eq!(axe.inside(&man), 0.0);
        assert!((axe.close_to(&man) - 0.1).abs() < 0.001, "2 of 20 columns");
        assert_eq!((axe.close_to(&tree), man.close_to(&man)), (0.0, 1.0));
    }

    #[test]
    fn nothing_faint_remains_of_what_was_taken_away() {
        // Two squares, and a second mask of the right one that fades out slowly.
        let both = Mask::joined(&[&square(20, 20, 100, 100, 1.0), &square(150, 20, 230, 100, 1.0)]).unwrap();
        let v = (0..CELLS).map(|i| if i / GRID < 110 { ((i % GRID) as f32 - 150.0) * 0.5 } else { -5.0 }).collect();
        let m = both.cut_off(&Mask::new(GRID as u32, v, 1.0));
        assert_eq!(m.bounds(256, 256), Some(Area { x: 20, y: 20, w: 80, h: 80 }));
        assert!((0..CELLS).filter(|i| i % GRID > 105).all(|i| m.values.v[i] <= -4.0));
    }

    #[test]
    fn unclear_masks_are_recognised() {
        assert!(steadiness(&[5.0, 5.0, -5.0]) > 0.99);
        assert!(steadiness(&[0.5, 5.0, 0.2]) < 0.4);
    }
}
