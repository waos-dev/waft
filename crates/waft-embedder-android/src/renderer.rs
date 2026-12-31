//! What draws a view's pictures: valo's context on Waft's device, and the fragment programs
//! prepared on it. It holds the most graphics memory of what a view has, the multisample scratch
//! its pictures are drawn through at the window's size, so a view has one only while it draws: made
//! at its first drawn frame, and dropped with its window, or once its frames have been left undrawn
//! for a while (`view_drawing.rs`).
//!
//! The invariant a later editor must keep: the programs prepared are the context's and go with it,
//! or a context made again would be taken to have prepared them.

use waft_embedder::{Picture, PreparedPrograms};

use crate::gpu::Gpu;

pub(crate) struct Renderer {
    context: valo::Context,
    prepared_programs: PreparedPrograms,
}

impl Renderer {
    /// A renderer on `gpu`'s device, which leaves characters that have no face blank.
    pub(crate) fn new(gpu: &Gpu) -> Renderer {
        let mut context = valo::Context::new(gpu.device.clone(), gpu.queue.clone());
        context.set_hide_missing_glyphs(true);
        Renderer {
            context,
            prepared_programs: PreparedPrograms::new(),
        }
    }

    /// Prepares the fragment programs made since the last call, for targets of `format`, which
    /// must be the format of every target rendered into.
    pub(crate) fn prepare_programs(&mut self, format: wgpu::TextureFormat) {
        self.prepared_programs
            .prepare_new(|effect| self.context.prepare_runtime_effect(effect, format));
    }

    /// Renders `picture` into `target`.
    pub(crate) fn render(&mut self, picture: &Picture, target: &valo::RenderTarget) {
        self.context.render(picture, target);
    }

    /// Presents `frame`, rendered into.
    pub(crate) fn present(&self, frame: valo::SurfaceFrame) {
        self.context.present(frame);
    }
}
