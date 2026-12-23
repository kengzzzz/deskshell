//! The direction a row or a column reveals its children in.

use iced::advanced::layout::Limits;
use iced::{Padding, Point, Rectangle, Size, mouse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

impl Axis {
    pub fn main<T>(self, size: Size<T>) -> T {
        match self {
            Self::X => size.width,
            Self::Y => size.height,
        }
    }

    pub fn cross<T>(self, size: Size<T>) -> T {
        match self {
            Self::X => size.height,
            Self::Y => size.width,
        }
    }

    pub fn size<T>(self, main: T, cross: T) -> Size<T> {
        match self {
            Self::X => Size::new(main, cross),
            Self::Y => Size::new(cross, main),
        }
    }

    pub fn point(self, main: f32, cross: f32) -> Point {
        match self {
            Self::X => Point::new(main, cross),
            Self::Y => Point::new(cross, main),
        }
    }

    /// The padding before and after the content along the axis, then across it.
    pub fn padding(self, padding: Padding) -> [f32; 4] {
        let Padding { top, right, bottom, left } = padding;
        match self {
            Self::X => [left, right, top, bottom],
            Self::Y => [top, bottom, left, right],
        }
    }

    /// The natural length along the axis, whatever `limits` allow there.
    pub fn natural(self, limits: &Limits) -> Limits {
        Limits::with_compression(
            self.size(0.0, self.cross(limits.min())),
            self.size(f32::INFINITY, self.cross(limits.max())),
            self.size(true, self.cross(limits.compression())),
        )
    }

    /// `length` of the bounds along the axis and all of the viewport across it, because Thai
    /// marks and hit margins reach out of the bounds there.
    pub fn slab(self, bounds: Rectangle, length: f32, viewport: &Rectangle) -> Rectangle {
        match self {
            Self::X => Rectangle { x: bounds.x, width: length, ..*viewport },
            Self::Y => Rectangle { y: bounds.y, height: length, ..*viewport },
        }
    }
}

pub fn inside(cursor: mouse::Cursor, bounds: Rectangle) -> mouse::Cursor {
    if cursor.is_over(bounds) { cursor } else { mouse::Cursor::Unavailable }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slab_cuts_along_the_axis_only() {
        let viewport = Rectangle::new(Point::new(5.0, 6.0), Size::new(400.0, 300.0));
        let bounds = Rectangle::new(Point::new(20.0, 100.0), Size::new(120.0, 17.0));
        assert_eq!(
            Axis::X.slab(bounds, 50.0, &viewport),
            Rectangle::new(Point::new(20.0, 6.0), Size::new(50.0, 300.0))
        );
        assert_eq!(
            Axis::Y.slab(bounds, 9.0, &viewport),
            Rectangle::new(Point::new(5.0, 100.0), Size::new(400.0, 9.0))
        );
    }
}
