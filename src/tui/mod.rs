//! Terminal frontend built on blit.
//!
//! Needs a terminal with the kitty keyboard protocol (kitty, Ghostty, foot,
//! WezTerm, recent Alacritty), which blit's terminal runner relies on.

mod graph;

use std::io;
use std::rc::Rc;
use std::time::Duration;

use blit::{Frame, FrameInfo, Input, Key, KeyInput, KeyboardEvent, Modifiers, Sides, Size};
use blit_tui::{
    BoundsClip, RendererConfig, Session, TuiContext, TuiRenderer, Ui,
    atom::Block,
    color::Color,
    interact,
    layout::{Align, Sizing, flex},
    text::{TextAttributes, TextOptions, TextOverflow},
    widget::{ScrollState, Text, UniformList},
};

use self::graph::{RowGraph, colour, graph_width};
use crate::git::{CommitDetails, CommitInfo, FileStatus};
use crate::graph::Graph;
use crate::model::{Model, format_timestamp};

mod colors {
    use blit_tui::color::Color;

    pub const BAR: Color = Color::Rgb(0x25, 0x25, 0x26);
    pub const CURSOR: Color = Color::Rgb(0x2c, 0x33, 0x3d);
    pub const HOVER: Color = Color::Rgb(0x26, 0x28, 0x2b);
    pub const DETAILS: Color = Color::Rgb(0x1f, 0x22, 0x26);
    pub const TEXT_STRONG: Color = Color::Rgb(0xff, 0xff, 0xff);
    pub const TEXT: Color = Color::Rgb(0xcc, 0xcc, 0xcc);
    pub const TEXT_MUTED: Color = Color::Rgb(0x88, 0x88, 0x88);
    pub const TEXT_DIM: Color = Color::Rgb(0x66, 0x66, 0x66);
    pub const ACCENT: Color = Color::Rgb(0x00, 0x85, 0xd9);
    pub const REMOTE: Color = Color::Rgb(0x80, 0x80, 0xc0);
    pub const TAG: Color = Color::Rgb(0xc0, 0xc0, 0x40);
    pub const ADDED: Color = Color::Rgb(0x00, 0xd9, 0x0a);
    pub const MODIFIED: Color = Color::Rgb(0xd9, 0x85, 0x00);
    pub const DELETED: Color = Color::Rgb(0xff, 0x40, 0x40);
    pub const RENAMED: Color = Color::Rgb(0x00, 0x85, 0xd9);
    pub const SCROLL_TRACK: Color = Color::Rgb(0x25, 0x25, 0x26);
    pub const SCROLL_THUMB: Color = Color::Rgb(0x55, 0x55, 0x58);
}

pub fn run(model: Model, repo_name: String) -> io::Result<()> {
    let mut app = App::new(model, repo_name);
    let mut context = TuiContext::default();
    let mut session = Session::new()?;
    while session.pump(&mut context, |ui: Ui<'_>| app.ui(ui))? {}
    Ok(())
}

/// Renders the TUI offscreen after replaying `keys`, and returns the screen as text.
///
/// Keys are single characters or `up`, `down`, `pgup`, `pgdn`, `home`, `end`, `enter`, `esc`.
pub fn snapshot(
    model: Model,
    repo_name: String,
    columns: u16,
    rows: u16,
    keys: &[String],
) -> Result<String, String> {
    let inputs = keys
        .iter()
        .map(|key| parse_key(key))
        .collect::<Result<Vec<_>, _>>()?;
    let mut app = App::new(model, repo_name);
    let mut context = TuiContext::new(TuiRenderer::new(
        RendererConfig::new().columns(columns).rows(rows),
    ));
    let info = FrameInfo::new(Size::new(i32::from(columns), i32::from(rows)));
    let mut frame = Frame::<TuiContext>::default();
    let mut time = Duration::ZERO;
    let mut step = |frame: &mut Frame<TuiContext>, context: &mut TuiContext, input: Input<i32>| {
        time += Duration::from_millis(16);
        frame.build(context, info, time, input, |ui: Ui<'_>| app.ui(ui));
        frame.layout(context);
    };
    for input in std::iter::once(Input::None).chain(inputs) {
        step(&mut frame, &mut context, input);
        for _ in 0..30 {
            if !frame.has_pending_redraw() {
                break;
            }
            step(&mut frame, &mut context, Input::None);
        }
    }
    context.begin_paint();
    frame.paint(&mut context);
    context.finish_paint();
    Ok(context.renderer().plain_text())
}

fn parse_key(key: &str) -> Result<Input<i32>, String> {
    let named = match key {
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "pgup" => Key::PageUp,
        "pgdn" => Key::PageDown,
        "home" => Key::Home,
        "end" => Key::End,
        "enter" => Key::Enter,
        "esc" => Key::Escape,
        _ => {
            let mut chars = key.chars();
            return match (chars.next(), chars.next()) {
                (Some(character), None) => Ok(Input::Text(character)),
                _ => Err(format!("unknown key {key}")),
            };
        }
    };
    Ok(Input::Key(KeyInput {
        key: named,
        modifiers: Modifiers::NONE,
        pressed: true,
        repeat: false,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Enter,
    Escape,
    Branches,
    Remotes,
    DetailsUp,
    DetailsDown,
    Quit,
}

fn map_key(event: KeyboardEvent) -> Option<Action> {
    match event {
        KeyboardEvent::Text(character) => match character {
            'j' => Some(Action::Down),
            'k' => Some(Action::Up),
            'g' => Some(Action::Top),
            'G' => Some(Action::Bottom),
            'J' => Some(Action::DetailsDown),
            'K' => Some(Action::DetailsUp),
            'b' => Some(Action::Branches),
            'r' => Some(Action::Remotes),
            'q' => Some(Action::Quit),
            _ => None,
        },
        KeyboardEvent::Key(KeyInput {
            key,
            modifiers,
            pressed: true,
            ..
        }) => match key {
            Key::ArrowDown => Some(Action::Down),
            Key::ArrowUp => Some(Action::Up),
            Key::PageDown => Some(Action::PageDown),
            Key::PageUp => Some(Action::PageUp),
            Key::Home => Some(Action::Top),
            Key::End => Some(Action::Bottom),
            Key::Enter => Some(Action::Enter),
            Key::Escape => Some(Action::Escape),
            Key::Character('c') if modifiers.control() => Some(Action::Quit),
            Key::Character('d') if modifiers.control() => Some(Action::PageDown),
            Key::Character('u') if modifiers.control() => Some(Action::PageUp),
            _ => None,
        },
        KeyboardEvent::Key(_) => None,
    }
}

/// branch picker state; option 0 is every branch
struct Picker {
    cursor: usize,
    scroll: ScrollState,
}

struct App {
    model: Model,
    repo_name: String,
    cursor: usize,
    list: ScrollState,
    details: ScrollState,
    picker: Option<Picker>,
}

impl App {
    fn new(model: Model, repo_name: String) -> Self {
        App {
            model,
            repo_name,
            cursor: 0,
            list: ScrollState::new(),
            details: ScrollState::new(),
            picker: None,
        }
    }

    /// branch filter options: `None` is every branch
    fn branch_options(&self) -> Vec<Option<String>> {
        std::iter::once(None)
            .chain(
                self.model
                    .visible_branches()
                    .map(|branch| Some(branch.name.clone())),
            )
            .collect()
    }

    fn apply(&mut self, action: Action, quit: &mut bool) {
        if let Some(picker) = &mut self.picker {
            let count = self.model.visible_branches().count() + 1;
            match action {
                Action::Up => picker.cursor = picker.cursor.saturating_sub(1),
                Action::Down => picker.cursor = (picker.cursor + 1).min(count - 1),
                Action::Top => picker.cursor = 0,
                Action::Bottom => picker.cursor = count - 1,
                Action::Enter => {
                    let index = picker.cursor;
                    let choice = self.branch_options().swap_remove(index);
                    self.picker = None;
                    self.model.set_selected_branch(choice);
                    self.reset_list();
                }
                Action::Escape | Action::Branches => self.picker = None,
                Action::Quit => *quit = true,
                _ => {}
            }
            return;
        }

        let last = self.model.commits.len().saturating_sub(1);
        let page = (self.list.viewport_extent.max(2) - 1) as usize;
        let moved = match action {
            Action::Up => self.move_cursor(self.cursor.saturating_sub(1)),
            Action::Down => self.move_cursor((self.cursor + 1).min(last)),
            Action::PageUp => self.move_cursor(self.cursor.saturating_sub(page)),
            Action::PageDown => self.move_cursor((self.cursor + page).min(last)),
            Action::Top => self.move_cursor(0),
            Action::Bottom => self.move_cursor(last),
            Action::Enter => {
                self.model.toggle_expanded(self.cursor);
                self.details = ScrollState::new();
                false
            }
            Action::Escape => {
                self.model.expanded = None;
                false
            }
            Action::Branches => {
                let current = self.model.selected_branch.clone();
                let cursor = self
                    .branch_options()
                    .iter()
                    .position(|option| *option == current);
                self.picker = Some(Picker {
                    cursor: cursor.unwrap_or(0),
                    scroll: ScrollState::new(),
                });
                false
            }
            Action::Remotes => {
                self.model
                    .set_show_remote_branches(!self.model.show_remote_branches);
                self.reset_list();
                false
            }
            Action::DetailsUp => {
                self.details.scroll_by(-1, None);
                false
            }
            Action::DetailsDown => {
                self.details.scroll_by(1, None);
                false
            }
            Action::Quit => {
                *quit = true;
                false
            }
        };
        if moved {
            self.reveal_cursor();
        }
    }

    /// returns whether the cursor moved
    fn move_cursor(&mut self, row: usize) -> bool {
        if row == self.cursor || self.model.commits.is_empty() {
            return false;
        }
        self.cursor = row;
        // the details pane follows the cursor while it is open
        if self.model.expanded.is_some() {
            self.model.toggle_expanded(row);
            self.details = ScrollState::new();
        }
        true
    }

    fn reveal_cursor(&mut self) {
        let viewport = self.list.viewport_extent.max(1);
        let cursor = self.cursor as i32;
        let offset = self.list.offset;
        if cursor < offset {
            self.list.scroll_to(cursor, None);
        } else if cursor >= offset + viewport {
            self.list.scroll_to(cursor - viewport + 1, None);
        }
    }

    fn reset_list(&mut self) {
        self.cursor = 0;
        self.list = ScrollState::new();
        self.details = ScrollState::new();
    }

    fn ui(&mut self, mut ui: Ui<'_>) {
        let screen = ui.screen();
        let action = ui.interact(interact::keyboard(map_key));
        let mut quit = false;
        if let Some(action) = action {
            self.apply(action, &mut quit);
        }
        if quit {
            ui.context_mut().quit();
            return;
        }

        let mut root = ui.layout(flex::column().align(Align::Stretch));
        root.child()
            .item(flex::item().height(Sizing::fixed(1)))
            .build(|ui: Ui<'_>| header(ui, &self.model, &self.repo_name));

        if let Some(picker) = &mut self.picker {
            let options = std::iter::once(None)
                .chain(
                    self.model
                        .visible_branches()
                        .map(|branch| Some(branch.name.as_str())),
                )
                .collect::<Vec<_>>();
            let cursor = picker.cursor;
            let selected = self.model.selected_branch.as_deref();
            root.child().item(flex::item().grow()).build(
                UniformList::new(&mut picker.scroll, options.into_iter().enumerate())
                    .item_extent(1)
                    .scrollbar_thickness(1)
                    .minimum_thumb_extent(1)
                    .clip(BoundsClip)
                    .build_scrollbar(
                        |ui: Ui<'_>, (index, option): (usize, Option<&str>)| {
                            let mut line = ui.layout(flex::row().padding(Sides::new().left(2)));
                            if index == cursor {
                                line.insert(Block::new().background(colors::CURSOR));
                            }
                            let marker = if option == selected { "● " } else { "  " };
                            line.child().insert(
                                Text::new(format_args!(
                                    "{marker}{}",
                                    option.unwrap_or("All branches")
                                ))
                                .color(if index == cursor {
                                    colors::TEXT_STRONG
                                } else {
                                    colors::TEXT
                                }),
                            );
                        },
                        scroll_track,
                        scroll_thumb,
                    ),
            );
        } else {
            let graph = self.model.graph.clone();
            let cursor = self.cursor;
            let wide = screen.width >= 110;
            let model = &self.model;
            let mut clicked = None;
            root.child().item(flex::item().grow()).build(
                UniformList::new(&mut self.list, 0..model.commits.len())
                    .item_extent(1)
                    .scrollbar_thickness(1)
                    .minimum_thumb_extent(1)
                    .clip(BoundsClip)
                    .build_scrollbar(
                        |ui: Ui<'_>, row: usize| {
                            if commit_row(ui, model, &graph, row == cursor, wide, row) {
                                clicked = Some(row);
                            }
                        },
                        scroll_track,
                        scroll_thumb,
                    ),
            );

            if let Some(row) = model.expanded
                && let Some(details) = model.details(row)
            {
                let lines = detail_lines(&model.commits[row], details);
                let height = (lines.len() as i32).min((screen.height * 2 / 5).max(6));
                root.child()
                    .item(flex::item().height(Sizing::fixed(height)))
                    .build(|ui: Ui<'_>| details_pane(ui, &lines, &mut self.details));
            }

            // the list was built before the click moved the cursor
            if let Some(row) = clicked
                && self.move_cursor(row)
            {
                root.request_frame();
            }
        }

        root.child()
            .item(flex::item().height(Sizing::fixed(1)))
            .build(|ui: Ui<'_>| footer(ui, self.picker.is_some()));
    }
}

fn header(ui: Ui<'_>, model: &Model, repo_name: &str) {
    let mut bar = ui.layout(flex::row().gap(2).padding(Sides::xy(1, 0)));
    bar.insert(Block::new().background(colors::BAR));
    bar.child().insert(
        Text::new(repo_name)
            .color(colors::TEXT_STRONG)
            .attributes(TextAttributes::BOLD),
    );
    bar.child().insert(
        Text::new(format_args!(
            "branch: {}",
            model.selected_branch.as_deref().unwrap_or("all")
        ))
        .color(colors::ACCENT),
    );
    bar.child().insert(
        Text::new(if model.show_remote_branches {
            "remotes: shown"
        } else {
            "remotes: hidden"
        })
        .color(colors::TEXT_MUTED),
    );
    bar.child()
        .item(flex::item().width(Sizing::grow()))
        .insert(());
    bar.child().insert(
        Text::new(format_args!("{} commits", model.commits.len())).color(colors::TEXT_MUTED),
    );
}

fn footer(ui: Ui<'_>, picking: bool) {
    let mut bar = ui.layout(flex::row().padding(Sides::xy(1, 0)));
    bar.insert(Block::new().background(colors::BAR));
    let hints = if picking {
        "↑↓ choose · enter select · esc cancel"
    } else {
        "↑↓/jk move · pgup/pgdn page · enter details · J/K scroll details · b branch · r remotes · q quit"
    };
    bar.child().item(flex::item().width(Sizing::grow())).insert(
        Text::new(hints)
            .color(colors::TEXT_MUTED)
            .options(ellipsis()),
    );
}

fn ellipsis() -> TextOptions {
    TextOptions::new().overflow(TextOverflow::Ellipsis)
}

fn scroll_track(mut ui: Ui<'_>) {
    ui.insert(Block::new().background(colors::SCROLL_TRACK));
}

fn scroll_thumb(mut ui: Ui<'_>, _active: bool) {
    ui.insert(Block::new().background(colors::SCROLL_THUMB));
}

/// builds one commit line; returns whether it was clicked
fn commit_row(
    mut ui: Ui<'_>,
    model: &Model,
    graph: &Rc<Graph>,
    cursor: bool,
    wide: bool,
    row: usize,
) -> bool {
    let commit = &model.commits[row];
    let press = ui.interact(interact::press());
    let mut line = ui.layout(flex::row().gap(1).padding(Sides::new().left(1).right(1)));
    if cursor {
        line.insert(Block::new().background(colors::CURSOR));
    } else if press.hovered {
        line.insert(Block::new().background(colors::HOVER));
    }

    line.child()
        .item(flex::item().width(Sizing::fixed(graph_width(graph))))
        .insert(RowGraph {
            graph: graph.clone(),
            row,
            head: model.is_head(row),
        });

    if let Some(refs) = model.refs.get(&commit.hash) {
        let local = colour(graph.vertex_colours[row]);
        for name in &refs.local_branches {
            line.child().insert(
                Text::new(format_args!("[{name}]"))
                    .color(local)
                    .attributes(TextAttributes::BOLD),
            );
        }
        if model.show_remote_branches {
            for name in &refs.remote_branches {
                line.child()
                    .insert(Text::new(format_args!("({name})")).color(colors::REMOTE));
            }
        }
        for name in &refs.tags {
            line.child()
                .insert(Text::new(format_args!("<{name}>")).color(colors::TAG));
        }
    }

    let message = if model.is_head(row) || cursor {
        colors::TEXT_STRONG
    } else {
        colors::TEXT
    };
    line.child()
        .item(flex::item().width(Sizing::grow()))
        .insert(
            Text::new(&commit.message)
                .color(message)
                .options(ellipsis()),
        );
    if wide {
        line.child()
            .item(flex::item().width(Sizing::fixed(18)))
            .insert(
                Text::new(&commit.author)
                    .color(colors::TEXT_MUTED)
                    .options(ellipsis()),
            );
    }
    line.child()
        .item(flex::item().width(Sizing::fixed(16)))
        .insert(Text::new(&format_timestamp(commit.timestamp)).color(colors::TEXT_MUTED));
    line.child()
        .item(flex::item().width(Sizing::fixed(7)))
        .insert(Text::new(&commit.short_hash).color(colors::TEXT_DIM));
    press.clicked
}

enum DetailLine {
    Field(&'static str, String),
    Text(String),
    Blank,
    File {
        badge: &'static str,
        color: Color,
        path: String,
        stats: Option<String>,
    },
}

fn detail_lines(commit: &CommitInfo, details: &CommitDetails) -> Vec<DetailLine> {
    let mut lines = vec![
        DetailLine::Field("commit", commit.hash.clone()),
        DetailLine::Field("parents", commit.parent_hashes.join(", ")),
        DetailLine::Field("author", format!("{} <{}>", commit.author, commit.email)),
        DetailLine::Field("date", format_timestamp(commit.timestamp)),
    ];
    if !details.body.is_empty() {
        lines.push(DetailLine::Blank);
        lines.extend(
            details
                .body
                .lines()
                .map(|line| DetailLine::Text(line.to_owned())),
        );
    }
    if !details.file_changes.is_empty() {
        lines.push(DetailLine::Blank);
        for change in &details.file_changes {
            let (badge, color) = match change.status {
                FileStatus::Added => ("A", colors::ADDED),
                FileStatus::Modified => ("M", colors::MODIFIED),
                FileStatus::Deleted => ("D", colors::DELETED),
                FileStatus::Renamed => ("R", colors::RENAMED),
            };
            let path = if change.status == FileStatus::Renamed {
                format!("{} → {}", change.old_path, change.new_path)
            } else {
                change.new_path.clone()
            };
            let stats = (change.additions > 0 || change.deletions > 0)
                .then(|| format!("+{} -{}", change.additions, change.deletions));
            lines.push(DetailLine::File {
                badge,
                color,
                path,
                stats,
            });
        }
    }
    lines
}

fn details_pane(mut ui: Ui<'_>, lines: &[DetailLine], scroll: &mut ScrollState) {
    ui.insert(Block::new().background(colors::DETAILS));
    ui.build(
        UniformList::new(scroll, lines.iter())
            .item_extent(1)
            .scrollbar_thickness(1)
            .minimum_thumb_extent(1)
            .clip(BoundsClip)
            .build_scrollbar(
                |ui: Ui<'_>, line: &DetailLine| {
                    let mut row =
                        ui.layout(flex::row().gap(1).padding(Sides::new().left(2).right(1)));
                    match line {
                        DetailLine::Field(name, value) => {
                            row.child()
                                .item(flex::item().width(Sizing::fixed(8)))
                                .insert(Text::new(*name).color(colors::TEXT_MUTED));
                            row.child()
                                .item(flex::item().width(Sizing::grow()))
                                .insert(Text::new(value).color(colors::TEXT).options(ellipsis()));
                        }
                        DetailLine::Text(text) => {
                            row.child()
                                .item(flex::item().width(Sizing::grow()))
                                .insert(Text::new(text).color(colors::TEXT).options(ellipsis()));
                        }
                        DetailLine::Blank => row.child().insert(()),
                        DetailLine::File {
                            badge,
                            color,
                            path,
                            stats,
                        } => {
                            row.child().insert(Text::new(*badge).color(*color));
                            row.child()
                                .item(flex::item().width(Sizing::grow()))
                                .insert(Text::new(path).color(colors::TEXT).options(ellipsis()));
                            if let Some(stats) = stats {
                                row.child()
                                    .insert(Text::new(stats).color(colors::TEXT_MUTED));
                            }
                        }
                    }
                },
                scroll_track,
                scroll_thumb,
            ),
    );
}
