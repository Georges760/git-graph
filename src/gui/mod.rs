//! Desktop frontend built on blit.

mod graph;
pub mod screenshot;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use blit::Sides;
use blit_desktop::{Application, Config, DesktopContext, EventLoopProxy, Root, RunError, Ui, cpu};
use blit_gui::{
    BoundsClip, Family, FontData, FontStack, TextConfig,
    atom::Rectangle,
    color::Color,
    image::{ImageData, ImageFormat, ImageHandle, ImagePixels},
    style::{Border, BorderRadius},
    text::{FontId, TextOptions, TextOverflow, TextStyle},
};
use blit_gui_widgets::{
    Popover, PopoverClose, PopoverState, ScrollState, Text, UniformList, VirtualList,
    VirtualListState, interact,
    layout::{Align, Sizing, absolute, flex},
};

use self::graph::{RowGraph, colour, graph_width};
use crate::avatar::{AvatarImage, AvatarLoader, AvatarResult};
use crate::git::{CommitDetails, CommitInfo, FileStatus};
use crate::graph::{GRID_Y, Graph};
use crate::model::{Model, format_timestamp};

const UI_FONT: FontId = FontId(0);
const MONO_FONT: FontId = FontId(1);
const DETAIL_LINE_HEIGHT: f32 = 18.0;
const MENU_ITEM_HEIGHT: f32 = 24.0;
const MENU_MAX_HEIGHT: f32 = 420.0;

thread_local! {
    /// hands the model to `App::new`, which the event loop calls without arguments
    static STARTUP: RefCell<Option<Model>> = const { RefCell::new(None) };
}

pub fn run(model: Model, title: String) -> Result<(), RunError> {
    STARTUP.with(|startup| *startup.borrow_mut() = Some(model));
    blit_desktop::run::<App>(Config {
        title,
        width: 1200,
        height: 700,
        text_config: text_config(),
        text: blit_text_parley::Backend::new(),
        graphics: Box::new(cpu::Backend::new(cpu::Config::default())),
    })
}

/// embedded fonts, so text renders the same without system font lookup
fn text_config() -> TextConfig {
    let emoji = || Family::embedded([FontData::Static(epaint_default_fonts::NOTO_EMOJI_REGULAR)]);
    TextConfig {
        fonts: vec![
            FontStack {
                id: UI_FONT,
                families: vec![
                    Family::embedded([FontData::Static(epaint_default_fonts::UBUNTU_LIGHT)]),
                    emoji(),
                ],
            },
            FontStack {
                id: MONO_FONT,
                families: vec![
                    Family::embedded([FontData::Static(epaint_default_fonts::HACK_REGULAR)]),
                    emoji(),
                ],
            },
        ],
        text_cache_capacity: 1024 * 1024,
        layout_cache_capacity: 2 * 1024 * 1024,
    }
}

mod colors {
    use blit_gui::color::Color;

    pub const BACKGROUND: Color = Color::rgb(0x1e, 0x1e, 0x1e);
    pub const BAR: Color = Color::rgb(0x25, 0x25, 0x26);
    pub const MENU: Color = Color::rgb(0x2b, 0x2b, 0x2c);
    pub const BORDER: Color = Color::rgb(0x3c, 0x3c, 0x3c);
    pub const HOVER: Color = Color::rgb(0x2a, 0x2a, 0x2b);
    pub const SELECTED: Color = Color::rgb(0x2c, 0x30, 0x35);
    pub const DETAILS: Color = Color::rgb(0x24, 0x27, 0x2b);
    pub const ACCENT: Color = Color::rgb(0x00, 0x85, 0xd9);
    pub const TEXT_STRONG: Color = Color::WHITE;
    pub const TEXT: Color = Color::rgb(0xcc, 0xcc, 0xcc);
    pub const TEXT_MUTED: Color = Color::rgb(0x88, 0x88, 0x88);
    pub const TEXT_DIM: Color = Color::rgb(0x66, 0x66, 0x66);
    pub const REMOTE: Color = Color::rgb(0x60, 0x60, 0x90);
    pub const TAG: Color = Color::rgb(0x80, 0x80, 0x20);
    pub const ADDED: Color = Color::rgb(0x00, 0xd9, 0x0a);
    pub const MODIFIED: Color = Color::rgb(0xd9, 0x85, 0x00);
    pub const DELETED: Color = Color::rgb(0xff, 0x00, 0x00);
    pub const RENAMED: Color = Color::rgb(0x00, 0x85, 0xd9);
    pub const SCROLL_TRACK: Color = Color::rgb(0x25, 0x25, 0x26);
    pub const SCROLL_THUMB: Color = Color::rgb(0x45, 0x45, 0x47);
    pub const SCROLL_THUMB_ACTIVE: Color = Color::rgb(0x66, 0x66, 0x68);
}

pub struct App {
    model: Model,
    list: VirtualListState,
    branch_menu: PopoverState,
    branch_scroll: ScrollState,
    avatars: Option<AvatarLoader>,
    /// uploaded avatar per author email; `None` when the author has no avatar
    avatar_images: HashMap<String, Option<ImageHandle>>,
}

enum Action {
    ShowRemote(bool),
    Branch(Option<String>),
}

impl App {
    pub fn new(model: Model, avatars: Option<AvatarLoader>) -> Self {
        App {
            model,
            list: VirtualListState::default(),
            branch_menu: PopoverState::new(),
            branch_scroll: ScrollState::new(),
            avatars,
            avatar_images: HashMap::new(),
        }
    }

    pub fn receive_avatars(&mut self, context: &mut DesktopContext, results: Vec<AvatarResult>) {
        for AvatarResult { email, image } in results {
            let handle = image.and_then(|image| upload_avatar(context, image));
            self.avatar_images.insert(email, handle);
        }
    }

    pub fn ui(&mut self, mut ui: Ui<'_>) {
        if let Some(loader) = &mut self.avatars {
            let results = loader.drain();
            if !results.is_empty() {
                self.receive_avatars(ui.context_mut(), results);
            }
        }

        let App {
            model,
            list,
            branch_menu,
            branch_scroll,
            avatar_images,
            ..
        } = self;

        let mut root = ui.layout(flex::column().align(Align::Stretch));
        root.insert(Rectangle::new().background(colors::BACKGROUND));

        let action = root
            .child()
            .build(|ui: Ui<'_>| top_bar(ui, model, branch_menu, branch_scroll));
        if let Some(action) = action {
            match action {
                Action::ShowRemote(show) => model.set_show_remote_branches(show),
                Action::Branch(branch) => {
                    model.set_selected_branch(branch);
                    *branch_menu = PopoverState::new();
                }
            }
            *list = VirtualListState::default();
        }

        let graph = model.graph.clone();
        let width = graph_width(&graph);
        let model_ref: &Model = model;
        let mut clicked = None;
        root.child().item(flex::item().grow()).build(
            VirtualList::new(list)
                .count(Some(model_ref.commits.len()))
                .scroll_speed(1.5)
                .inertia_friction(4.0)
                .scrollbar_thickness(8.0)
                .minimum_thumb_extent(24.0)
                .clip(BoundsClip)
                .build_scrollbar(
                    |ui: Ui<'_>, row: usize| {
                        if commit_row(ui, model_ref, &graph, width, avatar_images, row) {
                            clicked = Some(row);
                        }
                    },
                    scroll_track,
                    scroll_thumb,
                ),
        );
        if let Some(row) = clicked {
            model.toggle_expanded(row);
        }
    }
}

impl Application for App {
    type Input = ();

    fn new(proxy: EventLoopProxy<()>, _: Root<Self>, _: &mut DesktopContext) -> Self {
        let model = STARTUP
            .with(|startup| startup.borrow_mut().take())
            .expect("gui::run provides the model");
        let avatars = AvatarLoader::start(model.repo_path(), model.all_commits(), move || {
            let _ = proxy.send_event(());
        });
        App::new(model, Some(avatars))
    }

    // avatar results are drained while rendering; the event only wakes the loop
    fn input(&mut self, _: ()) {}

    fn render(&mut self, ui: Ui<'_>) {
        self.ui(ui);
    }
}

fn upload_avatar(context: &mut DesktopContext, image: AvatarImage) -> Option<ImageHandle> {
    let data = ImageData::new(
        ImagePixels::Owned(image.rgba.into_boxed_slice()),
        ImageFormat::Rgba8,
        image.size,
        image.size,
    );
    context.create_image(data).ok()
}

fn ui_text(size: f32, color: Color) -> TextStyle<'static> {
    TextStyle::new().font(UI_FONT).size(size).color(color)
}

fn mono_text(size: f32, color: Color) -> TextStyle<'static> {
    TextStyle::new().font(MONO_FONT).size(size).color(color)
}

fn ellipsis() -> TextOptions {
    TextOptions::new().overflow(TextOverflow::Ellipsis)
}

fn top_bar(
    ui: Ui<'_>,
    model: &Model,
    menu: &mut PopoverState,
    scroll: &mut ScrollState,
) -> Option<Action> {
    let mut bar = ui.layout(
        flex::row()
            .padding(Sides::xy(10.0, 6.0))
            .gap(12.0)
            .align(Align::Center),
    );
    bar.insert(Rectangle::new().background(colors::BAR));
    let mut action = None;

    if bar
        .child()
        .build(|ui: Ui<'_>| toggle(ui, "Remote branches", model.show_remote_branches))
    {
        action = Some(Action::ShowRemote(!model.show_remote_branches));
    }

    bar.child()
        .insert(Text::new("Branch").style(ui_text(14.0, colors::TEXT_MUTED)));

    let current = model.selected_branch.as_deref().unwrap_or("All");
    let options: Vec<Option<&str>> = std::iter::once(None)
        .chain(
            model
                .visible_branches()
                .map(|branch| Some(branch.name.as_str())),
        )
        .collect();
    let menu_height = (options.len() as f32 * MENU_ITEM_HEIGHT + 8.0).min(MENU_MAX_HEIGHT);
    let picked = bar.child().build(
        Popover::new(menu)
            .y(4.0)
            .width(absolute::Sizing::fixed(320.0))
            .height(absolute::Sizing::fixed(menu_height))
            .close(PopoverClose::Click)
            .trigger(|ui, press, open| {
                button(ui, &format!("{current}  ▾"), open, press);
            })
            .content(|ui: Ui<'_>| {
                branch_menu(ui, &options, model.selected_branch.as_deref(), scroll)
            }),
    );
    if let Some(Some(branch)) = picked {
        action = Some(Action::Branch(branch.map(str::to_owned)));
    }

    bar.child().item(flex::item().grow()).insert(());
    bar.child().insert(
        Text::new(format_args!("{} commits", model.commits.len()))
            .style(ui_text(13.0, colors::TEXT_MUTED)),
    );
    action
}

/// returns the picked option: `Some(None)` for every branch
fn branch_menu<'a>(
    ui: Ui<'_>,
    options: &[Option<&'a str>],
    selected: Option<&str>,
    scroll: &mut ScrollState,
) -> Option<Option<&'a str>> {
    let mut menu = ui.layout(
        flex::column()
            .padding(Sides::all(4.0))
            .align(Align::Stretch),
    );
    menu.insert(
        Rectangle::new()
            .background(colors::MENU)
            .border(Border::solid(1.0, colors::BORDER))
            .radius(BorderRadius::uniform(4.0)),
    );
    let mut picked = None;
    menu.child().item(flex::item().grow()).build(
        UniformList::new(scroll, options.iter().copied())
            .item_extent(MENU_ITEM_HEIGHT)
            .scrollbar_thickness(6.0)
            .minimum_thumb_extent(16.0)
            .clip(BoundsClip)
            .build_scrollbar(
                |mut ui: Ui<'_>, option: Option<&'a str>| {
                    let press = ui.interact(interact::press());
                    let label = option.unwrap_or("All");
                    let active = option == selected;
                    let mut item = ui.layout(
                        flex::row()
                            .padding(Sides::xy(8.0, 0.0))
                            .align(Align::Center),
                    );
                    if press.hovered || active {
                        item.insert(
                            Rectangle::new()
                                .background(if press.hovered {
                                    colors::HOVER
                                } else {
                                    colors::SELECTED
                                })
                                .radius(BorderRadius::uniform(3.0)),
                        );
                    }
                    let color = if active {
                        colors::TEXT_STRONG
                    } else {
                        colors::TEXT
                    };
                    item.child()
                        .item(flex::item().width(Sizing::grow()))
                        .insert(
                            Text::new(label)
                                .style(mono_text(12.0, color))
                                .options(ellipsis()),
                        );
                    if press.clicked {
                        picked = Some(option);
                    }
                },
                scroll_track,
                scroll_thumb,
            ),
    );
    picked
}

fn toggle(mut ui: Ui<'_>, label: &str, on: bool) -> bool {
    let press = ui.interact(interact::press());
    let mut row = ui.layout(
        flex::row()
            .gap(6.0)
            .padding(Sides::xy(6.0, 3.0))
            .align(Align::Center),
    );
    if press.hovered {
        row.insert(
            Rectangle::new()
                .background(colors::HOVER)
                .radius(BorderRadius::uniform(4.0)),
        );
    }
    let accent = if on {
        colors::ACCENT
    } else {
        colors::TEXT_MUTED
    };
    row.child().item(flex::item().fixed(12.0, 12.0)).insert(
        Rectangle::new()
            .background(if on {
                colors::ACCENT
            } else {
                Color::TRANSPARENT
            })
            .border(Border::solid(1.5, accent))
            .radius(BorderRadius::uniform(2.0)),
    );
    row.child()
        .insert(Text::new(label).style(ui_text(14.0, colors::TEXT)));
    press.clicked
}

fn button(ui: Ui<'_>, label: &str, active: bool, press: interact::press::Response) {
    let background = if active || press.active {
        colors::SELECTED
    } else if press.hovered {
        colors::HOVER
    } else {
        colors::MENU
    };
    let mut button = ui.layout(
        flex::row()
            .padding(Sides::xy(10.0, 4.0))
            .align(Align::Center),
    );
    button.insert(
        Rectangle::new()
            .background(background)
            .border(Border::solid(1.0, colors::BORDER))
            .radius(BorderRadius::uniform(4.0)),
    );
    button
        .child()
        .insert(Text::new(label).style(mono_text(12.0, colors::TEXT)));
}

fn scroll_track(mut ui: Ui<'_>) {
    ui.insert(Rectangle::new().background(colors::SCROLL_TRACK));
}

fn scroll_thumb(mut ui: Ui<'_>, active: bool) {
    ui.insert(
        Rectangle::new()
            .background(if active {
                colors::SCROLL_THUMB_ACTIVE
            } else {
                colors::SCROLL_THUMB
            })
            .radius(BorderRadius::uniform(4.0)),
    );
}

/// builds one commit row, with its details when expanded; returns whether it was clicked
fn commit_row(
    mut ui: Ui<'_>,
    model: &Model,
    graph: &Rc<Graph>,
    graph_width: f32,
    avatars: &HashMap<String, Option<ImageHandle>>,
    row: usize,
) -> bool {
    let commit = &model.commits[row];
    let expanded = model.expanded == Some(row);
    // not clipped to the row: graph segments overlap the row above to hide seams
    let press = ui.interact(interact::press());
    let background = if expanded {
        colors::SELECTED
    } else if press.hovered {
        colors::HOVER
    } else {
        colors::BACKGROUND
    };

    let mut node = ui.layout(flex::column().align(Align::Stretch));
    node.insert(Rectangle::new().background(background));
    node.insert(RowGraph {
        graph: graph.clone(),
        row,
        previous_expanded: row > 0 && model.expanded == Some(row - 1),
        head: model.is_head(row),
        avatar: avatars
            .get(&commit.email)
            .and_then(Option::as_ref)
            .map(ImageHandle::id),
        background,
    });

    {
        let mut line = node
            .child()
            .item(flex::item().height(Sizing::fixed(GRID_Y)))
            .layout(
                flex::row()
                    .padding(Sides::new().left(graph_width).right(10.0))
                    .gap(6.0)
                    .align(Align::Center),
            );

        if let Some(refs) = model.refs.get(&commit.hash) {
            let local = colour(graph.vertex_colours[row]);
            for name in &refs.local_branches {
                line.child()
                    .build(|ui: Ui<'_>| label(ui, name, local, true));
            }
            if model.show_remote_branches {
                for name in &refs.remote_branches {
                    line.child()
                        .build(|ui: Ui<'_>| label(ui, name, colors::REMOTE, false));
                }
            }
            for name in &refs.tags {
                line.child()
                    .build(|ui: Ui<'_>| label(ui, name, colors::TAG, false));
            }
        }

        let message_color = if model.is_head(row) {
            colors::TEXT_STRONG
        } else {
            colors::TEXT
        };
        line.child()
            .item(flex::item().width(Sizing::grow()))
            .insert(
                Text::new(&commit.message)
                    .style(mono_text(12.0, message_color))
                    .options(ellipsis()),
            );
        line.child()
            .item(flex::item().width(Sizing::fixed(150.0)))
            .insert(
                Text::new(&commit.author)
                    .style(mono_text(11.0, colors::TEXT_MUTED))
                    .options(ellipsis()),
            );
        line.child()
            .item(flex::item().width(Sizing::fixed(120.0)))
            .insert(
                Text::new(&format_timestamp(commit.timestamp))
                    .style(mono_text(11.0, colors::TEXT_MUTED)),
            );
        line.child()
            .item(flex::item().width(Sizing::fixed(56.0)))
            .insert(Text::new(&commit.short_hash).style(mono_text(11.0, colors::TEXT_DIM)));
    }

    if expanded && let Some(details) = model.details(row) {
        node.child()
            .build(|ui: Ui<'_>| details_panel(ui, commit, details, graph_width));
    }
    press.clicked
}

fn label(ui: Ui<'_>, text: &str, color: Color, filled: bool) {
    let mut badge = ui.layout(
        flex::row()
            .padding(Sides::xy(5.0, 1.0))
            .align(Align::Center),
    );
    let shape = Rectangle::new().radius(BorderRadius::uniform(3.0));
    badge.insert(if filled {
        shape.background(color)
    } else {
        shape.border(Border::solid(1.0, color))
    });
    let text_color = if filled { Color::WHITE } else { color };
    badge
        .child()
        .insert(Text::new(text).style(mono_text(11.0, text_color)));
}

fn details_panel(ui: Ui<'_>, commit: &CommitInfo, details: &CommitDetails, graph_width: f32) {
    // the graph keeps drawing on the left, so the panel starts after it
    let mut outer = ui.layout(
        flex::column()
            .padding(Sides::new().left(graph_width).right(10.0).bottom(8.0))
            .align(Align::Stretch),
    );
    let mut panel = outer.child().layout(
        flex::column()
            .padding(Sides::xy(12.0, 8.0))
            .align(Align::Stretch),
    );
    panel.insert(
        Rectangle::new()
            .background(colors::DETAILS)
            .radius(BorderRadius::uniform(4.0)),
    );

    let line_item = || flex::item().height(Sizing::fixed(DETAIL_LINE_HEIGHT));
    let gap_item = || flex::item().height(Sizing::fixed(DETAIL_LINE_HEIGHT / 2.0));
    for (name, value) in [
        ("Commit:", commit.hash.clone()),
        ("Parent:", commit.parent_hashes.join(", ")),
        ("Author:", format!("{} <{}>", commit.author, commit.email)),
        ("Date:", format_timestamp(commit.timestamp)),
    ] {
        let mut line = panel
            .child()
            .item(line_item())
            .layout(flex::row().align(Align::Center));
        line.child()
            .item(flex::item().width(Sizing::fixed(64.0)))
            .insert(Text::new(name).style(mono_text(11.0, colors::TEXT_MUTED)));
        line.child()
            .item(flex::item().width(Sizing::grow()))
            .insert(
                Text::new(&value)
                    .style(mono_text(11.0, colors::TEXT))
                    .options(ellipsis()),
            );
    }

    if !details.body.is_empty() {
        panel.child().item(gap_item()).insert(());
        for text in details.body.lines() {
            panel.child().item(line_item()).insert(
                Text::new(text)
                    .style(mono_text(11.0, colors::TEXT))
                    .options(ellipsis()),
            );
        }
    }

    if !details.file_changes.is_empty() {
        panel.child().item(gap_item()).insert(());
        panel
            .child()
            .item(flex::item().height(Sizing::fixed(1.0)))
            .insert(Rectangle::new().background(colors::BORDER));
        panel.child().item(gap_item()).insert(());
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
            let mut line = panel
                .child()
                .item(line_item())
                .layout(flex::row().gap(8.0).align(Align::Center));
            line.child()
                .item(flex::item().width(Sizing::fixed(10.0)))
                .insert(Text::new(badge).style(mono_text(11.0, color)));
            line.child()
                .item(flex::item().width(Sizing::grow()))
                .insert(
                    Text::new(&path)
                        .style(mono_text(11.0, colors::TEXT))
                        .options(ellipsis()),
                );
            if change.additions > 0 || change.deletions > 0 {
                line.child().insert(
                    Text::new(format_args!("+{} -{}", change.additions, change.deletions))
                        .style(mono_text(11.0, colors::TEXT_MUTED)),
                );
            }
        }
    }
}
