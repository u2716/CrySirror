// SPDX-License-Identifier: MPL-2.0
//! Linux client-side decorations. GTK renders a cached title strip, while
//! winit retains the native window, pointer serials and move/resize gestures.
#![allow(unsafe_code)]
use crysirror_wgpu::Gpu;
use std::{
    ffi::{CStr, CString, c_char},
    time::{Duration, Instant},
};
use winit::{
    event::{ElementState, MouseButton, WindowEvent},
    window::{CursorIcon, ResizeDirection, Window},
};

unsafe extern "C" {
    fn cs_gtk_menu(persistent: i32);
    fn cs_gtk_command() -> *const c_char;
    fn cs_gtk_close();
    fn cs_gtk_error(message: *const c_char);
    fn cs_gtk_restart() -> i32;
    fn cs_gtk_reveal(path: *const c_char) -> i32;
    fn cs_gtk_header(
        bytes: *mut u8,
        width: i32,
        height: i32,
        title: *const c_char,
        hover: i32,
        dark: i32,
        maximized: i32,
    );
}

pub fn menu(persistent: bool) {
    // SAFETY: GTK is initialized and pumped on the winit thread.
    unsafe { cs_gtk_menu(persistent as i32) }
}
pub fn poll() -> Option<&'static str> {
    // SAFETY: only static, NUL-terminated command IDs cross the bridge.
    unsafe {
        let p = cs_gtk_command();
        if p.is_null() {
            None
        } else {
            CStr::from_ptr(p).to_str().ok()
        }
    }
}
pub fn close() {
    unsafe { cs_gtk_close() }
}
pub fn error(message: &str) {
    let text = CString::new(message).unwrap_or_default();
    // SAFETY: GTK copies this message while the main thread lends it.
    unsafe { cs_gtk_error(text.as_ptr()) }
}
pub fn restart_confirmed() -> bool {
    unsafe { cs_gtk_restart() != 0 }
}

use crate::header_hit::{Hit, hit};
#[derive(Default)]
pub struct Header {
    pub enabled: bool,
    pub title: String,
    pub(crate) hover: Hit,
    pressed: Option<Hit>,
    last_click: Option<Instant>,
    texture: Option<wgpu::Texture>,
    strip: Option<(String, i32, bool, bool, wgpu::Texture)>,
}
pub enum Event {
    Game,
    Consumed,
    Close,
}
impl Header {
    pub fn height(&self, window: &Window) -> u32 {
        (36. * window.scale_factor()).round().clamp(24., 144.) as u32
    }
    pub fn over(&self) -> bool {
        self.hover != Hit::Game
    }
    pub fn event(
        &mut self,
        window: &Window,
        size: [u32; 2],
        top: u32,
        event: &WindowEvent,
    ) -> Event {
        use ResizeDirection::*;
        if top == 0 || matches!(event, WindowEvent::Focused(false)) {
            self.hover = Hit::Game;
            self.pressed = None;
            return Event::Game;
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let next = hit(size, top, position.x, position.y, window.is_maximized());
                if next != self.hover {
                    self.hover = next;
                    let icon = match next {
                        Hit::Edge(North | South) => CursorIcon::NsResize,
                        Hit::Edge(West | East) => CursorIcon::EwResize,
                        Hit::Edge(NorthEast | SouthWest) => CursorIcon::NeswResize,
                        Hit::Edge(NorthWest | SouthEast) => CursorIcon::NwseResize,
                        Hit::Button(_) => CursorIcon::Pointer,
                        _ => CursorIcon::Default,
                    };
                    if self.over() {
                        window.set_cursor_visible(true);
                    }
                    window.set_cursor(icon);
                    window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.hover = Hit::Game;
                window.request_redraw();
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Pressed,
                ..
            } if self.over() => {
                self.pressed = Some(self.hover);
                match self.hover {
                    Hit::Edge(dir) => {
                        let _ = window.drag_resize_window(dir);
                    }
                    Hit::Title => {
                        let now = Instant::now();
                        if self
                            .last_click
                            .take()
                            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(400))
                        {
                            window.set_maximized(!window.is_maximized());
                        } else {
                            self.last_click = Some(now);
                            let _ = window.drag_window();
                        }
                    }
                    _ => {}
                }
                return Event::Consumed;
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Pressed,
                ..
            } => self.pressed = None,
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state: ElementState::Released,
                ..
            } if self.pressed.is_some() => {
                if self.pressed.take() == Some(self.hover) {
                    match self.hover {
                        Hit::Button(1) => menu(false),
                        Hit::Button(2) => window.set_minimized(true),
                        Hit::Button(3) => window.set_maximized(!window.is_maximized()),
                        Hit::Button(4) => return Event::Close,
                        _ => {}
                    }
                }
                return Event::Consumed;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::MouseWheel { .. }
                if self.over() =>
            {
                return Event::Consumed;
            }
            _ => {}
        }
        Event::Game
    }

    // The render target is exactly the client area. Only the last GPU copy
    // combines it with the header, after all scene and capture operations.
    pub fn target(
        &mut self,
        gpu: &Gpu,
        frame: &wgpu::Texture,
        top: u32,
        window: &Window,
    ) -> wgpu::Texture {
        if top == 0 {
            self.texture = None;
            self.strip = None;
            return frame.clone();
        }
        let size = frame.size();
        let image = |height, usage, label| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { height, ..size },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: frame.format(),
                usage: usage | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        if self
            .texture
            .as_ref()
            .is_none_or(|tex| tex.width() != size.width || tex.height() != size.height - top)
        {
            self.texture = Some(image(
                size.height - top,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                "Linux game area",
            ));
        }
        let hover = if let Hit::Button(i) = self.hover {
            i
        } else {
            0
        };
        let dark = window.theme() == Some(winit::window::Theme::Dark);
        let max = window.is_maximized();
        if self.strip.as_ref().is_none_or(|(title, h, d, m, t)| {
            title != &self.title
                || *h != hover
                || *d != dark
                || *m != max
                || t.width() != size.width
                || t.height() != top
        }) {
            let strip = image(top, wgpu::TextureUsages::COPY_DST, "Linux title bar");
            let mut bytes = vec![0; size.width as usize * top as usize * 4];
            let title = CString::new(self.title.as_str()).unwrap_or_default();
            // SAFETY: Cairo only uses this tightly packed four-byte buffer during the call.
            unsafe {
                cs_gtk_header(
                    bytes.as_mut_ptr(),
                    size.width as i32,
                    top as i32,
                    title.as_ptr(),
                    hover,
                    dark as i32,
                    max as i32,
                )
            }
            if frame.format() == wgpu::TextureFormat::Rgba8UnormSrgb {
                for pixel in bytes.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
            }
            gpu.queue.write_texture(
                strip.as_image_copy(),
                &bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: None,
                },
                strip.size(),
            );
            self.strip = Some((self.title.clone(), hover, dark, max, strip));
        }
        self.texture.as_ref().unwrap().clone()
    }
    pub fn present(&self, gpu: &Gpu, frame: &wgpu::Texture) {
        let (Some(game), Some((_, _, _, _, bar))) = (&self.texture, &self.strip) else {
            return;
        };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut dest = frame.as_image_copy();
        encoder.copy_texture_to_texture(bar.as_image_copy(), dest, bar.size());
        dest.origin.y = bar.height();
        encoder.copy_texture_to_texture(game.as_image_copy(), dest, game.size());
        gpu.queue.submit([encoder.finish()]);
    }
}

pub fn reveal(path: &std::path::Path) -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::fs::create_dir_all(path)?;
    let dir = CString::new(std::path::absolute(path)?.as_os_str().as_bytes())?;
    // SAFETY: GIO converts this absolute filesystem path to a URI synchronously.
    anyhow::ensure!(
        unsafe { cs_gtk_reveal(dir.as_ptr()) } != 0,
        "Could not open the save folder"
    );
    Ok(())
}
