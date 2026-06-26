use eframe::egui::{Color32, Painter, Pos2, Rect, Stroke, TextureId, Vec2, epaint};

use crate::graph::{self, Branch, CURVE_D, GRID_X, GRID_Y, Graph, Line, OFFSET_X, OFFSET_Y};

const COMMIT_RADIUS: f32 = 4.0;
const AVATAR_NODE_RADIUS: f32 = 8.0;
const AVATAR_BORDER_WIDTH: f32 = 1.5;
const LINE_WIDTH: f32 = 2.0;
const SHADOW_WIDTH: f32 = 6.0;
const HEAD_STROKE_WIDTH: f32 = 2.0;

/// Expansion state: (expanded row index, panel height in pixels)
pub type Expansion = Option<(usize, f32)>;

/// Convert grid coordinates to pixel coordinates, accounting for expansion
fn grid_to_pixel(x: usize, y: usize, origin: Pos2, expansion: Expansion) -> Pos2 {
    let expand_offset = match expansion {
        Some((exp_row, exp_h)) if y > exp_row => exp_h,
        _ => 0.0,
    };
    Pos2::new(
        origin.x + x as f32 * GRID_X + OFFSET_X,
        origin.y + y as f32 * GRID_Y + OFFSET_Y + expand_offset,
    )
}

/// Simplify consecutive vertical line segments in a branch
fn simplify_lines(lines: &[Line]) -> Vec<Line> {
    if lines.is_empty() {
        return Vec::new();
    }

    let mut result: Vec<Line> = vec![lines[0].clone()];

    for line in &lines[1..] {
        let last = result.last_mut().unwrap();
        // Merge if both vertical and consecutive
        if last.p1.x == last.p2.x
            && last.p2.x == line.p1.x
            && line.p1.x == line.p2.x
            && last.p2.y == line.p1.y
        {
            last.p2.y = line.p2.y;
        } else {
            result.push(line.clone());
        }
    }

    result
}

/// Draw the entire graph onto the painter
pub fn draw_graph(
    painter: &Painter,
    graph: &Graph,
    origin: Pos2,
    scroll_offset: f32,
    visible_height: f32,
    head_index: Option<usize>,
    bg_color: Color32,
    expansion: Expansion,
    avatar_textures: &[Option<TextureId>],
) {
    let min_row = ((scroll_offset / GRID_Y) as usize).saturating_sub(2);
    let max_row = ((scroll_offset + visible_height) / GRID_Y) as usize + 2;

    // Draw shadow lines first (behind everything)
    for branch in &graph.branches {
        draw_branch_lines(
            painter,
            branch,
            bg_color,
            SHADOW_WIDTH,
            min_row,
            max_row,
            true,
            origin,
            expansion,
        );
    }

    // Draw colored branch lines
    for branch in &graph.branches {
        let color = graph::color_for_index(branch.colour);
        draw_branch_lines(
            painter, branch, color, LINE_WIDTH, min_row, max_row, false, origin, expansion,
        );
    }

    // Draw commit circles on top
    for (i, &col) in graph.vertex_columns.iter().enumerate() {
        if i < min_row || i > max_row {
            continue;
        }
        let center = grid_to_pixel(col, i, origin, expansion);
        let color = graph::color_for_index(graph.vertex_colours[i]);
        let is_head = head_index == Some(i);

        if let Some(texture_id) = avatar_textures.get(i).copied().flatten() {
            draw_avatar_node(painter, center, texture_id, color, bg_color, is_head);
        } else if is_head {
            // Hollow circle for HEAD
            painter.circle_stroke(center, COMMIT_RADIUS, Stroke::new(HEAD_STROKE_WIDTH, color));
        } else {
            // Filled circle for normal commits
            painter.circle_filled(center, COMMIT_RADIUS, color);
        }
    }
}

fn draw_avatar_node(
    painter: &Painter,
    center: Pos2,
    texture_id: TextureId,
    color: Color32,
    bg_color: Color32,
    is_head: bool,
) {
    let rect = Rect::from_center_size(center, Vec2::splat(AVATAR_NODE_RADIUS * 2.0));
    let uv = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0));
    let stroke_width = if is_head {
        HEAD_STROKE_WIDTH
    } else {
        AVATAR_BORDER_WIDTH
    };

    painter.circle_filled(center, AVATAR_NODE_RADIUS, bg_color);
    painter.image(texture_id, rect, uv, Color32::WHITE);
    painter.circle_stroke(center, AVATAR_NODE_RADIUS, Stroke::new(stroke_width, color));
}

fn draw_branch_lines(
    painter: &Painter,
    branch: &Branch,
    color: Color32,
    width: f32,
    min_row: usize,
    max_row: usize,
    is_shadow: bool,
    origin: Pos2,
    expansion: Expansion,
) {
    let simplified = simplify_lines(&branch.lines);

    for line in &simplified {
        // Skip lines entirely outside visible range
        let line_min = line.p1.y.min(line.p2.y);
        let line_max = line.p1.y.max(line.p2.y);
        if line_max < min_row || line_min > max_row {
            continue;
        }

        if let Some((exp_row, exp_h)) = expansion {
            // Line crosses the expansion gap
            if line.p1.y <= exp_row && line.p2.y > exp_row {
                if line.p1.x == line.p2.x {
                    // Vertical line: stretch through expansion
                    let p1 = grid_to_pixel(line.p1.x, line.p1.y, origin, None);
                    let p2 = grid_to_pixel(line.p2.x, line.p2.y, origin, expansion);
                    painter.line_segment([p1, p2], Stroke::new(width, color));
                } else {
                    // Diagonal/curved line crossing expansion: split into transition + vertical extension
                    if line.locked_first {
                        // Transition happens at top (locked to p1), then vertical stretch
                        let p1 = grid_to_pixel(line.p1.x, line.p1.y, origin, None);
                        let p_mid = grid_to_pixel(line.p2.x, line.p2.y, origin, None);
                        draw_bezier_transition(
                            painter,
                            p1,
                            p_mid,
                            line.locked_first,
                            color,
                            width,
                            is_shadow,
                        );
                        // Vertical extension through the gap
                        let p_ext = grid_to_pixel(line.p2.x, line.p2.y, origin, expansion);
                        painter.line_segment([p_mid, p_ext], Stroke::new(width, color));
                    } else {
                        // Vertical stretch first, then transition at bottom
                        let p1 = grid_to_pixel(line.p1.x, line.p1.y, origin, None);
                        let p_mid =
                            grid_to_pixel(line.p1.x, line.p1.y, origin, Some((exp_row, exp_h)));
                        painter.line_segment([p1, p_mid], Stroke::new(width, color));
                        // Transition after the gap
                        let p2 = grid_to_pixel(line.p2.x, line.p2.y, origin, expansion);
                        draw_bezier_transition(
                            painter,
                            p_mid,
                            p2,
                            line.locked_first,
                            color,
                            width,
                            is_shadow,
                        );
                    }
                }
                continue;
            }
        }

        // Normal case (no crossing)
        let p1 = grid_to_pixel(line.p1.x, line.p1.y, origin, expansion);
        let p2 = grid_to_pixel(line.p2.x, line.p2.y, origin, expansion);

        if line.p1.x == line.p2.x {
            // Straight vertical line
            painter.line_segment([p1, p2], Stroke::new(width, color));
        } else {
            // Curved line (column transition) using cubic Bezier
            draw_bezier_transition(painter, p1, p2, line.locked_first, color, width, is_shadow);
        }
    }
}

fn draw_bezier_transition(
    painter: &Painter,
    p1: Pos2,
    p2: Pos2,
    locked_first: bool,
    color: Color32,
    width: f32,
    _is_shadow: bool,
) {
    // Rounded style: cubic Bezier curve
    // Control points offset vertically by CURVE_D
    let (cp1, cp2) = if locked_first {
        // Locked to p1: stay at p1.x, then curve to p2.x
        (
            Pos2::new(p1.x, p1.y + CURVE_D),
            Pos2::new(p2.x, p2.y - CURVE_D),
        )
    } else {
        // Locked to p2: curve from p1.x to p2.x
        (
            Pos2::new(p1.x, p1.y + CURVE_D),
            Pos2::new(p2.x, p2.y - CURVE_D),
        )
    };

    let points = tessellate_cubic_bezier(p1, cp1, cp2, p2, 20);
    let stroke = Stroke::new(width, color);

    let path = epaint::PathShape::line(points, stroke);
    painter.add(path);
}

/// Tessellate a cubic Bezier curve into line segments
fn tessellate_cubic_bezier(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, segments: usize) -> Vec<Pos2> {
    let mut points = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let it = 1.0 - t;
        let x = it * it * it * p0.x
            + 3.0 * it * it * t * p1.x
            + 3.0 * it * t * t * p2.x
            + t * t * t * p3.x;
        let y = it * it * it * p0.y
            + 3.0 * it * it * t * p1.y
            + 3.0 * it * t * t * p2.y
            + t * t * t * p3.y;
        points.push(Pos2::new(x, y));
    }
    points
}

/// Calculate the total pixel width needed for the graph
pub fn graph_pixel_width(graph: &Graph) -> f32 {
    (graph.max_columns as f32) * GRID_X + OFFSET_X * 2.0
}

/// Calculate the total pixel height needed for the graph
pub fn graph_pixel_height(num_commits: usize, expansion: Expansion) -> f32 {
    let expand_h = expansion.map(|(_, h)| h).unwrap_or(0.0);
    num_commits as f32 * GRID_Y + OFFSET_Y * 2.0 + expand_h
}
