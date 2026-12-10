//! Where a view's two windows go: the page's CSS px rect, cut to its
//! scroller and to below the title row, in physical px of the owner's
//! top-level window. Pure: the scale and the page's origin come in.

use windows::Win32::Foundation::RECT;

use super::super::{clip_box, ViewRect};

/// A CSS px edge in physical px.
fn px(v: f64, scale: f64) -> i32 {
    (v * scale).round() as i32
}

/// `rect` in physical px of a parent whose own page starts at `origin`.
/// Edges are rounded one by one, so neighbours stay flush at any scale.
fn px_rect(rect: ViewRect, scale: f64, origin: (i32, i32)) -> RECT {
    let (x, y, w, h) = rect.parts();
    RECT {
        left: origin.0 + px(x, scale),
        top: origin.1 + px(y, scale),
        right: origin.0 + px(x + w, scale),
        bottom: origin.1 + px(y + h, scale),
    }
}

/// `shown` without the part in the page's title row, the top `row` CSS px:
/// the row draws the tabs and the window buttons, and a view is a window
/// above the page that would hide them (the caption buttons' window draws
/// nothing of its own). Whatever rect the page asks for.
fn below_row(shown: ViewRect, row: f64) -> Option<ViewRect> {
    let (x, y, width, height) = shown.parts();
    clip_box(
        shown,
        Some(ViewRect {
            x,
            y: row,
            width,
            height: (y + height - row).max(0.0),
        }),
    )
}

/// The clip box in its parent, and the page inside the box: `rect` cut to
/// `clip` and to below the title row (`row` CSS px; 0 while the page's bar
/// is hidden), the page at `rect`'s own place. `None` when nothing is
/// visible.
pub(super) fn layout(
    rect: ViewRect,
    clip: Option<ViewRect>,
    row: f64,
    scale: f64,
    origin: (i32, i32),
) -> Option<(RECT, RECT)> {
    let shown = below_row(clip_box(rect, clip)?, row)?;
    let outer = px_rect(shown, scale, origin);
    let page = px_rect(rect, scale, origin);
    if outer.right - outer.left < 1 || outer.bottom - outer.top < 1 {
        return None;
    }
    let inner = RECT {
        left: page.left - outer.left,
        top: page.top - outer.top,
        right: (page.right - outer.left).max(page.left - outer.left + 1),
        bottom: (page.bottom - outer.top).max(page.top - outer.top + 1),
    };
    Some((outer, inner))
}

#[cfg(test)]
mod tests {
    use super::super::super::ViewRect;
    use super::{layout, px_rect};

    fn r(x: f64, y: f64, width: f64, height: f64) -> ViewRect {
        ViewRect {
            x,
            y,
            width,
            height,
        }
    }

    fn sides(r: windows::Win32::Foundation::RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn rects_scale_edge_by_edge() {
        // At 150 % two panes side by side stay flush: 100.5 CSS px is one
        // physical edge for both.
        let left = px_rect(r(0.0, 0.0, 67.0, 10.0), 1.5, (0, 0));
        let right = px_rect(r(67.0, 0.0, 67.0, 10.0), 1.5, (0, 0));
        assert_eq!(left.right, right.left);
        assert_eq!(
            sides(px_rect(r(10.0, 20.0, 100.0, 50.0), 2.0, (3, 4))),
            (23, 44, 223, 144)
        );
    }

    #[test]
    fn a_view_sits_in_its_clip_box() {
        // No clip: the box is the rect, the page fills it.
        let (outer, inner) = layout(r(10.0, 80.0, 400.0, 360.0), None, 34.0, 1.0, (0, 0)).unwrap();
        assert_eq!(sides(outer), (10, 80, 410, 440));
        assert_eq!(sides(inner), (0, 0, 400, 360));
        // Half scrolled out of the top: the box is what is left, and the
        // page starts above it, so its content keeps its place.
        let (outer, inner) = layout(
            r(10.0, 80.0, 400.0, 360.0),
            Some(r(0.0, 200.0, 800.0, 600.0)),
            34.0,
            2.0,
            (0, 0),
        )
        .unwrap();
        assert_eq!(sides(outer), (20, 400, 820, 880));
        assert_eq!(sides(inner), (0, -240, 800, 480));
        // Scrolled out: nothing to show.
        assert!(layout(
            r(10.0, 80.0, 400.0, 360.0),
            Some(r(0.0, 440.0, 800.0, 300.0)),
            34.0,
            1.0,
            (0, 0)
        )
        .is_none());
    }

    #[test]
    fn a_view_never_covers_the_title_row() {
        // A rect from the window's top (whatever the page asked for): the
        // box starts under the 34 px row, the page keeps its place.
        let (outer, inner) = layout(r(500.0, 0.0, 300.0, 200.0), None, 34.0, 1.5, (0, 0)).unwrap();
        assert_eq!(sides(outer), (750, 51, 1200, 300));
        assert_eq!(sides(inner), (0, -51, 450, 249));
        // Wholly in the row: nothing to show.
        assert!(layout(r(500.0, 0.0, 300.0, 30.0), None, 34.0, 1.0, (0, 0)).is_none());
        // The bar hidden (an HTML fullscreen element): the whole rect.
        let (outer, _) = layout(r(500.0, 0.0, 300.0, 200.0), None, 0.0, 1.0, (0, 0)).unwrap();
        assert_eq!(sides(outer), (500, 0, 800, 200));
    }
}
