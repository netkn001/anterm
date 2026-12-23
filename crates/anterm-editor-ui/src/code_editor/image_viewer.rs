//! Built-in GPU image and SVG previewer hosted inside `CodeEditorWorkspace`.
//!
//! Raster images (PNG, JPEG, WebP, GIF, BMP, ICO, TIFF) and vector SVGs render
//! directly inside the docked document column via GPUI's native `img()` pipeline
//! from bytes fetched over `Host::read_file`, so both local and remote workspace
//! images open in-app without downloading or launching an external viewer.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anterm_i18n::{L10nKey, t};
use anterm_ui_kit::host_ops::MTime;
use gpui::prelude::*;
use gpui::{AnyElement, Context, ImageFormat, MouseButton, ObjectFit, SharedString, div, img, px};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, v_flex};

use super::OpenFile;
use crate::CodeEditorWorkspace;

/// Maximum image payload decoded in-app (32 MB). Larger local files fall back to
/// the OS default viewer via `open_outside_the_editor`.
pub(super) const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

const ZOOM_STEPS: [f32; 10] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0];
const DEFAULT_SVG_BASE_PX: f32 = 512.;

/// Zoom policy for an open image preview.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ImageZoom {
    /// Scale down to fit the available document column while keeping small images
    /// crisp at 1:1.
    #[default]
    Fit,
    /// Explicit zoom multiplier relative to intrinsic pixel dimensions.
    Scale(f32),
}

impl ImageZoom {
    pub fn zoom_in(self) -> Self {
        let current = match self {
            Self::Fit => 1.0,
            Self::Scale(s) => s,
        };
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current + 0.01)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1]);
        Self::Scale(next)
    }

    pub fn zoom_out(self) -> Self {
        let current = match self {
            Self::Fit => 1.0,
            Self::Scale(s) => s,
        };
        let prev = ZOOM_STEPS
            .iter()
            .copied()
            .rev()
            .find(|&step| step < current - 0.01)
            .unwrap_or(ZOOM_STEPS[0]);
        Self::Scale(prev)
    }

    pub fn toggle_fit_actual(self) -> Self {
        match self {
            Self::Fit => Self::Scale(1.0),
            Self::Scale(_) => Self::Fit,
        }
    }

    pub fn label(self) -> SharedString {
        match self {
            Self::Fit => t(L10nKey::EditorImageFit).into(),
            Self::Scale(s) => format!("{}%", (s * 100.0).round() as u32).into(),
        }
    }
}

/// Retained GPU image payload and viewport state for an `OpenFile`.
pub struct ImageBuffer {
    pub image: Arc<gpui::Image>,
    pub format: ImageFormat,
    pub dimensions: Option<(u32, u32)>,
    pub byte_len: u64,
    pub zoom: ImageZoom,
    pub scroll: gpui::ScrollHandle,
}

impl ImageBuffer {
    pub fn new(
        format: ImageFormat,
        bytes: Vec<u8>,
        dimensions: Option<(u32, u32)>,
    ) -> Self {
        let byte_len = bytes.len() as u64;
        Self {
            image: Arc::new(gpui::Image::from_bytes(format, bytes)),
            format,
            dimensions,
            byte_len,
            zoom: ImageZoom::Fit,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    pub fn from_svg_bytes(bytes: &[u8]) -> Self {
        Self::new(ImageFormat::Svg, bytes.to_vec(), None)
    }

    /// Replace the backing bytes (e.g. after disk reload or live SVG edits),
    /// returning the previous `Arc<gpui::Image>` so the caller can release its
    /// decoded asset from GPUI's cache.
    pub fn replace_bytes(
        &mut self,
        format: ImageFormat,
        bytes: Vec<u8>,
        dimensions: Option<(u32, u32)>,
    ) -> Arc<gpui::Image> {
        self.format = format;
        self.dimensions = dimensions;
        self.byte_len = bytes.len() as u64;
        let next = Arc::new(gpui::Image::from_bytes(format, bytes));
        std::mem::replace(&mut self.image, next)
    }
}

/// A validated raster image loaded off the UI thread.
pub(super) struct LoadedImage {
    pub(super) path: PathBuf,
    pub(super) format: ImageFormat,
    pub(super) bytes: Vec<u8>,
    pub(super) dimensions: (u32, u32),
    pub(super) mtime: Option<MTime>,
}

/// Map a path's extension to GPUI's supported image format, if any.
pub(super) fn image_format_for_path(path: &Path) -> Option<ImageFormat> {
    let ext = path.extension()?.to_str()?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "svg" => Some(ImageFormat::Svg),
        _ => None,
    }
}

pub(super) fn is_svg_path(path: &Path) -> bool {
    image_format_for_path(path) == Some(ImageFormat::Svg)
}

pub(super) fn is_raster_image_path(path: &Path) -> bool {
    image_format_for_path(path).is_some_and(|fmt| fmt != ImageFormat::Svg)
}

pub(super) fn format_label(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Webp => "WebP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Svg => "SVG",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Ico => "ICO",
        ImageFormat::Pnm => "PNM",
    }
}

/// Read only the raster image header to confirm the payload is valid and grab
/// its intrinsic `(width, height)` without decoding all pixels on CPU.
pub(super) fn probe_raster_dimensions(format: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let crate_fmt = match format {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        ImageFormat::Webp => image::ImageFormat::WebP,
        ImageFormat::Gif => image::ImageFormat::Gif,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        ImageFormat::Ico => image::ImageFormat::Ico,
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Pnm => image::ImageFormat::Pnm,
        ImageFormat::Svg => return None,
    };
    let reader = image::ImageReader::with_format(Cursor::new(bytes), crate_fmt);
    let (w, h) = reader.into_dimensions().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

pub(super) fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        let kb = bytes as f64 / KB;
        if kb >= 100.0 {
            format!("{:.0} KB", kb)
        } else {
            format!("{:.1} KB", kb)
        }
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

impl CodeEditorWorkspace {
    pub(super) fn image_zoom_in(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.tab_code().and_then(|c| c.active_id())
            && let Some(f) = self.buffer_mut(id)
            && let Some(media) = f.image.as_mut()
        {
            media.zoom = media.zoom.zoom_in();
            cx.notify();
        }
    }

    pub(super) fn image_zoom_out(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.tab_code().and_then(|c| c.active_id())
            && let Some(f) = self.buffer_mut(id)
            && let Some(media) = f.image.as_mut()
        {
            media.zoom = media.zoom.zoom_out();
            cx.notify();
        }
    }

    pub(super) fn image_zoom_set(&mut self, zoom: ImageZoom, cx: &mut Context<Self>) {
        if let Some(id) = self.tab_code().and_then(|c| c.active_id())
            && let Some(f) = self.buffer_mut(id)
            && let Some(media) = f.image.as_mut()
        {
            media.zoom = zoom;
            cx.notify();
        }
    }

    pub(super) fn image_zoom_toggle(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.tab_code().and_then(|c| c.active_id())
            && let Some(f) = self.buffer_mut(id)
            && let Some(media) = f.image.as_mut()
        {
            media.zoom = media.zoom.toggle_fit_actual();
            cx.notify();
        }
    }

    pub(super) fn render_image_viewer(
        &self,
        f: &OpenFile,
        slot: usize,
        is_focused_slot: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(media) = f.image.as_ref() else {
            return self.render_editor_empty(cx).into_any_element();
        };
        let id = f.id();
        let app = cx.entity().downgrade();
        let theme = cx.theme();
        let image_arc = media.image.clone();
        let zoom = media.zoom;
        let scroll = media.scroll.clone();
        let dimensions = media.dimensions;

        let canvas = match zoom {
            ImageZoom::Fit => div()
                .id(("editor-image-fit", slot))
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .overflow_hidden()
                .child(
                    div()
                        .max_w_full()
                        .max_h_full()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.muted.opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(
                            img(image_arc)
                                .id(("editor-image-el", slot))
                                .max_w_full()
                                .max_h_full()
                                .object_fit(ObjectFit::ScaleDown),
                        ),
                )
                .into_any_element(),
            ImageZoom::Scale(factor) => {
                let (base_w, base_h) = dimensions
                    .map(|(w, h)| (w as f32, h as f32))
                    .unwrap_or((DEFAULT_SVG_BASE_PX, DEFAULT_SVG_BASE_PX));
                let target_w = (base_w * factor).max(16.);
                let target_h = (base_h * factor).max(16.);
                let body = div()
                    .id(("editor-image-scroll", slot))
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&scroll)
                    .p_4()
                    .child(
                        div()
                            .min_w_full()
                            .min_h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .flex_none()
                                    .p_2()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.muted.opacity(0.35))
                                    .child(
                                        img(image_arc)
                                            .id(("editor-image-el", slot))
                                            .w(px(target_w))
                                            .h(px(target_h))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            ),
                    );
                anterm_ui_kit::scrollbar::with_vertical_scrollbar(
                    ("editor-image-scrollbar", slot),
                    body,
                    &scroll,
                )
                .into_any_element()
            }
        };

        v_flex()
            .id(("editor-image-body", slot))
            .relative()
            .size_full()
            .when(is_focused_slot, |this| {
                this.track_focus(&self.editor.empty_focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.editor.empty_focus.focus(window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _window, cx| {
                        let mods = ev.keystroke.modifiers;
                        if mods.control || mods.alt || mods.platform {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "+" | "=" => {
                                this.image_zoom_in(cx);
                                cx.stop_propagation();
                            }
                            "-" => {
                                this.image_zoom_out(cx);
                                cx.stop_propagation();
                            }
                            "0" => {
                                this.image_zoom_set(ImageZoom::Fit, cx);
                                cx.stop_propagation();
                            }
                            "1" => {
                                this.image_zoom_set(ImageZoom::Scale(1.0), cx);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    }))
            })
            .child(canvas)
            .context_menu(move |menu, _window, cx| Self::editor_image_menu(menu, &app, id, cx))
            .occlude(true)
            .into_any_element()
    }

    pub(super) fn image_dimensions_label(dimensions: (u32, u32)) -> SharedString {
        format!("{} × {}", dimensions.0, dimensions.1).into()
    }

    pub(super) fn release_image_asset(image: Option<ImageBuffer>, cx: &mut gpui::App) {
        if let Some(media) = image {
            media.image.remove_asset(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_raster_and_svg_extensions() {
        for ext in ["a.png", "b.JPG", "c.jpeg", "d.webp", "e.gif", "f.bmp", "g.ico", "h.tiff"] {
            assert!(is_raster_image_path(Path::new(ext)), "expected raster: {ext}");
            assert!(!is_svg_path(Path::new(ext)));
        }
        assert!(is_svg_path(Path::new("logo.svg")));
        assert!(is_svg_path(Path::new("ICON.SVG")));
        assert!(!is_raster_image_path(Path::new("logo.svg")));
        assert!(!is_raster_image_path(Path::new("report.pdf")));
        assert!(!is_raster_image_path(Path::new("main.rs")));
    }

    #[test]
    fn probes_valid_png_dimensions_and_rejects_corrupt_bytes() {
        let mut png = Vec::new();
        let img = image::RgbaImage::new(37, 21);
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(probe_raster_dimensions(ImageFormat::Png, &png), Some((37, 21)));
        assert_eq!(
            probe_raster_dimensions(ImageFormat::Png, b"not actually a png"),
            None
        );
    }

    #[test]
    fn zoom_steps_walk_monotonically_and_toggle_fit() {
        assert_eq!(ImageZoom::Fit.zoom_in(), ImageZoom::Scale(1.5));
        assert_eq!(ImageZoom::Fit.zoom_out(), ImageZoom::Scale(0.75));
        assert_eq!(ImageZoom::Fit.toggle_fit_actual(), ImageZoom::Scale(1.0));
        assert_eq!(ImageZoom::Scale(2.0).toggle_fit_actual(), ImageZoom::Fit);
        assert_eq!(ImageZoom::Scale(8.0).zoom_in(), ImageZoom::Scale(8.0));
        assert_eq!(ImageZoom::Scale(0.25).zoom_out(), ImageZoom::Scale(0.25));
    }

    #[test]
    fn formats_byte_sizes_human_readably() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(1536), "1.5 KB");
        assert_eq!(format_byte_size(256 * 1024), "256 KB");
        assert_eq!(format_byte_size(3 * 1024 * 1024 / 2), "1.5 MB");
    }
}
