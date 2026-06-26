use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};

use crate::avatar::{AvatarLoader, AvatarResult};
use crate::git::{self, BranchEntry, CommitDetails, CommitInfo, FileStatus, RefInfo};
use crate::graph::{self, GRID_Y, Graph, OFFSET_Y};
use crate::render::{self, Expansion};

const DETAIL_LINE_HEIGHT: f32 = 18.0;
const DETAIL_PADDING: f32 = 12.0;
const DETAIL_FONT_SIZE: f32 = 11.0;

pub struct GitGraphApp {
    commits: Vec<CommitInfo>,
    refs: HashMap<String, RefInfo>,
    head_hash: Option<String>,
    graph: Graph,
    head_index: Option<usize>,
    repo_path: PathBuf,
    selected_index: Option<usize>,
    details_cache: HashMap<String, CommitDetails>,
    all_commits: Vec<CommitInfo>,
    all_branches: Vec<BranchEntry>,
    show_remote_branches: bool,
    selected_branch: String,
    avatar_loader: AvatarLoader,
    avatar_textures: HashMap<String, AvatarTexture>,
}

enum AvatarTexture {
    Ready(egui::TextureHandle),
    Missing,
}

impl AvatarTexture {
    fn texture_id(&self) -> Option<egui::TextureId> {
        match self {
            AvatarTexture::Ready(texture) => Some(texture.id()),
            AvatarTexture::Missing => None,
        }
    }
}

impl GitGraphApp {
    pub fn new(
        all_commits: Vec<CommitInfo>,
        refs: HashMap<String, RefInfo>,
        head_hash: Option<String>,
        all_branches: Vec<BranchEntry>,
        repo_path: PathBuf,
    ) -> Self {
        let graph = Graph::build(&all_commits);
        let head_index = head_hash
            .as_ref()
            .and_then(|hh| all_commits.iter().position(|c| &c.hash == hh));
        let avatar_loader = AvatarLoader::start(&repo_path, &all_commits);

        GitGraphApp {
            commits: all_commits.clone(),
            refs,
            head_hash,
            graph,
            head_index,
            repo_path,
            selected_index: None,
            details_cache: HashMap::new(),
            all_commits,
            all_branches,
            show_remote_branches: true,
            selected_branch: "All".to_string(),
            avatar_loader,
            avatar_textures: HashMap::new(),
        }
    }

    /// Compute detail panel height for a given commit
    fn detail_panel_height(&self, commit: &CommitInfo, details: &CommitDetails) -> f32 {
        // Header lines: Commit, Parent(s), Author, Date = 4
        let mut line_count: usize = 4;

        // Body lines
        if !details.body.is_empty() {
            line_count += 1; // blank separator
            line_count += details.body.lines().count();
        }

        // File changes header + separator + files
        if !details.file_changes.is_empty() {
            line_count += 2; // blank + separator line
            line_count += details.file_changes.len();
        }

        let _ = commit; // used for parent_hashes above via `commit` in caller
        DETAIL_PADDING * 2.0 + line_count as f32 * DETAIL_LINE_HEIGHT
    }

    /// Compute the expansion state based on current selection
    fn expansion(&self) -> Expansion {
        let idx = self.selected_index?;
        let commit = &self.commits[idx];
        let details = self.details_cache.get(&commit.hash)?;
        let height = self.detail_panel_height(commit, details);
        Some((idx, height))
    }

    /// Get pixel Y for a commit row, accounting for expansion
    fn row_y(&self, i: usize, origin_y: f32, expansion: Expansion) -> f32 {
        let base = origin_y + i as f32 * GRID_Y + OFFSET_Y;
        match expansion {
            Some((exp_row, exp_h)) if i > exp_row => base + exp_h,
            _ => base,
        }
    }

    fn drain_avatar_results(&mut self, ctx: &egui::Context) {
        let mut received_any = false;
        for AvatarResult { email, image } in self.avatar_loader.drain() {
            let texture = match image {
                Some(image) => {
                    let texture = ctx.load_texture(
                        format!("avatar:{email}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    AvatarTexture::Ready(texture)
                }
                None => AvatarTexture::Missing,
            };
            self.avatar_textures.insert(email, texture);
            received_any = true;
        }

        if received_any {
            ctx.request_repaint();
        }
    }

    fn avatar_texture_ids(&self) -> Vec<Option<egui::TextureId>> {
        self.commits
            .iter()
            .map(|commit| {
                self.avatar_textures
                    .get(&commit.email)
                    .and_then(AvatarTexture::texture_id)
            })
            .collect()
    }

    /// Filter commits based on selected branch and remote visibility, then rebuild graph
    fn apply_filter(&mut self) {
        if self.selected_branch == "All" && self.show_remote_branches {
            self.commits = self.all_commits.clone();
        } else if self.selected_branch == "All" {
            // "All" but remotes hidden: union of commits reachable from local branches only
            self.commits = self.reachable_from_branches(true);
        } else {
            // Specific branch selected
            let tip_hash = self
                .all_branches
                .iter()
                .find(|b| b.name == self.selected_branch)
                .map(|b| b.commit_hash.clone());

            if let Some(tip) = tip_hash {
                self.commits = self.reachable_commits(&tip);
            } else {
                self.commits = self.all_commits.clone();
            }
        }

        self.graph = Graph::build(&self.commits);
        self.head_index = self
            .head_hash
            .as_ref()
            .and_then(|hh| self.commits.iter().position(|c| &c.hash == hh));
        self.selected_index = None;
    }

    /// BFS from all branch tips (local only if `local_only` is true), returning the union of reachable commits
    fn reachable_from_branches(&self, local_only: bool) -> Vec<CommitInfo> {
        let hash_to_idx: HashMap<&str, usize> = self
            .all_commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.hash.as_str(), i))
            .collect();

        let mut reachable = HashSet::new();
        let mut queue = VecDeque::new();

        for branch in &self.all_branches {
            if local_only && !branch.is_local {
                continue;
            }
            if let Some(&idx) = hash_to_idx.get(branch.commit_hash.as_str()) {
                if reachable.insert(idx) {
                    queue.push_back(idx);
                }
            }
        }

        while let Some(idx) = queue.pop_front() {
            for parent_hash in &self.all_commits[idx].parent_hashes {
                if let Some(&parent_idx) = hash_to_idx.get(parent_hash.as_str())
                    && reachable.insert(parent_idx)
                {
                    queue.push_back(parent_idx);
                }
            }
        }

        self.all_commits
            .iter()
            .enumerate()
            .filter(|(i, _)| reachable.contains(i))
            .map(|(_, c)| c.clone())
            .collect()
    }

    /// BFS from tip hash through parent_hashes, returning reachable commits in original topological order
    fn reachable_commits(&self, tip_hash: &str) -> Vec<CommitInfo> {
        let hash_to_idx: HashMap<&str, usize> = self
            .all_commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.hash.as_str(), i))
            .collect();

        let mut reachable = HashSet::new();
        let mut queue = VecDeque::new();

        if let Some(&start_idx) = hash_to_idx.get(tip_hash) {
            queue.push_back(start_idx);
            reachable.insert(start_idx);
        }

        while let Some(idx) = queue.pop_front() {
            for parent_hash in &self.all_commits[idx].parent_hashes {
                if let Some(&parent_idx) = hash_to_idx.get(parent_hash.as_str())
                    && reachable.insert(parent_idx)
                {
                    queue.push_back(parent_idx);
                }
            }
        }

        self.all_commits
            .iter()
            .enumerate()
            .filter(|(i, _)| reachable.contains(i))
            .map(|(_, c)| c.clone())
            .collect()
    }
}

impl eframe::App for GitGraphApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.set_visuals(egui::Visuals::dark());
        self.drain_avatar_results(ctx);

        let bg_color = Color32::from_rgb(0x1e, 0x1e, 0x1e);

        // Top bar with branch filtering controls
        let mut filter_changed = false;
        egui::TopBottomPanel::top("top_bar")
            .frame(egui::Frame::new().fill(bg_color).inner_margin(6.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let prev_show_remote = self.show_remote_branches;
                    ui.checkbox(&mut self.show_remote_branches, "Show Remote Branches");

                    if self.show_remote_branches != prev_show_remote {
                        // If hiding remotes and the current selection is a remote branch, reset to "All"
                        if !self.show_remote_branches {
                            let is_remote = self
                                .all_branches
                                .iter()
                                .any(|b| b.name == self.selected_branch && !b.is_local);
                            if is_remote {
                                self.selected_branch = "All".to_string();
                            }
                        }
                        filter_changed = true;
                    }

                    ui.add_space(16.0);
                    ui.label("Branch:");

                    let prev_branch = self.selected_branch.clone();
                    egui::ComboBox::from_id_salt("branch_selector")
                        .selected_text(&self.selected_branch)
                        .width(250.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.selected_branch,
                                "All".to_string(),
                                "All",
                            );
                            for branch in &self.all_branches {
                                if !branch.is_local && !self.show_remote_branches {
                                    continue;
                                }
                                ui.selectable_value(
                                    &mut self.selected_branch,
                                    branch.name.clone(),
                                    &branch.name,
                                );
                            }
                        });

                    if self.selected_branch != prev_branch {
                        filter_changed = true;
                    }
                });
            });

        if filter_changed {
            self.apply_filter();
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(bg_color))
            .show(ctx, |ui| {
                let graph_width = render::graph_pixel_width(&self.graph).max(80.0);
                let expansion = self.expansion();
                let total_height = render::graph_pixel_height(self.commits.len(), expansion);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let available_width = ui.available_width();

                        let (response, painter) = ui.allocate_painter(
                            Vec2::new(available_width, total_height),
                            egui::Sense::click() | egui::Sense::hover(),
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
                        let avatar_texture_ids = self.avatar_texture_ids();

                        render::draw_graph(
                            &graph_painter,
                            &self.graph,
                            origin,
                            scroll_offset,
                            visible_height,
                            self.head_index,
                            bg_color,
                            expansion,
                            &avatar_texture_ids,
                        );

                        // Handle click: determine which row was clicked
                        if response.clicked()
                            && let Some(pos) = response.interact_pointer_pos()
                        {
                            let rel_y = pos.y - origin.y;
                            // Find which row was clicked, accounting for expansion gap
                            let clicked_row = if let Some((exp_row, exp_h)) = expansion {
                                let exp_y_start = exp_row as f32 * GRID_Y + OFFSET_Y + GRID_Y / 2.0;
                                let exp_y_end = exp_y_start + exp_h;
                                if rel_y > exp_y_end {
                                    ((rel_y - exp_h - OFFSET_Y + GRID_Y / 2.0) / GRID_Y) as usize
                                } else if rel_y > exp_y_start {
                                    exp_row
                                } else {
                                    ((rel_y - OFFSET_Y + GRID_Y / 2.0) / GRID_Y) as usize
                                }
                            } else {
                                ((rel_y - OFFSET_Y + GRID_Y / 2.0) / GRID_Y) as usize
                            };

                            if clicked_row < self.commits.len() {
                                if self.selected_index == Some(clicked_row) {
                                    self.selected_index = None;
                                } else {
                                    let hash = self.commits[clicked_row].hash.clone();
                                    if !self.details_cache.contains_key(&hash)
                                        && let Some(details) =
                                            git::fetch_commit_details(&self.repo_path, &hash)
                                    {
                                        self.details_cache.insert(hash, details);
                                    }
                                    self.selected_index = Some(clicked_row);
                                }
                            }
                        }

                        // Recompute expansion after potential click change
                        let expansion = self.expansion();

                        let table_x = origin.x + graph_width + 8.0;

                        let min_row = (scroll_offset / GRID_Y) as usize;
                        let max_row = ((scroll_offset + visible_height) / GRID_Y) as usize + 2;

                        for (i, commit) in self.commits.iter().enumerate() {
                            if i < min_row.saturating_sub(1) || i > max_row + 1 {
                                continue;
                            }

                            let row_y = self.row_y(i, origin.y, expansion);
                            let full_row_rect = Rect::from_min_size(
                                Pos2::new(origin.x, row_y - GRID_Y / 2.0),
                                Vec2::new(available_width, GRID_Y),
                            );

                            // Selected row highlight
                            if self.selected_index == Some(i) {
                                painter.rect_filled(
                                    full_row_rect,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_premultiplied(28, 28, 28, 12),
                                );
                            } else if ui.rect_contains_pointer(full_row_rect) {
                                // Hover highlight
                                painter.rect_filled(
                                    full_row_rect,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_premultiplied(28, 28, 28, 18),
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
                                if self.show_remote_branches {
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
                            let msg_color = if self.head_hash.as_ref() == Some(&commit.hash) {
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
                            let date_x = origin.x + available_width - 190.0;
                            let date_str = format_timestamp(commit.timestamp);
                            painter.text(
                                Pos2::new(date_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &date_str,
                                FontId::monospace(11.0),
                                Color32::from_rgb(0x88, 0x88, 0x88),
                            );

                            // Short hash
                            let hash_x = origin.x + available_width - 60.0;
                            painter.text(
                                Pos2::new(hash_x, row_y),
                                egui::Align2::LEFT_CENTER,
                                &commit.short_hash,
                                FontId::monospace(11.0),
                                Color32::from_rgb(0x66, 0x66, 0x66),
                            );

                            // Draw detail panel below selected row
                            if self.selected_index == Some(i)
                                && let Some(details) = self.details_cache.get(&commit.hash)
                            {
                                let panel_h = self.detail_panel_height(commit, details);
                                let panel_top = row_y + GRID_Y / 2.0;
                                let panel_rect = Rect::from_min_size(
                                    Pos2::new(origin.x, panel_top),
                                    Vec2::new(available_width, panel_h),
                                );

                                // Panel background
                                painter.rect_filled(
                                    panel_rect,
                                    CornerRadius::ZERO,
                                    Color32::from_rgba_premultiplied(28, 28, 28, 15),
                                );

                                let font = FontId::monospace(DETAIL_FONT_SIZE);
                                let label_color = Color32::from_rgb(0x88, 0x88, 0x88);
                                let value_color = Color32::from_rgb(0xcc, 0xcc, 0xcc);
                                let detail_x = origin.x + graph_width + 16.0;
                                let mut dy = panel_top + DETAIL_PADDING;

                                // Commit hash
                                draw_detail_line(
                                    &painter,
                                    detail_x,
                                    dy,
                                    "Commit:",
                                    &commit.hash,
                                    label_color,
                                    value_color,
                                    &font,
                                );
                                dy += DETAIL_LINE_HEIGHT;

                                // Parent(s)
                                let parents = commit.parent_hashes.join(", ");
                                draw_detail_line(
                                    &painter,
                                    detail_x,
                                    dy,
                                    "Parent:",
                                    &parents,
                                    label_color,
                                    value_color,
                                    &font,
                                );
                                dy += DETAIL_LINE_HEIGHT;

                                // Author
                                let author_str = format!("{} <{}>", commit.author, commit.email);
                                draw_detail_line(
                                    &painter,
                                    detail_x,
                                    dy,
                                    "Author:",
                                    &author_str,
                                    label_color,
                                    value_color,
                                    &font,
                                );
                                dy += DETAIL_LINE_HEIGHT;

                                // Date
                                let date_str = format_timestamp(commit.timestamp);
                                draw_detail_line(
                                    &painter,
                                    detail_x,
                                    dy,
                                    "Date:",
                                    &date_str,
                                    label_color,
                                    value_color,
                                    &font,
                                );
                                dy += DETAIL_LINE_HEIGHT;

                                // Body
                                if !details.body.is_empty() {
                                    dy += DETAIL_LINE_HEIGHT; // blank separator
                                    for line in details.body.lines() {
                                        painter.text(
                                            Pos2::new(detail_x, dy),
                                            egui::Align2::LEFT_TOP,
                                            line,
                                            font.clone(),
                                            value_color,
                                        );
                                        dy += DETAIL_LINE_HEIGHT;
                                    }
                                }

                                // File changes
                                if !details.file_changes.is_empty() {
                                    dy += DETAIL_LINE_HEIGHT; // blank separator

                                    // Separator line
                                    painter.line_segment(
                                        [Pos2::new(detail_x, dy), Pos2::new(detail_x + 400.0, dy)],
                                        Stroke::new(1.0, Color32::from_rgb(0x44, 0x44, 0x44)),
                                    );
                                    dy += DETAIL_LINE_HEIGHT;

                                    for fc in &details.file_changes {
                                        let (badge, badge_color) = match fc.status {
                                            FileStatus::Added => {
                                                ("A", Color32::from_rgb(0x00, 0xd9, 0x0a))
                                            }
                                            FileStatus::Modified => {
                                                ("M", Color32::from_rgb(0xd9, 0x85, 0x00))
                                            }
                                            FileStatus::Deleted => {
                                                ("D", Color32::from_rgb(0xff, 0x00, 0x00))
                                            }
                                            FileStatus::Renamed => {
                                                ("R", Color32::from_rgb(0x00, 0x85, 0xd9))
                                            }
                                        };

                                        // Status badge
                                        painter.text(
                                            Pos2::new(detail_x, dy),
                                            egui::Align2::LEFT_TOP,
                                            badge,
                                            font.clone(),
                                            badge_color,
                                        );

                                        // File path
                                        let path_str = if fc.status == FileStatus::Renamed {
                                            format!("{} → {}", fc.old_path, fc.new_path)
                                        } else {
                                            fc.new_path.clone()
                                        };
                                        painter.text(
                                            Pos2::new(detail_x + 16.0, dy),
                                            egui::Align2::LEFT_TOP,
                                            &path_str,
                                            font.clone(),
                                            value_color,
                                        );

                                        // +N -N stats
                                        if fc.additions > 0 || fc.deletions > 0 {
                                            let stats =
                                                format!("+{} -{}", fc.additions, fc.deletions);
                                            painter.text(
                                                Pos2::new(detail_x + 450.0, dy),
                                                egui::Align2::LEFT_TOP,
                                                &stats,
                                                font.clone(),
                                                Color32::from_rgb(0x88, 0x88, 0x88),
                                            );
                                        }

                                        dy += DETAIL_LINE_HEIGHT;
                                    }
                                }
                            }
                        }
                    });
            });
    }
}

fn draw_detail_line(
    painter: &egui::Painter,
    x: f32,
    y: f32,
    label: &str,
    value: &str,
    label_color: Color32,
    value_color: Color32,
    font: &FontId,
) {
    painter.text(
        Pos2::new(x, y),
        egui::Align2::LEFT_TOP,
        label,
        font.clone(),
        label_color,
    );
    painter.text(
        Pos2::new(x + 60.0, y),
        egui::Align2::LEFT_TOP,
        value,
        font.clone(),
        value_color,
    );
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
