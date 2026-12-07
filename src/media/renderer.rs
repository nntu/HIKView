//! OpenGL FBO + texture management for `eframe`/`egui` (`glow` backend).
//!
//! Renders `MpvRenderContext` into an offscreen FBO and exposes an `egui::TextureId`
//! without any `GPU -> CPU -> GPU` frame copies in application code.

use std::sync::Arc;

use eframe::egui;
use eframe::glow::{self, HasContext};

use super::mpv::{MpvError, MpvRenderContext};

/// RAII OpenGL FBO tile bound to an `egui::TextureId`.
pub struct GlVideoTile {
    gl: Arc<glow::Context>,
    fbo: glow::Framebuffer,
    texture_id: egui::TextureId,
    width: i32,
    height: i32,
}

impl GlVideoTile {
    pub fn new(frame: &mut eframe::Frame, width: i32, height: i32) -> Result<Self, String> {
        let gl = frame
            .gl()
            .ok_or_else(|| "eframe glow context unavailable".to_string())?
            .clone();
        let w = width.max(64);
        let h = height.max(64);

        let (fbo, texture) = create_fbo_and_texture(&gl, w, h)?;
        let texture_id = frame.register_native_glow_texture(texture);

        Ok(Self {
            gl,
            fbo,
            texture_id,
            width: w,
            height: h,
        })
    }

    pub fn texture_id(&self) -> egui::TextureId {
        self.texture_id
    }

    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    /// Resizes the backing texture/FBO only when dimensions change significantly.
    pub fn ensure_size(
        &mut self,
        frame: &mut eframe::Frame,
        width: i32,
        height: i32,
    ) -> Result<(), String> {
        let w = width.max(64);
        let h = height.max(64);
        if (self.width - w).abs() < 4 && (self.height - h).abs() < 4 {
            return Ok(());
        }

        // SAFETY: Active GL thread; delete old FBO before creating new attachment.
        unsafe {
            self.gl.delete_framebuffer(self.fbo);
        }
        let (fbo, texture) = create_fbo_and_texture(&self.gl, w, h)?;
        self.fbo = fbo;
        self.texture_id = frame.register_native_glow_texture(texture);
        self.width = w;
        self.height = h;
        Ok(())
    }

    /// Renders `render_ctx` into this tile's FBO and restores prior GL framebuffer/viewport state.
    pub fn render(&self, render_ctx: &MpvRenderContext) -> Result<(), MpvError> {
        // SAFETY: Called on the UI/GL thread with active `glow` context; saves and restores
        // `DRAW_FRAMEBUFFER_BINDING` and `VIEWPORT` around `mpv_render_context_render`.
        unsafe {
            let prev_fbo = self.gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
            let mut prev_viewport = [0_i32; 4];
            self.gl
                .get_parameter_i32_slice(glow::VIEWPORT, &mut prev_viewport);

            let raw_fbo = self.fbo.0.get() as libc::c_int;
            render_ctx.render_to_fbo(raw_fbo, self.width, self.height)?;

            let restored_fbo =
                std::num::NonZeroU32::new(prev_fbo as u32).map(glow::NativeFramebuffer);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, restored_fbo);
            self.gl.viewport(
                prev_viewport[0],
                prev_viewport[1],
                prev_viewport[2],
                prev_viewport[3],
            );
        }
        Ok(())
    }
}

impl Drop for GlVideoTile {
    fn drop(&mut self) {
        // SAFETY: `eframe` owns and frees `glow::Texture` via `register_native_glow_texture`;
        // we only delete our FBO handle on drop.
        unsafe {
            self.gl.delete_framebuffer(self.fbo);
        }
    }
}

fn create_fbo_and_texture(
    gl: &glow::Context,
    width: i32,
    height: i32,
) -> Result<(glow::Framebuffer, glow::Texture), String> {
    // SAFETY: Active GL context on UI thread; creates RGBA8 texture and attaches to FBO.
    unsafe {
        let prev_fbo = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
        let texture = gl
            .create_texture()
            .map_err(|e| format!("gl create_texture failed: {e}"))?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);

        let fbo = gl
            .create_framebuffer()
            .map_err(|e| format!("gl create_framebuffer failed: {e}"))?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        let restored_fbo = std::num::NonZeroU32::new(prev_fbo as u32).map(glow::NativeFramebuffer);
        gl.bind_framebuffer(glow::FRAMEBUFFER, restored_fbo);

        if status != glow::FRAMEBUFFER_COMPLETE {
            gl.delete_framebuffer(fbo);
            gl.delete_texture(texture);
            return Err(format!("incomplete framebuffer status: 0x{status:x}"));
        }

        Ok((fbo, texture))
    }
}
