//! Paints one row of the commit graph.
//!
//! Every graph segment joins a row to the next one. A row paints the lower half
//! of the segments arriving from above and the upper half of the segments
//! leaving below; the halves meet on the row boundary. When a row is expanded
//! (commit details shown under it), its outgoing segments are stretched through
//! the extra height.

use std::rc::Rc;

use blit::{HasFrameStore, LogicalRect, Paint, PaintCx};
use blit_desktop::DesktopContext;
use blit_gui::{
    color::Color,
    image::{Image, ImageFit, ImageHandle, ImageSampling},
    path::{Cap, FramePath, Join, PathBuilder, Stroke},
};

use super::Graphics;
use crate::graph::{CURVE_D, GRID_X, GRID_Y, Graph, OFFSET_X, OFFSET_Y, Segment};

const COMMIT_RADIUS: f32 = 4.0;
const AVATAR_NODE_RADIUS: f32 = 8.0;
const AVATAR_BORDER_WIDTH: f32 = 1.5;
const LINE_WIDTH: f32 = 2.0;
const SHADOW_WIDTH: f32 = 6.0;
const HEAD_STROKE_WIDTH: f32 = 2.0;
/// segments arriving from the row above start this far above the row (in
/// pixels), or this much earlier on their curve, so they cover the seam with
/// the half the row above painted
const SEAM_OVERLAP: f32 = 1.0;
const SEAM_OVERLAP_T: f32 = 0.08;

type Point = (f32, f32);

/// width of the graph column for `graph`
pub fn graph_width(graph: &Graph) -> f32 {
    (graph.max_columns as f32 * GRID_X + OFFSET_X * 2.0).max(80.0)
}

pub fn colour(index: usize) -> Color {
    let [r, g, b] = crate::graph::colour_rgb(index);
    Color::rgb(r, g, b)
}

pub struct RowPaint {
    pub graph: Rc<Graph>,
    pub row: usize,
    /// the row above is expanded, so the segments arriving here were stretched there
    pub previous_expanded: bool,
    pub head: bool,
    pub avatar: Option<ImageHandle>,
    pub background: Color,
}

impl RowPaint {
    /// the paint callback for the row's node
    pub fn into_paint<G: Graphics>(
        self,
    ) -> impl Fn(&mut PaintCx<'_, DesktopContext<G>>, LogicalRect) + 'static {
        move |cx, area| self.paint(cx.context_mut(), area)
    }

    fn paint<C>(&self, context: &mut C, area: LogicalRect)
    where
        C: HasFrameStore + Paint<FramePath, Scalar = f32> + Paint<Image>,
    {
        let Some(lines) = self.graph.rows.get(self.row) else {
            return;
        };
        let x = |column: usize| area.x + OFFSET_X + column as f32 * GRID_X;
        let top = area.y;
        let bottom = area.y + area.height;
        let center = top + OFFSET_Y;
        let expanded = area.height > GRID_Y + 0.5;

        // the colored strokes of incoming segments overlap the row above to cover
        // the seam; their shadows must not, or they darken the row above's stroke
        let paths = |overlap: bool| {
            let (above, earlier) = if overlap {
                (SEAM_OVERLAP, SEAM_OVERLAP_T)
            } else {
                (0.0, 0.0)
            };
            let mut paths: Vec<(PathBuilder, Color)> = Vec::new();
            for segment in &lines.up {
                let (from, to) = (x(segment.from), x(segment.to));
                let mut path = PathBuilder::new();
                if from == to || (self.previous_expanded && segment.locked_first) {
                    // straight, or the transition already happened above the stretch
                    path.move_to(to, top - above).line_to(to, center);
                } else {
                    curve(
                        &mut path,
                        (from, center - GRID_Y),
                        (to, center),
                        0.5 - earlier,
                        1.0,
                    );
                }
                paths.push((path, colour(segment.colour)));
            }
            for segment in &lines.down {
                let mut path = PathBuilder::new();
                down_path(
                    &mut path,
                    segment,
                    x(segment.from),
                    x(segment.to),
                    center,
                    bottom,
                    expanded,
                );
                paths.push((path, colour(segment.colour)));
            }
            paths
        };

        // shadows separate crossing lines, so they all go under the colored strokes
        for (path, _) in &paths(false) {
            path.path()
                .fill(self.background)
                .stroke(Stroke::new(SHADOW_WIDTH).join(Join::Round))
                .paint(context);
        }
        // square caps make the pieces meeting at the row center overlap, so the
        // antialiased ends add up to a solid line (nodes cover the extra length)
        for (path, color) in &paths(true) {
            path.path()
                .fill(*color)
                .stroke(Stroke::new(LINE_WIDTH).join(Join::Round).cap(Cap::Square))
                .paint(context);
        }

        let (node_x, color) = (
            x(self.graph.vertex_columns[self.row]),
            colour(self.graph.vertex_colours[self.row]),
        );
        let mut circle = PathBuilder::new();
        if let Some(avatar) = &self.avatar {
            let radius = AVATAR_NODE_RADIUS;
            circle.circle(node_x, center, radius);
            circle.path().fill(self.background).paint(context);
            let area =
                LogicalRect::new(node_x - radius, center - radius, radius * 2.0, radius * 2.0);
            context.paint(
                area,
                &Image::new(avatar)
                    .fit(ImageFit::Cover)
                    .sampling(ImageSampling::Bilinear),
            );
            let width = if self.head {
                HEAD_STROKE_WIDTH
            } else {
                AVATAR_BORDER_WIDTH
            };
            circle
                .path()
                .fill(color)
                .stroke(Stroke::new(width))
                .paint(context);
        } else if self.head {
            // hollow circle for HEAD
            circle.circle(node_x, center, COMMIT_RADIUS);
            circle.path().fill(self.background).paint(context);
            circle
                .path()
                .fill(color)
                .stroke(Stroke::new(HEAD_STROKE_WIDTH))
                .paint(context);
        } else {
            circle.circle(node_x, center, COMMIT_RADIUS);
            circle.path().fill(color).paint(context);
        }
    }
}

/// the part of a segment leaving the row, from its center to its bottom edge
fn down_path(
    path: &mut PathBuilder,
    segment: &Segment,
    from: f32,
    to: f32,
    center: f32,
    bottom: f32,
    expanded: bool,
) {
    if from == to {
        path.move_to(from, center).line_to(from, bottom);
    } else if !expanded {
        curve(path, (from, center), (to, center + GRID_Y), 0.0, 0.5);
    } else if segment.locked_first {
        // transition first, then stretch down to the next row
        curve(path, (from, center), (to, center + GRID_Y), 0.0, 1.0);
        path.line_to(to, bottom);
    } else {
        // stretch first, then start the transition into the next row
        let start = bottom - GRID_Y / 2.0;
        path.move_to(from, center).line_to(from, start);
        curve(path, (from, start), (to, start + GRID_Y), 0.0, 0.5);
    }
}

/// appends the part between `t0` and `t1` of the curve from `start` to `end`
/// (the vertical-tangent cubic used between rows), starting a subpath if empty
fn curve(path: &mut PathBuilder, start: Point, end: Point, t0: f32, t1: f32) {
    let full = [
        start,
        (start.0, start.1 + CURVE_D),
        (end.0, end.1 - CURVE_D),
        end,
    ];
    let [a, b, c, d] = sub_curve(full, t0, t1);
    if path.verbs.is_empty() {
        path.move_to(a.0, a.1);
    } else {
        path.line_to(a.0, a.1);
    }
    path.cubic_to(b.0, b.1, c.0, c.1, d.0, d.1);
}

/// control points of the part of a cubic between `t0` and `t1`, by de Casteljau splitting
fn sub_curve(points: [Point; 4], t0: f32, t1: f32) -> [Point; 4] {
    let split = |[p0, p1, p2, p3]: [Point; 4], t: f32| {
        let lerp = |a: Point, b: Point| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let (p01, p12, p23) = (lerp(p0, p1), lerp(p1, p2), lerp(p2, p3));
        let (p012, p123) = (lerp(p01, p12), lerp(p12, p23));
        let mid = lerp(p012, p123);
        ([p0, p01, p012, mid], [mid, p123, p23, p3])
    };
    let (head, _) = split(points, t1);
    if t0 <= 0.0 {
        return head;
    }
    split(head, t0 / t1).1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point_at([p0, p1, p2, p3]: [Point; 4], t: f32) -> Point {
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        (
            w[0] * p0.0 + w[1] * p1.0 + w[2] * p2.0 + w[3] * p3.0,
            w[0] * p0.1 + w[1] * p1.1 + w[2] * p2.1 + w[3] * p3.1,
        )
    }

    #[test]
    fn sub_curve_follows_the_original_curve() {
        let full = [(32.0, 0.0), (32.0, 19.2), (16.0, 4.8), (16.0, 24.0)];
        let (t0, t1) = (0.42, 1.0);
        let part = sub_curve(full, t0, t1);
        for step in 0..=10 {
            let s = step as f32 / 10.0;
            let (a, b) = (point_at(part, s), point_at(full, t0 + (t1 - t0) * s));
            assert!(
                (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3,
                "{a:?} != {b:?} at {s}"
            );
        }
    }
}
