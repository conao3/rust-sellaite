leanfran::lean! {
    pub mod model;
    r#"
    structure Rect where
      x : Nat
      y : Nat
      width : Nat
      height : Nat
      deriving DecidableEq, Repr

    def inside (width height x y : Nat) : Bool := decide (x < width) && decide (y < height)

    def fits (width height : Nat) (r : Rect) : Bool :=
      decide (0 < r.width) && decide (0 < r.height) &&
        decide (r.x + r.width ≤ width) && decide (r.y + r.height ≤ height)

    def clip (limit margin : Nat) (start : Int) (length : Nat) : Option (Nat × Nat) :=
      let low := (start - margin).toNat
      let high := min limit (start + length + margin).toNat
      if low < high then some (low, high - low) else none

    def around (width height margin : Nat) (x y : Int) (w h : Nat) : Option Rect :=
      match clip width margin x w, clip height margin y h with
      | some (left, across), some (top, down) => some ⟨left, top, across, down⟩
      | _, _ => none

    def between (a b steps i : Nat) : Nat :=
      if a ≤ b then a + (b - a) * i / steps else a - (a - b) * i / steps

    theorem inside_iff (width height x y : Nat) :
        inside width height x y = true ↔ x < width ∧ y < height := by
      simp [inside]

    theorem fits_iff (width height : Nat) (r : Rect) :
        fits width height r = true ↔
          0 < r.width ∧ 0 < r.height ∧ r.x + r.width ≤ width ∧ r.y + r.height ≤ height := by
      simp [fits, and_assoc]

    theorem fits_inside (width height : Nat) (r : Rect) (i j : Nat)
        (h : fits width height r = true) (hi : i < r.width) (hj : j < r.height) :
        inside width height (r.x + i) (r.y + j) = true := by
      rw [fits_iff] at h
      rw [inside_iff]
      omega

    theorem clip_mem (limit margin : Nat) (start : Int) (length p : Nat) :
        ((clip limit margin start length).any
          (fun r => decide (r.1 ≤ p) && decide (p < r.1 + r.2))) =
        (decide (p < limit) && decide (start - margin ≤ p) &&
          decide ((p : Int) < start + length + margin)) := by
      rw [Bool.eq_iff_iff]
      unfold clip
      simp only
      split <;> simp <;> omega

    theorem around_fits (width height margin : Nat) (x y : Int) (w h : Nat) :
        (around width height margin x y w h).all (fits width height) = true := by
      unfold around
      split
      . next left across top down hx hy =>
        unfold clip at hx hy
        simp only at hx hy
        split at hx <;> simp at hx
        split at hy <;> simp at hy
        simp only [Option.all_some, fits_iff]
        omega
      . rfl

    theorem around_mem (width height margin : Nat) (x y : Int) (w h p q : Nat) :
        ((around width height margin x y w h).any (fun r =>
          decide (r.x ≤ p) && decide (p < r.x + r.width) &&
            (decide (r.y ≤ q) && decide (q < r.y + r.height)))) =
        ((decide (p < width) && decide (x - margin ≤ p) &&
            decide ((p : Int) < x + w + margin)) &&
          (decide (q < height) && decide (y - margin ≤ q) &&
            decide ((q : Int) < y + h + margin))) := by
      rw [← clip_mem width margin x w p, ← clip_mem height margin y h q]
      unfold around
      cases clip width margin x w <;> cases clip height margin y h <;> simp

    theorem between_start (a b steps : Nat) : between a b steps 0 = a := by
      simp [between]

    theorem between_end (a b steps : Nat) (h : 0 < steps) : between a b steps steps = b := by
      unfold between
      split <;> rw [Nat.mul_div_cancel _ h] <;> omega

    theorem between_bounds (a b steps i : Nat) (h : i ≤ steps) :
        min a b ≤ between a b steps i ∧ between a b steps i ≤ max a b := by
      have step (d : Nat) : d * i / steps ≤ d := by
        by_cases hs : steps = 0
        . simp [hs]
        . exact Nat.div_le_of_le_mul (by rw [Nat.mul_comm steps d]; exact Nat.mul_le_mul_left d h)
      unfold between
      split
      . have := step (b - a); generalize (b - a) * i / steps = k at *; omega
      . have := step (a - b); generalize (a - b) * i / steps = k at *; omega

    theorem between_inside (limit a b steps i : Nat) (ha : a < limit) (hb : b < limit)
        (h : i ≤ steps) : between a b steps i < limit := by
      have := between_bounds a b steps i h
      omega
    "#
}

use leanfran::{Int, Nat};

pub use model::Rect;

fn nat(value: u32) -> Nat {
    Nat::from(u64::from(value))
}

fn small(value: &Nat) -> u32 {
    u64::try_from(value.clone())
        .ok()
        .and_then(|value| u32::try_from(value).ok())
        .expect("a coordinate inside the desktop")
}

pub fn inside(size: (u32, u32), point: (u32, u32)) -> bool {
    model::inside(nat(size.0), nat(size.1), nat(point.0), nat(point.1))
}

/// A rectangle of at least one pixel that lies inside the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    pub fn new(size: (u32, u32), x: u32, y: u32, width: u32, height: u32) -> Option<Self> {
        let rect = Rect {
            x: nat(x),
            y: nat(y),
            width: nat(width),
            height: nat(height),
        };
        model::fits(nat(size.0), nat(size.1), rect).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// The part inside the desktop of a screen rectangle grown by `margin`.
    pub fn around(
        size: (u32, u32),
        margin: u32,
        origin: (i64, i64),
        extent: (u32, u32),
    ) -> Option<Self> {
        model::around(
            nat(size.0),
            nat(size.1),
            nat(margin),
            Int::from(origin.0),
            Int::from(origin.1),
            nat(extent.0),
            nat(extent.1),
        )
        .map(|rect| Self {
            x: small(&rect.x),
            y: small(&rect.y),
            width: small(&rect.width),
            height: small(&rect.height),
        })
    }
}

/// The points of a straight pointer path after its start, ending at `to`.
pub fn path(from: (u32, u32), to: (u32, u32), steps: u32) -> Vec<(u32, u32)> {
    let between = |a, b, i| small(&model::between(nat(a), nat(b), nat(steps), nat(i)));
    (1..=steps)
        .map(|i| (between(from.0, to.0, i), between(from.1, to.1, i)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_and_regions_stay_inside_the_desktop() {
        let size = (640, 480);
        assert!(inside(size, (639, 479)));
        assert!(!inside(size, (640, 0)));
        assert!(!inside(size, (0, 480)));
        assert!(Region::new(size, 600, 400, 40, 80).is_some());
        for (x, y, width, height) in [
            (600, 400, 41, 80),
            (600, 400, 40, 81),
            (0, 0, 0, 1),
            (0, 0, 1, 0),
            (u32::MAX, 0, u32::MAX, 1),
        ] {
            assert_eq!(Region::new(size, x, y, width, height), None);
        }
        assert_eq!(
            Region::around(size, 8, (-20, 470), (40, 100)),
            Region::new(size, 0, 462, 28, 18)
        );
        assert_eq!(Region::around(size, 8, (700, 10), (40, 40)), None);
    }

    #[test]
    fn a_path_ends_at_its_target() {
        assert_eq!(
            path((10, 100), (20, 0), 4),
            [(12, 75), (15, 50), (17, 25), (20, 0)]
        );
        assert_eq!(path((5, 5), (5, 5), 2), [(5, 5), (5, 5)]);
    }
}
