//! Paints one row of the commit graph.
//!
//! Every graph segment joins a row to the next one. A row paints the lower half
//! of the segments arriving from above and the upper half of the segments
//! leaving below; the halves meet on the row boundary. When a row is expanded
//! (commit details shown under it), its outgoing segments are stretched through
//! the extra height.

use std::rc::Rc;

use blit::{Atom, AtomCx, Constraints, LogicalRect, Size};
use blit_desktop::DesktopContext;
use blit_gui::{
    color::Color,
    display_list::{Mesh, MeshVertex, Rectangle},
    image::{ImageFit, ImageId, ImageRequest, ImageSampling, ImageTiling},
    style::{Border, BorderRadius},
};

use crate::graph::{CURVE_D, GRID_X, GRID_Y, Graph, OFFSET_X, OFFSET_Y, Segment};

const COMMIT_RADIUS: f32 = 4.0;
const AVATAR_NODE_RADIUS: f32 = 8.0;
const AVATAR_BORDER_WIDTH: f32 = 1.5;
const LINE_WIDTH: f32 = 2.0;
const SHADOW_WIDTH: f32 = 6.0;
const HEAD_STROKE_WIDTH: f32 = 2.0;
/// samples per half curve
const CURVE_STEPS: usize = 10;
/// segments arriving from the row above start this far above the row (in
/// pixels), or this much earlier on their curve, so they cover the seam with
/// the half the row above painted
const SEAM_OVERLAP: f32 = 1.0;
const SEAM_OVERLAP_T: f32 = 0.08;

/// width of the graph column for `graph`
pub fn graph_width(graph: &Graph) -> f32 {
    (graph.max_columns as f32 * GRID_X + OFFSET_X * 2.0).max(80.0)
}

pub fn colour(index: usize) -> Color {
    let [r, g, b] = crate::graph::colour_rgb(index);
    Color::rgb(r, g, b)
}

pub struct RowGraph {
    pub graph: Rc<Graph>,
    pub row: usize,
    /// the row above is expanded, so the segments arriving here were stretched there
    pub previous_expanded: bool,
    pub head: bool,
    pub avatar: Option<ImageId>,
    pub background: Color,
}

impl Atom<DesktopContext> for RowGraph {
    fn measure(
        &self,
        _: &mut AtomCx<'_, DesktopContext>,
        constraints: Constraints<f32>,
    ) -> Size<f32> {
        constraints.constrain(Size::ZERO)
    }

    fn paint(&self, cx: &mut AtomCx<'_, DesktopContext>, area: LogicalRect) {
        let Some(lines) = self.graph.rows.get(self.row) else {
            return;
        };
        let x = |column: usize| area.x + OFFSET_X + column as f32 * GRID_X;
        let top = area.y;
        let bottom = area.y + area.height;
        let center = top + OFFSET_Y;
        let expanded = area.height > GRID_Y + 0.5;

        let mut paths: Vec<(Vec<(f32, f32)>, Color)> = Vec::new();
        for segment in &lines.up {
            let (from, to) = (x(segment.from), x(segment.to));
            let points = if from == to || (self.previous_expanded && segment.locked_first) {
                // straight, or the transition already happened above the stretch
                vec![(to, top - SEAM_OVERLAP), (to, center)]
            } else {
                curve(from, center - GRID_Y, to, center, 0.5 - SEAM_OVERLAP_T, 1.0)
            };
            paths.push((points, colour(segment.colour)));
        }
        for segment in &lines.down {
            paths.push((
                self.down_path(segment, &x, center, bottom, expanded),
                colour(segment.colour),
            ));
        }

        let gui = &mut cx.context_mut().gui;
        // one device pixel
        let feather = 1.0 / gui.render_input().scale.x;
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for (points, _) in &paths {
            stroke(
                points,
                SHADOW_WIDTH,
                feather,
                self.background,
                &mut vertices,
                &mut indices,
            );
        }
        for (points, color) in &paths {
            stroke(
                points,
                LINE_WIDTH,
                feather,
                *color,
                &mut vertices,
                &mut indices,
            );
        }
        gui.paint_mesh(Mesh {
            vertices: &vertices,
            indices: &indices,
        });

        let column = self.graph.vertex_columns[self.row];
        let color = colour(self.graph.vertex_colours[self.row]);
        let node = (x(column), center);
        if let Some(image) = self.avatar {
            let stroke = if self.head {
                HEAD_STROKE_WIDTH
            } else {
                AVATAR_BORDER_WIDTH
            };
            gui.paint_rectangle(disc(node, AVATAR_NODE_RADIUS).background(self.background));
            gui.paint_image(ImageRequest {
                image,
                area: square(node, AVATAR_NODE_RADIUS),
                fit: ImageFit::Cover,
                sampling: ImageSampling::Bilinear,
                opacity: 1.0,
                colorize: None,
                nine_slice: None,
                horizontal_tiling: ImageTiling::None,
                vertical_tiling: ImageTiling::None,
            });
            gui.paint_rectangle(
                disc(node, AVATAR_NODE_RADIUS).border(Border::solid(stroke, color)),
            );
        } else if self.head {
            // hollow circle for HEAD
            let radius = COMMIT_RADIUS + HEAD_STROKE_WIDTH / 2.0;
            gui.paint_rectangle(
                disc(node, radius)
                    .background(self.background)
                    .border(Border::solid(HEAD_STROKE_WIDTH, color)),
            );
        } else {
            gui.paint_rectangle(disc(node, COMMIT_RADIUS).background(color));
        }
    }
}

impl RowGraph {
    fn down_path(
        &self,
        segment: &Segment,
        x: &impl Fn(usize) -> f32,
        center: f32,
        bottom: f32,
        expanded: bool,
    ) -> Vec<(f32, f32)> {
        let (from, to) = (x(segment.from), x(segment.to));
        if from == to {
            return vec![(from, center), (from, bottom)];
        }
        if !expanded {
            return curve(from, center, to, center + GRID_Y, 0.0, 0.5);
        }
        if segment.locked_first {
            // transition first, then stretch down to the next row
            let mut points = curve(from, center, to, center + GRID_Y, 0.0, 1.0);
            points.push((to, bottom));
            points
        } else {
            // stretch first, then start the transition into the next row
            let start = bottom - GRID_Y / 2.0;
            let mut points = vec![(from, center)];
            points.extend(curve(from, start, to, start + GRID_Y, 0.0, 0.5));
            points
        }
    }
}

/// samples the cubic Bezier between two rows from `t0` to `t1`
fn curve(x1: f32, y1: f32, x2: f32, y2: f32, t0: f32, t1: f32) -> Vec<(f32, f32)> {
    let control = [(x1, y1), (x1, y1 + CURVE_D), (x2, y2 - CURVE_D), (x2, y2)];
    (0..=CURVE_STEPS)
        .map(|step| {
            let t = t0 + (t1 - t0) * step as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            control
                .iter()
                .zip(weights)
                .fold((0.0, 0.0), |(px, py), (&(cx, cy), w)| {
                    (px + cx * w, py + cy * w)
                })
        })
        .collect()
}

/// appends triangles stroking `points` with mitered joins
///
/// meshes are rasterized without antialiasing, so each side gets a `feather`
/// wide fringe that fades to transparent
fn stroke(
    points: &[(f32, f32)],
    width: f32,
    feather: f32,
    color: Color,
    vertices: &mut Vec<MeshVertex>,
    indices: &mut Vec<u32>,
) {
    let mut path: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for &point in points {
        if path
            .last()
            .is_none_or(|&(px, py)| (point.0 - px).abs() > 1e-3 || (point.1 - py).abs() > 1e-3)
        {
            path.push(point);
        }
    }
    if path.len() < 2 {
        return;
    }
    let direction = |a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = (dx * dx + dy * dy).sqrt();
        (dx / length, dy / length)
    };
    // the fringe straddles the nominal edge, keeping the apparent width
    let inner = (width - feather).max(0.0) / 2.0;
    let outer = (width + feather) / 2.0;
    let clear = Color { alpha: 0, ..color };
    let first = vertices.len() as u32;
    for i in 0..path.len() {
        let previous = (i > 0).then(|| direction(path[i - 1], path[i]));
        let next = (i + 1 < path.len()).then(|| direction(path[i], path[i + 1]));
        let (tx, ty, scale) = match (previous, next) {
            (Some(a), Some(b)) => {
                let (sx, sy) = (a.0 + b.0, a.1 + b.1);
                let length = (sx * sx + sy * sy).sqrt().max(1e-6);
                let tangent = (sx / length, sy / length);
                // miter length, limited for sharp turns
                let cos = (tangent.0 * a.0 + tangent.1 * a.1).max(0.25);
                (tangent.0, tangent.1, 1.0 / cos)
            }
            (Some(d), None) | (None, Some(d)) => (d.0, d.1, 1.0),
            (None, None) => unreachable!(),
        };
        let (nx, ny) = (-ty * scale, tx * scale);
        let (px, py) = path[i];
        // across the stroke: outer edge, inner edge, inner edge, outer edge
        for (offset, color) in [
            (outer, clear),
            (inner, color),
            (-inner, color),
            (-outer, clear),
        ] {
            vertices.push(MeshVertex::new(px + nx * offset, py + ny * offset, color));
        }
    }
    for i in 0..path.len() as u32 - 1 {
        let a = first + i * 4;
        let b = a + 4;
        // three strips: fringe, core, fringe
        for lane in 0..3 {
            let (a, b) = (a + lane, b + lane);
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
}

fn square((x, y): (f32, f32), radius: f32) -> LogicalRect {
    LogicalRect::new(x - radius, y - radius, radius * 2.0, radius * 2.0)
}

fn disc(center: (f32, f32), radius: f32) -> Rectangle<'static> {
    Rectangle::new(square(center, radius)).radius(BorderRadius::uniform(radius))
}
