//! Renders the GUI offscreen to a PNG, to check the UI without a display.
//!
//! `git-graph --screenshot out.png [--size WxH] [--click X,Y]... [path]`

use std::cell::RefCell;
use std::error::Error;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use blit::{Frame, FrameInfo, Input, Modifiers, Point, PointerButton, Size};
use blit_cpu::{Renderer, RendererConfig, Rgba8888, VecBuffer};
use blit_desktop::{DesktopContext, GraphicsBackend, GraphicsError};
use blit_gui::{
    GuiContext, RenderInput, TextSystem,
    image::{ImageData, ImageHandle},
};
use winit::{dpi::PhysicalSize, window::Window};

use super::{App, text_config};
use crate::avatar;
use crate::model::Model;

pub struct Options {
    pub width: u32,
    pub height: u32,
    /// device pixels per logical pixel
    pub scale: f32,
    /// pointer clicks replayed in order, in logical pixels
    pub clicks: Vec<(f32, f32)>,
}

pub fn capture(model: Model, output: &Path, options: &Options) -> Result<(), Box<dyn Error>> {
    let width = (options.width as f32 * options.scale).round() as u32;
    let height = (options.height as f32 * options.scale).round() as u32;
    let pixels = Rc::new(RefCell::new(Vec::new()));
    let backend = Offscreen {
        renderer: Renderer::new(
            VecBuffer::new(width as usize, height as usize),
            RendererConfig::default(),
        ),
        pixels: pixels.clone(),
    };
    let text = TextSystem::new(text_config(), blit_text_parley::Backend::new())?;
    let mut context = DesktopContext::new(GuiContext::new(text), Box::new(backend));
    context.gui.set_scale(options.scale);

    // cached avatars only, so a screenshot never touches the network
    let cached = avatar::load_cached(model.all_commits());
    let mut app = App::new(model, None);
    app.receive_avatars(&mut context, cached);

    let mut driver = Driver {
        app,
        context,
        frame: Frame::default(),
        info: FrameInfo::new(Size::new(options.width as f32, options.height as f32)),
        time: Duration::ZERO,
    };
    driver.settle();
    for &(x, y) in &options.clicks {
        let position = Point::new(x, y);
        let modifiers = Modifiers::NONE;
        let button = PointerButton::Primary;
        driver.step(Input::PointerMove {
            position,
            modifiers,
        });
        driver.step(Input::PointerDown {
            position,
            button,
            modifiers,
        });
        driver.step(Input::PointerUp {
            position,
            button,
            modifiers,
            leave: false,
        });
        driver.settle();
    }

    let Driver {
        mut context,
        mut frame,
        ..
    } = driver;
    frame.paint(&mut context);
    context.graphics.render(context.gui.render_input())?;
    context.gui.finish_frame();

    let rgba: Vec<u8> = pixels
        .borrow()
        .iter()
        .flat_map(|pixel| {
            let [r, g, b, _] = pixel.to_be_bytes();
            [r, g, b, 0xff]
        })
        .collect();
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or("pixel buffer size")?;
    image.save(output)?;
    Ok(())
}

/// builds frames the way the desktop event loop does, without a window
struct Driver {
    app: App,
    context: DesktopContext,
    frame: Frame<DesktopContext>,
    info: FrameInfo<f32>,
    time: Duration,
}

impl Driver {
    fn step(&mut self, input: Input<f32>) {
        self.time += Duration::from_millis(16);
        let app = &mut self.app;
        self.frame.build(
            &mut self.context,
            self.info,
            self.time,
            input,
            |ui: blit_desktop::Ui<'_>| app.ui(ui),
        );
        self.frame.layout(&mut self.context);
    }

    /// runs frames until nothing is pending, such as scroll measurement or animations
    fn settle(&mut self) {
        for _ in 0..30 {
            self.step(Input::None);
            if !self.frame.has_pending_redraw() {
                break;
            }
        }
    }
}

struct Offscreen {
    renderer: Renderer<VecBuffer<Rgba8888>>,
    /// raw `Rgba8888` pixels of the last rendered frame
    pixels: Rc<RefCell<Vec<u32>>>,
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

    fn render(&mut self, input: RenderInput<'_>) -> Result<bool, GraphicsError> {
        self.renderer.render(input, 0);
        let mut pixels = self.pixels.borrow_mut();
        pixels.clear();
        pixels.extend(
            self.renderer
                .buffer()
                .pixels()
                .iter()
                .map(|pixel| pixel.raw()),
        );
        Ok(true)
    }
}
