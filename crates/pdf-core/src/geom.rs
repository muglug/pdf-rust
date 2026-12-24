//! Geometry in *view space*: points, origin at the page's top-left, y downwards, with the page's
//! own `/Rotate` already applied. The viewer's extra rotation is a [`Rotation`] on top of that.

use hayro::kurbo::Affine;

/// An axis-aligned rectangle in view space.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The smallest rectangle holding every point.
    pub(crate) fn around(points: &[(f64, f64)]) -> Self {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(x, y) in points {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if points.is_empty() {
            return Self::default();
        }
        Self::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32)
    }

    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn union(&self, other: &Self) -> Self {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(
            x,
            y,
            self.right().max(other.right()) - x,
            self.bottom().max(other.bottom()) - y,
        )
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

/// A clockwise quarter-turn rotation applied by the viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarter,
}

impl Rotation {
    pub fn clockwise(self) -> Self {
        match self {
            Self::None => Self::Quarter,
            Self::Quarter => Self::Half,
            Self::Half => Self::ThreeQuarter,
            Self::ThreeQuarter => Self::None,
        }
    }

    pub fn counter_clockwise(self) -> Self {
        self.clockwise().clockwise().clockwise()
    }

    /// The size of a `w` × `h` page once rotated.
    pub fn size(self, (w, h): (f32, f32)) -> (f32, f32) {
        match self {
            Self::None | Self::Half => (w, h),
            Self::Quarter | Self::ThreeQuarter => (h, w),
        }
    }

    /// Maps a point on an unrotated `w` × `h` page to the rotated page.
    pub fn point(self, (w, h): (f32, f32), (x, y): (f32, f32)) -> (f32, f32) {
        match self {
            Self::None => (x, y),
            Self::Quarter => (h - y, x),
            Self::Half => (w - x, h - y),
            Self::ThreeQuarter => (y, w - x),
        }
    }

    /// Maps a rectangle on an unrotated page to the rotated page.
    pub fn rect(self, size: (f32, f32), r: Rect) -> Rect {
        let (ax, ay) = self.point(size, (r.x, r.y));
        let (bx, by) = self.point(size, (r.right(), r.bottom()));
        Rect::new(ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs())
    }

    pub(crate) fn affine(self, (w, h): (f64, f64)) -> Affine {
        match self {
            Self::None => Affine::IDENTITY,
            Self::Quarter => Affine::new([0.0, 1.0, -1.0, 0.0, h, 0.0]),
            Self::Half => Affine::new([-1.0, 0.0, 0.0, -1.0, w, h]),
            Self::ThreeQuarter => Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, w]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hayro::kurbo::Point;

    const ALL: [Rotation; 4] = [
        Rotation::None,
        Rotation::Quarter,
        Rotation::Half,
        Rotation::ThreeQuarter,
    ];

    #[test]
    fn point_and_affine_agree() {
        for r in ALL {
            let (x, y) = r.point((600.0, 800.0), (10.0, 30.0));
            let p = r.affine((600.0, 800.0)) * Point::new(10.0, 30.0);
            assert_eq!((x as f64, y as f64), (p.x, p.y), "{r:?}");
        }
    }

    #[test]
    fn four_quarter_turns_are_the_identity() {
        for r in ALL {
            assert_eq!(r.clockwise().counter_clockwise(), r);
        }
    }

    #[test]
    fn a_top_left_rect_moves_to_the_top_right_after_a_quarter_turn() {
        let r = Rotation::Quarter.rect((600.0, 800.0), Rect::new(0.0, 0.0, 20.0, 10.0));
        assert_eq!(r, Rect::new(790.0, 0.0, 10.0, 20.0));
    }
}
