//! Renders the GUI offscreen to a PNG, to check the UI without a display.
//!
//! `git-graph --screenshot out.png [--size WxH] [--scale N] [--click X,Y]... [path]`

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use blit::input::{Input, Modifiers, MouseButton};
use blit::{FrameInfo, HasFrameStore, LogicalRect, Paint, Point, Size, Tree};
use blit_cpu::{Renderer, RendererConfig, Rgba8888, VecBuffer};
use blit_desktop::{DesktopContext, GraphicsBackend, GraphicsError};
use blit_gui::{
    image::{ImageData, ImageHandle},
    style::BorderRadius,
    text::TextSystem,
};
use blit_profile::FrameProfiler;
use winit::{dpi::PhysicalSize, window::Window};

use super::{App, text_system};
use crate::avatar;
use crate::model::Model;

pub struct Options {
    pub width: u32,
    pub height: u32,
    /// device pixels per logical pixel
    pub scale: f32,
    /// mouse clicks replayed in order, in logical pixels
    pub clicks: Vec<(f32, f32)>,
}

pub fn capture(model: Model, output: &Path, options: &Options) -> Result<(), Box<dyn Error>> {
    let width = (options.width as f32 * options.scale).round() as u32;
    let height = (options.height as f32 * options.scale).round() as u32;
    let renderer = Renderer::new(
        VecBuffer::new(width as usize, height as usize),
        Box::new(text_system()),
        RendererConfig::default(),
    );
    let mut context = DesktopContext::new(Offscreen { renderer });
    context.graphics.set_scale(options.scale);

    // cached avatars only, so a screenshot never touches the network
    let cached = avatar::load_cached(model.all_commits());
    let mut app = App::new(model, None);
    app.receive_avatars(&mut context, cached);

    let mut driver = Driver {
        app,
        context,
        tree: Tree::default(),
        info: FrameInfo::new(Size::new(options.width as f32, options.height as f32)),
        time: Duration::ZERO,
    };
    driver.settle()?;
    for &(x, y) in &options.clicks {
        let position = Point::new(x, y);
        let modifiers = Modifiers::NONE;
        let button = MouseButton::Primary;
        driver.frame(Input::MouseMove {
            position,
            modifiers,
        })?;
        driver.frame(Input::MouseDown {
            position,
            button,
            modifiers,
        })?;
        driver.frame(Input::MouseUp {
            position,
            button,
            modifiers,
            leave: false,
        })?;
        driver.settle()?;
    }

    let rgba: Vec<u8> = driver
        .context
        .graphics
        .renderer
        .buffer()
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let [r, g, b, _] = pixel.raw().to_be_bytes();
            [r, g, b, 0xff]
        })
        .collect();
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or("pixel buffer size")?;
    image.save(output)?;
    Ok(())
}

/// runs whole frames the way the desktop event loop does, without a window
struct Driver {
    app: App<Offscreen>,
    context: DesktopContext<Offscreen>,
    tree: Tree<DesktopContext<Offscreen>>,
    info: FrameInfo<f32>,
    time: Duration,
}

impl Driver {
    fn frame(&mut self, input: Input<f32>) -> Result<(), GraphicsError> {
        self.time += Duration::from_millis(16);
        self.context.graphics.reset_frame();
        let app = &mut self.app;
        self.tree.build(
            &mut self.context,
            self.info,
            self.time,
            input,
            |ui: blit::Ui<'_, _>| app.ui(ui),
        );
        self.tree.layout(&mut self.context);
        self.tree.paint(
            &mut self.context,
            |cx, area, radius| cx.graphics.push_clip(area, radius),
            |cx| cx.graphics.pop_clip(),
        );
        let desktop = &mut self.context;
        desktop
            .graphics
            .render(&mut desktop.profiler, Instant::now())?;
        Ok(())
    }

    /// runs frames until nothing is pending, such as scroll measurement or animations
    fn settle(&mut self) -> Result<(), GraphicsError> {
        for _ in 0..30 {
            self.frame(Input::None)?;
            if !self.tree.has_pending_redraw() {
                break;
            }
        }
        Ok(())
    }
}

/// blit's CPU renderer drawing into memory instead of a window
pub struct Offscreen {
    renderer: Renderer<VecBuffer<Rgba8888>>,
}

impl blit::Context for Offscreen {
    type Scalar = f32;
}

impl HasFrameStore for Offscreen {
    fn store(&self) -> &blit::FrameStore {
        self.renderer.store()
    }

    fn store_mut(&mut self) -> blit::FrameStoreMut<'_> {
        self.renderer.store_mut()
    }
}

impl<T> Paint<T> for Offscreen
where
    Renderer<VecBuffer<Rgba8888>>: Paint<T>,
{
    fn paint(&mut self, bounds: LogicalRect, command: &T) {
        self.renderer.paint(bounds, command);
    }
}

impl blit_gui::Context for Offscreen {
    fn text(&mut self) -> &mut dyn TextSystem {
        self.renderer.text()
    }
}

impl GraphicsBackend for Offscreen {
    fn create_image(&mut self, data: ImageData) -> Result<ImageHandle, GraphicsError> {
        Ok(self.renderer.create_image(data))
    }

    fn resume(&mut self, _: Arc<Window>) -> Result<(), GraphicsError> {
        Ok(())
    }

    fn suspend(&mut self) {}

    fn resize(&mut self, _: PhysicalSize<u32>) -> Result<(), GraphicsError> {
        Ok(())
    }

    fn set_scale(&mut self, scale: f32) {
        self.renderer.set_scale(scale);
    }

    fn push_clip(&mut self, area: LogicalRect, radius: BorderRadius) {
        self.renderer.push_clip(area, radius);
    }

    fn pop_clip(&mut self) {
        self.renderer.pop_clip();
    }

    fn reset_frame(&mut self) {
        self.renderer.reset_frame();
    }

    fn render(&mut self, _: &mut FrameProfiler, _: Instant) -> Result<bool, GraphicsError> {
        // age 0: the buffer contents are unknown, so everything is redrawn
        self.renderer.render(0);
        Ok(true)
    }
}
