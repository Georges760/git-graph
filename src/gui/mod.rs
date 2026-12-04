//! Desktop frontend built on blit.

mod graph;
pub mod screenshot;

use std::cell::RefCell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::Arc;

use blit::{Constraints, Paint, Sides, Size};
use blit_desktop::{
    Application, Config, DesktopContext, EventLoopProxy, GraphicsBackend, RunError, TaskScope, cpu,
};
use blit_gui::{
    color::Color,
    image::{Image, ImageData, ImageFormat, ImageHandle, ImagePixels},
    path::FramePath,
    rectangle::{FrameRectangle, Rectangle},
    style::{Border, BorderRadius},
    text::{FontId, FrameText, Text, TextOptions, TextOverflow, TextStyle},
};
use blit_gui_widget::{
    interact,
    layout::{Align, Sizing, flex},
    popover::{Popover, PopoverClose, PopoverState},
    scroll::{ScrollList, ScrollListState},
};
use blit_text_parley::parley::{FontFamilyName, fontique::Blob};

use self::graph::{RowPaint, colour, graph_width};
use crate::avatar::{AvatarImage, AvatarLoader, AvatarResult};
use crate::git::{CommitDetails, CommitInfo, FileStatus};
use crate::graph::{GRID_Y, Graph};
use crate::model::{Model, format_timestamp};

const UI_FONT: FontId = FontId(0);
const MONO_FONT: FontId = FontId(1);
const DETAIL_LINE_HEIGHT: f32 = 18.0;
const MENU_ITEM_HEIGHT: f32 = 24.0;
const MENU_MAX_HEIGHT: f32 = 420.0;

/// What the GUI needs from a graphics backend: the window uses blit's CPU
/// renderer, screenshots an offscreen one.
pub trait Graphics:
    GraphicsBackend + Paint<FrameText> + Paint<FrameRectangle> + Paint<FramePath> + Paint<Image>
{
}

impl<G> Graphics for G where
    G: GraphicsBackend + Paint<FrameText> + Paint<FrameRectangle> + Paint<FramePath> + Paint<Image>
{
}

type Ui<'a, G> = blit::Ui<'a, DesktopContext<G>>;

thread_local! {
    /// hands the model to `App::new`, which the event loop calls without arguments
    static STARTUP: RefCell<Option<Model>> = const { RefCell::new(None) };
}

pub fn run(model: Model, title: String) -> Result<(), RunError> {
    STARTUP.with(|startup| *startup.borrow_mut() = Some(model));
    let graphics = cpu::Backend::new(text_system(), cpu::Config::default());
    blit_desktop::run::<App<cpu::Backend>>(Config {
        title,
        width: 1200,
        height: 700,
        context: DesktopContext::new(graphics),
    })
}

/// text layout with embedded fonts, so text renders the same without system font lookup
fn text_system() -> blit_text_parley::Backend {
    let mut text = blit_text_parley::Backend::default();
    let mut register = |data: &'static [u8]| -> Vec<FontFamilyName<'static>> {
        let collection = &mut text.fonts.collection;
        let families: Vec<_> = collection
            .register_fonts(Blob::new(Arc::new(data)), None)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        families
            .into_iter()
            .filter_map(|id| {
                Some(FontFamilyName::Named(
                    collection.family_name(id)?.to_owned().into(),
                ))
            })
            .collect()
    };
    let ui = register(epaint_default_fonts::UBUNTU_LIGHT);
    let mono = register(epaint_default_fonts::HACK_REGULAR);
    let emoji = register(epaint_default_fonts::NOTO_EMOJI_REGULAR);
    text.font(UI_FONT, ui.into_iter().chain(emoji.clone()))
        .font(MONO_FONT, mono.into_iter().chain(emoji))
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

pub struct App<G> {
    model: Model,
    list: ScrollListState,
    branch_menu: PopoverState,
    branch_scroll: ScrollListState,
    avatars: Option<AvatarLoader>,
    /// uploaded avatar per author email; `None` when the author has no avatar
    avatar_images: HashMap<String, Option<ImageHandle>>,
    graphics: PhantomData<G>,
}

enum Action {
    ShowRemote(bool),
    Branch(Option<String>),
}

impl<G: Graphics> App<G> {
    pub fn new(model: Model, avatars: Option<AvatarLoader>) -> Self {
        App {
            model,
            list: ScrollListState::default(),
            branch_menu: PopoverState::new(),
            branch_scroll: ScrollListState::default(),
            avatars,
            avatar_images: HashMap::new(),
            graphics: PhantomData,
        }
    }

    pub fn receive_avatars(&mut self, context: &mut DesktopContext<G>, results: Vec<AvatarResult>) {
        for AvatarResult { email, image } in results {
            let handle = image.and_then(|image| upload_avatar(context, image));
            self.avatar_images.insert(email, handle);
        }
    }

    pub fn ui(&mut self, mut ui: Ui<'_, G>) {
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
            .build(|ui: Ui<'_, G>| top_bar(ui, model, branch_menu, branch_scroll));
        if let Some(action) = action {
            match action {
                Action::ShowRemote(show) => model.set_show_remote_branches(show),
                Action::Branch(branch) => {
                    model.set_selected_branch(branch);
                    *branch_menu = PopoverState::new();
                }
            }
            *list = ScrollListState::default();
        }

        let graph = model.graph.clone();
        let width = graph_width(&graph);
        let model_ref: &Model = model;
        let mut clicked = None;
        let mut rows = ScrollList::new(list)
            .count(model_ref.commits.len())
            .scroll_speed(1.5)
            .minimum_thumb_extent(24.0)
            .begin(root.child().item(flex::item().grow()).clip(0.0));
        while let Some((row, ui)) = rows.next() {
            if commit_row(ui, model_ref, &graph, width, avatar_images, row) {
                clicked = Some(row);
            }
        }
        rows.scrollbar(scroll_track, scroll_thumb);
        if let Some(row) = clicked {
            model.toggle_expanded(row);
        }
    }
}

impl Application for App<cpu::Backend> {
    type Input = ();
    type Graphics = cpu::Backend;
    type Context = DesktopContext<cpu::Backend>;

    fn new(proxy: EventLoopProxy<()>, _: TaskScope<Self>, _: &mut Self::Context) -> Self {
        let model = STARTUP
            .with(|startup| startup.borrow_mut().take())
            .expect("gui::run provides the model");
        let avatars = AvatarLoader::start(model.repo_path(), model.all_commits(), move || {
            let _ = proxy.send_event(());
        });
        App::new(model, Some(avatars))
    }

    // avatar results are drained while building; the event only wakes the loop
    fn input(&mut self, _: ()) {}

    fn build(&mut self, ui: blit::Ui<'_, Self::Context>) {
        self.ui(ui);
    }
}

fn upload_avatar<G: Graphics>(
    context: &mut DesktopContext<G>,
    image: AvatarImage,
) -> Option<ImageHandle> {
    let size = image.size as u32;
    let data = ImageData::new(
        ImagePixels::Owned(image.rgba.into_boxed_slice()),
        ImageFormat::Rgba8,
        size,
        size,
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

/// grows along a row without stretching to the row's height
fn fill_width() -> flex::Item<f32> {
    flex::item().width(Sizing::grow())
}

fn top_bar<G: Graphics>(
    ui: Ui<'_, G>,
    model: &Model,
    menu: &mut PopoverState,
    scroll: &mut ScrollListState,
) -> Option<Action> {
    let mut bar = ui
        .layout(flex::row().gap(12.0).align(Align::Center))
        .pad(Sides::xy(10.0, 6.0));
    bar.insert(Rectangle::new().background(colors::BAR));
    let mut action = None;

    if bar
        .child()
        .build(|ui: Ui<'_, G>| toggle(ui, "Remote branches", model.show_remote_branches))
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
    let mut picked = None;
    Popover::new(menu)
        .y(4.0)
        .width(320.0)
        .height(menu_height)
        .close(PopoverClose::Click)
        .begin(bar.child())
        .trigger(|ui, press, open| button(ui, &format!("{current}  ▾"), open, press))
        .content(|ui| {
            picked = branch_menu(ui, &options, model.selected_branch.as_deref(), scroll);
        });
    if let Some(branch) = picked {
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
fn branch_menu<'a, G: Graphics>(
    ui: Ui<'_, G>,
    options: &[Option<&'a str>],
    selected: Option<&str>,
    scroll: &mut ScrollListState,
) -> Option<Option<&'a str>> {
    let mut menu = ui
        .layout(flex::column().align(Align::Stretch))
        .pad(Sides::all(4.0));
    menu.insert(
        Rectangle::new()
            .background(colors::MENU)
            .border(Border::solid(1.0, colors::BORDER))
            .radius(BorderRadius::all(4.0)),
    );
    let mut picked = None;
    let mut rows = ScrollList::new(scroll)
        .count(options.len())
        .minimum_thumb_extent(16.0)
        .begin(menu.child().item(flex::item().grow()).clip(0.0));
    while let Some((index, mut ui)) = rows.next() {
        let option = options[index];
        let press = ui.interact(interact::press());
        let active = option == selected;
        let mut item = ui
            .layout(flex::row().align(Align::Center))
            .pad(Sides::xy(8.0, 0.0));
        if press.hovered || active {
            item.insert(
                Rectangle::new()
                    .background(if press.hovered {
                        colors::HOVER
                    } else {
                        colors::SELECTED
                    })
                    .radius(BorderRadius::all(3.0)),
            );
        }
        let color = if active {
            colors::TEXT_STRONG
        } else {
            colors::TEXT
        };
        item.child()
            .item(fill_width().height(MENU_ITEM_HEIGHT))
            .layout(flex::row().align(Align::Center))
            .child()
            .item(fill_width())
            .insert(
                Text::new(option.unwrap_or("All"))
                    .style(mono_text(12.0, color))
                    .options(ellipsis()),
            );
        if press.clicked {
            picked = Some(option);
        }
    }
    rows.scrollbar(scroll_track, scroll_thumb);
    picked
}

fn toggle<G: Graphics>(mut ui: Ui<'_, G>, label: &str, on: bool) -> bool {
    let press = ui.interact(interact::press());
    let mut row = ui
        .layout(flex::row().gap(6.0).align(Align::Center))
        .pad(Sides::xy(6.0, 3.0));
    if press.hovered {
        row.insert(
            Rectangle::new()
                .background(colors::HOVER)
                .radius(BorderRadius::all(4.0)),
        );
    }
    let accent = if on {
        colors::ACCENT
    } else {
        colors::TEXT_MUTED
    };
    row.child()
        .item(flex::item().width(12.0).height(12.0))
        .insert(
            Rectangle::new()
                .background(if on {
                    colors::ACCENT
                } else {
                    Color::TRANSPARENT
                })
                .border(Border::solid(1.5, accent))
                .radius(BorderRadius::all(2.0)),
        );
    row.child()
        .insert(Text::new(label).style(ui_text(14.0, colors::TEXT)));
    press.clicked
}

fn button<G: Graphics>(ui: Ui<'_, G>, label: &str, active: bool, press: interact::press::Response) {
    let background = if active || press.active {
        colors::SELECTED
    } else if press.hovered {
        colors::HOVER
    } else {
        colors::MENU
    };
    let mut button = ui
        .layout(flex::row().align(Align::Center))
        .pad(Sides::xy(10.0, 4.0));
    button.insert(
        Rectangle::new()
            .background(background)
            .border(Border::solid(1.0, colors::BORDER))
            .radius(BorderRadius::all(4.0)),
    );
    button
        .child()
        .insert(Text::new(label).style(mono_text(12.0, colors::TEXT)));
}

/// the track sets the scrollbar's thickness
fn scroll_track<G: Graphics>(ui: Ui<'_, G>) {
    let mut ui = ui.constrain(Constraints {
        min: Size::uniform(8.0),
        max: Size::uniform(f32::INFINITY),
    });
    ui.insert(Rectangle::new().background(colors::SCROLL_TRACK));
}

fn scroll_thumb<G: Graphics>(mut ui: Ui<'_, G>, active: bool) {
    ui.insert(
        Rectangle::new()
            .background(if active {
                colors::SCROLL_THUMB_ACTIVE
            } else {
                colors::SCROLL_THUMB
            })
            .radius(BorderRadius::all(4.0)),
    );
}

/// builds one commit row, with its details when expanded; returns whether it was clicked
fn commit_row<G: Graphics>(
    mut ui: Ui<'_, G>,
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
    node.paint(
        RowPaint {
            graph: graph.clone(),
            row,
            previous_expanded: row > 0 && model.expanded == Some(row - 1),
            head: model.is_head(row),
            avatar: avatars.get(&commit.email).cloned().flatten(),
            background,
        }
        .into_paint(),
    );

    {
        let mut line = node
            .child()
            .item(flex::item().height(GRID_Y))
            .layout(flex::row().gap(6.0).align(Align::Center))
            .pad(Sides::new().left(graph_width).right(10.0));

        if let Some(refs) = model.refs.get(&commit.hash) {
            let local = colour(graph.vertex_colours[row]);
            for name in &refs.local_branches {
                line.child()
                    .build(|ui: Ui<'_, G>| label(ui, name, local, true));
            }
            if model.show_remote_branches {
                for name in &refs.remote_branches {
                    line.child()
                        .build(|ui: Ui<'_, G>| label(ui, name, colors::REMOTE, false));
                }
            }
            for name in &refs.tags {
                line.child()
                    .build(|ui: Ui<'_, G>| label(ui, name, colors::TAG, false));
            }
        }

        let message_color = if model.is_head(row) {
            colors::TEXT_STRONG
        } else {
            colors::TEXT
        };
        line.child().item(fill_width()).insert(
            Text::new(&commit.message)
                .style(mono_text(12.0, message_color))
                .options(ellipsis()),
        );
        line.child().item(flex::item().width(150.0)).insert(
            Text::new(&commit.author)
                .style(mono_text(11.0, colors::TEXT_MUTED))
                .options(ellipsis()),
        );
        line.child().item(flex::item().width(120.0)).insert(
            Text::new(&format_timestamp(commit.timestamp))
                .style(mono_text(11.0, colors::TEXT_MUTED)),
        );
        line.child()
            .item(flex::item().width(56.0))
            .insert(Text::new(&commit.short_hash).style(mono_text(11.0, colors::TEXT_DIM)));
    }

    if expanded && let Some(details) = model.details(row) {
        node.child()
            .build(|ui: Ui<'_, G>| details_panel(ui, commit, details, graph_width));
    }
    press.clicked
}

fn label<G: Graphics>(ui: Ui<'_, G>, text: &str, color: Color, filled: bool) {
    let mut badge = ui
        .layout(flex::row().align(Align::Center))
        .pad(Sides::xy(5.0, 1.0));
    let shape = Rectangle::new().radius(BorderRadius::all(3.0));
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

fn details_panel<G: Graphics>(
    ui: Ui<'_, G>,
    commit: &CommitInfo,
    details: &CommitDetails,
    graph_width: f32,
) {
    // the graph keeps drawing on the left, so the panel starts after it
    let mut outer = ui
        .layout(flex::column().align(Align::Stretch))
        .pad(Sides::new().left(graph_width).right(10.0).bottom(8.0));
    let mut panel = outer
        .child()
        .layout(flex::column().align(Align::Stretch))
        .pad(Sides::xy(12.0, 8.0));
    panel.insert(
        Rectangle::new()
            .background(colors::DETAILS)
            .radius(BorderRadius::all(4.0)),
    );

    let line_item = || flex::item().height(DETAIL_LINE_HEIGHT);
    let gap_item = || flex::item().height(DETAIL_LINE_HEIGHT / 2.0);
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
            .item(flex::item().width(64.0))
            .insert(Text::new(name).style(mono_text(11.0, colors::TEXT_MUTED)));
        line.child().item(fill_width()).insert(
            Text::new(&value)
                .style(mono_text(11.0, colors::TEXT))
                .options(ellipsis()),
        );
    }

    if !details.body.is_empty() {
        panel.child().item(gap_item()).insert(());
        for text in details.body.lines() {
            panel
                .child()
                .item(line_item())
                .layout(flex::row().align(Align::Center))
                .child()
                .item(fill_width())
                .insert(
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
            .item(flex::item().height(1.0))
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
                .item(flex::item().width(10.0))
                .insert(Text::new(badge).style(mono_text(11.0, color)));
            line.child().item(fill_width()).insert(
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
