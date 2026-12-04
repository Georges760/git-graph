//! Terminal frontend built on blit.
//!
//! Needs a terminal with the kitty keyboard protocol (kitty, Ghostty, foot,
//! WezTerm, recent Alacritty), which blit's terminal runner relies on.

mod graph;

use std::io;
use std::rc::Rc;
use std::time::Duration;

use blit::input::{Input, Key, KeyInput, Modifiers};
use blit::{Constraints, FrameInfo, KeyboardEvent, Sides, Size, Tree};
use blit_tui::{
    RendererConfig, Session, TuiContext, TuiRenderer, Ui,
    color::Color,
    interact,
    layout::{Align, Sizing, flex},
    text::{Text, TextAttributes, TextOptions, TextOverflow},
    widgets::block::Block,
};
use blit_widget::scroll::{ScrollList, ScrollListState};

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

type ListState = ScrollListState<i32>;

pub fn run(model: Model, repo_name: String) -> io::Result<()> {
    let mut app = App::new(model, repo_name);
    let mut context = TuiContext::default();
    let mut session = Session::new()?;
    while session.pump(&mut context, |ui: Ui<'_>| app.ui(ui))? {}
    Ok(())
}

/// Renders the TUI offscreen after replaying `keys`, and returns the screen as text.
///
/// Keys are `up`, `down`, `pgup`, `pgdn`, `home`, `end`, `enter`, `esc`, or text
/// typed as one input (`jj` is two presses delivered together).
pub fn snapshot(
    model: Model,
    repo_name: String,
    columns: u16,
    rows: u16,
    keys: &[String],
) -> String {
    let mut app = App::new(model, repo_name);
    let mut context = TuiContext::new(TuiRenderer::new(
        RendererConfig::new().columns(columns).rows(rows),
    ));
    let info = FrameInfo::new(Size::new(i32::from(columns), i32::from(rows)));
    let mut tree = Tree::<TuiContext>::default();
    let mut time = Duration::ZERO;
    let mut step = |tree: &mut Tree<TuiContext>, context: &mut TuiContext, input: Input<i32>| {
        time += Duration::from_millis(16);
        tree.build(context, info, time, input, |ui: Ui<'_>| app.ui(ui));
        tree.layout(context);
    };
    for input in std::iter::once(Input::None).chain(keys.iter().map(|key| parse_key(key))) {
        step(&mut tree, &mut context, input);
        for _ in 0..30 {
            if !tree.has_pending_redraw() {
                break;
            }
            step(&mut tree, &mut context, Input::None);
        }
    }
    context.renderer.begin_frame();
    tree.paint(
        &mut context,
        |cx, area, _| cx.renderer.push_clip(area),
        |cx| cx.renderer.pop_clip(),
    );
    context.renderer.end_frame();
    context.renderer.plain_text()
}

fn parse_key(key: &str) -> Input<i32> {
    let named = match key {
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "pgup" => Key::PageUp,
        "pgdn" => Key::PageDown,
        "home" => Key::Home,
        "end" => Key::End,
        "enter" => Key::Enter,
        "esc" => Key::Escape,
        text => return Input::Text(text.into()),
    };
    Input::Key(KeyInput {
        key: named,
        modifiers: Modifiers::NONE,
        pressed: true,
        repeat: false,
    })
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

/// up to this many keys typed together are handled, in order
const MAX_KEYS: usize = 8;

/// the actions for one keyboard event: the terminal merges text typed between
/// two frames (key repeat) into one event
type Actions = [Option<Action>; MAX_KEYS];

fn map_key(event: KeyboardEvent<'_>) -> Option<Actions> {
    let mut actions = [None; MAX_KEYS];
    match event {
        KeyboardEvent::Text(text) => {
            for (slot, character) in actions.iter_mut().zip(text.chars()) {
                *slot = match character {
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
                };
            }
        }
        KeyboardEvent::Key(KeyInput {
            key,
            modifiers,
            pressed: true,
            ..
        }) => {
            actions[0] = match key {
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
            };
        }
        KeyboardEvent::Key(_) => {}
    }
    actions.iter().any(Option::is_some).then_some(actions)
}

/// branch picker state; option 0 is every branch
struct Picker {
    cursor: usize,
    scroll: ListState,
}

struct App {
    model: Model,
    repo_name: String,
    cursor: usize,
    list: ListState,
    /// commit rows visible in the list, as of the last frame
    list_rows: i32,
    details: ListState,
    picker: Option<Picker>,
}

impl App {
    fn new(model: Model, repo_name: String) -> Self {
        App {
            model,
            repo_name,
            cursor: 0,
            list: ListState::default(),
            list_rows: 1,
            details: ListState::default(),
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

    /// returns whether the app should quit
    fn apply(&mut self, action: Action) -> bool {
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
                Action::Quit => return true,
                _ => {}
            }
            return false;
        }

        let last = self.model.commits.len().saturating_sub(1);
        let page = (self.list_rows.max(2) - 1) as usize;
        let moved = match action {
            Action::Up => self.move_cursor(self.cursor.saturating_sub(1)),
            Action::Down => self.move_cursor((self.cursor + 1).min(last)),
            Action::PageUp => self.move_cursor(self.cursor.saturating_sub(page)),
            Action::PageDown => self.move_cursor((self.cursor + page).min(last)),
            Action::Top => self.move_cursor(0),
            Action::Bottom => self.move_cursor(last),
            Action::Enter => {
                self.model.toggle_expanded(self.cursor);
                self.details = ListState::default();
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
                    scroll: ListState::default(),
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
                self.details.scroll_by(-1);
                false
            }
            Action::DetailsDown => {
                self.details.scroll_by(1);
                false
            }
            Action::Quit => return true,
        };
        if moved {
            self.reveal_cursor();
        }
        false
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
            self.details = ListState::default();
        }
        true
    }

    /// scrolls just enough to show the cursor
    fn reveal_cursor(&mut self) {
        let rows = self.list_rows.max(1) as usize;
        let (first, _) = self.list.position();
        if self.cursor < first {
            self.list.jump_to(self.cursor, 0);
        } else if self.cursor >= first + rows {
            self.list.jump_to(self.cursor + 1 - rows, 0);
        }
    }

    fn reset_list(&mut self) {
        self.cursor = 0;
        self.list = ListState::default();
        self.details = ListState::default();
    }

    fn ui(&mut self, mut ui: Ui<'_>) {
        let screen = ui.screen();
        if let Some(actions) = ui.interact(interact::keyboard(map_key)) {
            for action in actions.into_iter().flatten() {
                if self.apply(action) {
                    ui.context_mut().quit = true;
                    return;
                }
            }
        }

        let mut root = ui.layout(flex::column().align(Align::Stretch));
        root.child()
            .item(flex::item().height(1))
            .build(|ui: Ui<'_>| header(ui, &self.model, &self.repo_name));

        if let Some(picker) = &mut self.picker {
            let options = std::iter::once(None)
                .chain(
                    self.model
                        .visible_branches()
                        .map(|branch| Some(branch.name.as_str())),
                )
                .collect::<Vec<_>>();
            let selected = self.model.selected_branch.as_deref();
            let mut rows = ScrollList::new(&mut picker.scroll)
                .count(options.len())
                .minimum_thumb_extent(1)
                .begin(root.child().item(flex::item().grow()).clip(0));
            while let Some((index, ui)) = rows.next() {
                let option = options[index];
                let mut line = ui.layout(flex::row()).pad(Sides::new().left(2));
                if index == picker.cursor {
                    line.insert(Block::new().background(colors::CURSOR));
                }
                let marker = if option == selected { "● " } else { "  " };
                let color = if index == picker.cursor {
                    colors::TEXT_STRONG
                } else {
                    colors::TEXT
                };
                line.child().insert(
                    Text::new(format_args!("{marker}{}", option.unwrap_or("All branches")))
                        .color(color),
                );
            }
            rows.scrollbar(scroll_track, scroll_thumb);
        } else {
            let details = self.model.expanded.and_then(|row| {
                Some(detail_lines(
                    &self.model.commits[row],
                    self.model.details(row)?,
                ))
            });
            let details_height = details.as_ref().map_or(0, |lines| {
                (lines.len() as i32).min((screen.height * 2 / 5).max(6))
            });
            self.list_rows = screen.height - 2 - details_height;

            let graph = self.model.graph.clone();
            let cursor = self.cursor;
            let wide = screen.width >= 110;
            let model = &self.model;
            let mut clicked = None;
            let mut rows = ScrollList::new(&mut self.list)
                .count(model.commits.len())
                .minimum_thumb_extent(1)
                .begin(root.child().item(flex::item().grow()).clip(0));
            while let Some((row, ui)) = rows.next() {
                if commit_row(ui, model, &graph, row == cursor, wide, row) {
                    clicked = Some(row);
                }
            }
            rows.scrollbar(scroll_track, scroll_thumb);

            if let Some(lines) = &details {
                details_pane(
                    root.child().item(flex::item().height(details_height)),
                    lines,
                    &mut self.details,
                );
            }

            // the list was built before the click moved the cursor
            if let Some(row) = clicked
                && self.move_cursor(row)
            {
                root.request_frame();
            }
        }

        root.child()
            .item(flex::item().height(1))
            .build(|ui: Ui<'_>| footer(ui, self.picker.is_some()));
    }
}

fn header(ui: Ui<'_>, model: &Model, repo_name: &str) {
    let mut bar = ui.layout(flex::row().gap(2)).pad(Sides::xy(1, 0));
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
    let mut bar = ui.layout(flex::row()).pad(Sides::xy(1, 0));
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

/// the track sets the scrollbar's thickness
fn scroll_track(ui: Ui<'_>) {
    let mut ui = ui.constrain(Constraints {
        min: Size::uniform(1),
        max: Size::uniform(<i32 as blit::Scalar>::UNBOUNDED),
    });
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
    let mut line = ui
        .layout(flex::row().gap(1))
        .pad(Sides::new().left(1).right(1));
    if cursor {
        line.insert(Block::new().background(colors::CURSOR));
    } else if press.hovered {
        line.insert(Block::new().background(colors::HOVER));
    }

    {
        let mut cells = line
            .child()
            .item(flex::item().width(graph_width(graph)).height(1));
        cells.paint(
            RowGraph {
                graph: graph.clone(),
                row,
                head: model.is_head(row),
            }
            .into_paint(),
        );
    }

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
        line.child().item(flex::item().width(18)).insert(
            Text::new(&commit.author)
                .color(colors::TEXT_MUTED)
                .options(ellipsis()),
        );
    }
    line.child()
        .item(flex::item().width(16))
        .insert(Text::new(&format_timestamp(commit.timestamp)).color(colors::TEXT_MUTED));
    line.child()
        .item(flex::item().width(7))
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

fn details_pane(mut ui: Ui<'_>, lines: &[DetailLine], scroll: &mut ListState) {
    ui.insert(Block::new().background(colors::DETAILS));
    let mut rows = ScrollList::new(scroll)
        .count(lines.len())
        .minimum_thumb_extent(1)
        .begin(ui.clip(0));
    while let Some((index, ui)) = rows.next() {
        let mut row = ui
            .layout(flex::row().gap(1))
            .pad(Sides::new().left(2).right(1));
        match &lines[index] {
            DetailLine::Field(name, value) => {
                row.child()
                    .item(flex::item().width(8))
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
            DetailLine::Blank => row.child().item(flex::item().height(1)).insert(()),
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
    }
    rows.scrollbar(scroll_track, scroll_thumb);
}
