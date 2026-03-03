use std::collections::HashMap;

use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::git::{CommitInfo, RefInfo};
use crate::graph::{self, Graph, GRID_Y, OFFSET_Y};
use crate::render;

pub struct GitGraphApp {
    commits: Vec<CommitInfo>,
    refs: HashMap<String, RefInfo>,
    head_hash: Option<String>,
    graph: Graph,
    head_index: Option<usize>,
}

impl GitGraphApp {
    pub fn new(
        commits: Vec<CommitInfo>,
        refs: HashMap<String, RefInfo>,
        head_hash: Option<String>,
        graph: Graph,
    ) -> Self {
        let head_index = head_hash.as_ref().and_then(|hh| {
            commits.iter().position(|c| &c.hash == hh)
        });

        GitGraphApp {
            commits,
            refs,
            head_hash,
            graph,
            head_index,
        }
    }
}

impl eframe::App for GitGraphApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.set_visuals(egui::Visuals::dark());

        let bg_color = Color32::from_rgb(0x1e, 0x1e, 0x1e);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(bg_color))
            .show(ctx, |ui| {
                let graph_width = render::graph_pixel_width(&self.graph).max(80.0);
                let total_height = render::graph_pixel_height(self.commits.len());

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let available_width = ui.available_width();

                        let (response, painter) = ui.allocate_painter(
                            Vec2::new(available_width, total_height),
                            egui::Sense::hover(),
                        );

                        let clip_rect = painter.clip_rect();
                        let scroll_offset = clip_rect.min.y - response.rect.min.y;
                        let visible_height = clip_rect.height();
                        let origin = response.rect.min;

                        let painter = painter.with_clip_rect(clip_rect);

                        let graph_painter = ui.painter_at(Rect::from_min_size(
                            origin,
                            Vec2::new(graph_width, total_height),
                        ));

                        render::draw_graph(
                            &graph_painter,
                            &self.graph,
                            origin,
                            scroll_offset,
                            visible_height,
                            self.head_index,
                            bg_color,
                        );

                        let table_x = origin.x + graph_width + 8.0;
                        let row_height = GRID_Y;

                        let min_row = (scroll_offset / GRID_Y) as usize;
                        let max_row =
                            ((scroll_offset + visible_height) / GRID_Y) as usize + 2;

                        for (i, commit) in self.commits.iter().enumerate() {
                            if i < min_row.saturating_sub(1) || i > max_row {
                                continue;
                            }

                            let row_y = origin.y + i as f32 * row_height + OFFSET_Y;
                            let row_rect = Rect::from_min_size(
                                Pos2::new(table_x, row_y - row_height / 2.0),
                                Vec2::new(
                                    available_width - graph_width - 16.0,
                                    row_height,
                                ),
                            );

                            // Hover highlight
                            if ui.rect_contains_pointer(row_rect) {
                                painter.rect_filled(
                                    row_rect,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_premultiplied(255, 255, 255, 15),
                                );
                            }

                            let mut cursor_x = table_x;

                            // Draw branch/tag labels
                            if let Some(ref_info) = self.refs.get(&commit.hash) {
                                for branch_name in &ref_info.local_branches {
                                    cursor_x = draw_label(
                                        &painter,
                                        cursor_x,
                                        row_y,
                                        branch_name,
                                        label_color_for_commit(i, &self.graph),
                                        true,
                                    );
                                }
                                for branch_name in &ref_info.remote_branches {
                                    cursor_x = draw_label(
                                        &painter,
                                        cursor_x,
                                        row_y,
                                        branch_name,
                                        Color32::from_rgb(0x60, 0x60, 0x90),
                                        false,
                                    );
                                }
                                for tag_name in &ref_info.tags {
                                    cursor_x = draw_label(
                                        &painter,
                                        cursor_x,
                                        row_y,
                                        tag_name,
                                        Color32::from_rgb(0x80, 0x80, 0x20),
                                        false,
                                    );
                                }
                            }

                            // Commit message
                            let msg_color =
                                if self.head_hash.as_ref() == Some(&commit.hash) {
                                    Color32::WHITE
                                } else {
                                    Color32::from_rgb(0xcc, 0xcc, 0xcc)
                                };
                            painter.text(
                                Pos2::new(cursor_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &commit.message,
                                FontId::monospace(12.0),
                                msg_color,
                            );

                            // Date
                            let date_x = origin.x + available_width - 300.0;
                            let date_str = format_timestamp(commit.timestamp);
                            painter.text(
                                Pos2::new(date_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &date_str,
                                FontId::monospace(11.0),
                                Color32::from_rgb(0x88, 0x88, 0x88),
                            );

                            // Author
                            let author_x = origin.x + available_width - 180.0;
                            painter.text(
                                Pos2::new(author_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &commit.author,
                                FontId::monospace(11.0),
                                Color32::from_rgb(0x88, 0x88, 0xcc),
                            );

                            // Short hash
                            let hash_x = origin.x + available_width - 50.0;
                            painter.text(
                                Pos2::new(hash_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &commit.short_hash,
                                FontId::monospace(11.0),
                                Color32::from_rgb(0x66, 0x66, 0x66),
                            );
                        }
                    });
            });
    }
}

fn label_color_for_commit(commit_idx: usize, graph: &Graph) -> Color32 {
    if commit_idx < graph.vertex_colours.len() {
        graph::color_for_index(graph.vertex_colours[commit_idx])
    } else {
        Color32::from_rgb(0x00, 0x85, 0xd9)
    }
}

fn draw_label(
    painter: &egui::Painter,
    x: f32,
    y: f32,
    text: &str,
    color: Color32,
    is_local: bool,
) -> f32 {
    let font = FontId::monospace(11.0);
    let galley = painter.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE);
    let text_width = galley.size().x;
    let padding_x = 6.0;
    let badge_width = text_width + padding_x * 2.0;
    let badge_height = 16.0;

    let badge_rect = Rect::from_min_size(
        Pos2::new(x, y - badge_height / 2.0),
        Vec2::new(badge_width, badge_height),
    );

    if is_local {
        painter.rect_filled(badge_rect, CornerRadius::same(3), color);
    } else {
        painter.rect_stroke(
            badge_rect,
            CornerRadius::same(3),
            Stroke::new(1.0, color),
            StrokeKind::Outside,
        );
    }

    let text_color = if is_local { Color32::WHITE } else { color };
    painter.text(
        Pos2::new(x + padding_x, y),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        text_color,
    );

    x + badge_width + 4.0
}

fn format_timestamp(timestamp: i64) -> String {
    use chrono::{Local, TimeZone};
    if let Some(dt) = Local.timestamp_opt(timestamp, 0).single() {
        dt.format("%Y-%m-%d %H:%M").to_string()
    } else {
        String::from("unknown date")
    }
}
