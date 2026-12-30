// SPDX-License-Identifier: MPL-2.0
//! A modal root borrows the active renderer. Keep the parent's last presented
//! picture and surface alive while the event loop drives the child window.
use super::*;

pub(super) struct Parent {
    pub(super) window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}
impl WindowState {
    pub(super) fn sync_panel(
        &mut self,
        el: &ActiveEventLoop,
        instance: &wgpu::Instance,
        title: Option<&str>,
        canvas: [u32; 2],
    ) -> Result<bool> {
        match (title, self.parent.is_some()) {
            (None, false) => return Ok(false),
            (Some(title), true) => {
                self.window.set_title(title);
                return Ok(false);
            }
            (Some(title), false) => {
                let child = Arc::new(
                    el.create_window(
                        Window::default_attributes()
                            .with_title(title)
                            .with_inner_size(winit::dpi::LogicalSize::new(canvas[0], canvas[1]))
                            .with_resizable(true)
                            .with_visible(false),
                    )
                    .context("creating modal panel")?,
                );
                let surface = instance.create_surface(child.clone())?;
                let caps = surface.get_capabilities(&self.renderer.gpu.adapter);
                ensure!(
                    caps.formats.contains(&self.config.format),
                    "panel surface format not supported"
                );
                self.parent = Some(Parent {
                    surface: std::mem::replace(&mut self.surface, surface),
                    window: std::mem::replace(&mut self.window, child),
                    config: self.config.clone(),
                });
            }
            (None, true) => {
                let parent = self.parent.take().unwrap();
                self.surface = parent.surface;
                self.window = parent.window;
                self.config = parent.config;
            }
        }
        let size = self.window.inner_size();
        self.minimized = size.width == 0 || size.height == 0;
        if !self.minimized {
            self.configure_size(size)?;
        }
        // A pending extraction belongs to the previous presentation target.
        self.pending_snapshot = None;
        self.render_snapshot = None;
        self.presented_bitmap = None;
        self.repaint = true;
        if title.is_some() {
            self.window.set_visible(true);
        }
        self.window.focus_window();
        Ok(true)
    }
}
