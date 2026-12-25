//! Mermaid diagram rendering extension for Markdown preview (`TextView::markdown`).
//!
//! Intercepts fenced ```` ```mermaid ```` code blocks via `gpui-kit`'s
//! [`MarkdownExtensions`] and renders them natively to SVG using
//! `mermaid-rs-renderer` (pure Rust, zero Node/Chromium dependencies), feeding
//! the SVG into GPUI's built-in `resvg`/`usvg` image pipeline.
//!
//! Rendered SVGs are cached in a small bounded LRU cache keyed by source
//! content and the active GPUI theme palette so scrolling, focus changes, and
//! cursor redraws reuse the same `Arc<gpui::Image>` (and GPUI's GPU texture
//! cache) while theme switches take effect immediately without reparsing the
//! Markdown document.

use std::collections::VecDeque;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex, OnceLock};

use anterm_i18n::{L10nKey, t};
use gpui::prelude::*;
use gpui::{App, Hsla, Image, ImageFormat, ObjectFit, SharedString, Window, div, img, px};
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast,
};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, Theme, h_flex, v_flex};
use mermaid_rs_renderer::layout::DiagramData;

const NODE_NAME: &str = "mermaid";
const MAX_CACHE_ENTRIES: usize = 64;
const MAX_SOURCE_BYTES: usize = 256 * 1024;
const MAX_DISPLAY_DIM: f32 = 4096.0;
const MIN_FIT_SCALE: f32 = 0.45;

const DEFAULT_SVG_FONT_STACK: &str = "Inter, ui-sans-serif, system-ui, -apple-system, \
    \"Segoe UI\", \"DejaVu Sans\", \"Liberation Sans\", sans-serif, \
    \"Noto Color Emoji\", \"Apple Color Emoji\", \"Segoe UI Emoji\"";

/// Shared `MarkdownExtensions` registry enabling Mermaid block rendering.
///
/// Reused via `OnceLock` so every render passes an identical extension revision
/// and `TextView` never reparses unchanged Markdown documents.
pub(super) fn markdown_extensions() -> MarkdownExtensions {
    static EXTENSIONS: OnceLock<MarkdownExtensions> = OnceLock::new();
    EXTENSIONS
        .get_or_init(|| MarkdownExtensions::default().plugin(MermaidPlugin))
        .clone()
}

/// Custom Markdown block plugin that renders ```` ```mermaid ```` fences as
/// themed SVG diagrams, falling back to an inline diagnostic + source view
/// when parsing fails.
struct MermaidPlugin;

struct MermaidBlock {
    source: SharedString,
    source_hash: u64,
}

impl MarkdownPlugin for MermaidPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        NODE_NAME
    }

    fn parse(&self, node: &markdown_ast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Code(code) = node else {
            return None;
        };
        if !is_mermaid_lang(code.lang.as_deref()) || code.value.trim().is_empty() {
            return None;
        }
        let source_hash = hash_str(&code.value);
        let source: SharedString = code.value.clone().into();
        let block = MermaidBlock {
            source: source.clone(),
            source_hash,
        };
        Some(
            MarkdownNode::new(NODE_NAME, block)
                .text(source)
                .markdown(cx.node_source(node).unwrap_or(code.value.as_str()))
                .accessibility_label(t(L10nKey::EditorMermaidDiagram)),
        )
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(block) = node.data::<MermaidBlock>() else {
            return div().into_any_element();
        };
        let block_id = stable_block_id(node, block.source_hash);
        let theme = cx.theme();
        let spec = ThemeSpec::from_gpui_theme(theme);
        let rendered = render_cached(&block.source, block.source_hash, &spec);

        match rendered {
            RenderedDiagram::Svg {
                image,
                width,
                height,
            } => {
                let min_width = (width * MIN_FIT_SCALE).min(width);
                let ratio = (width / height).max(0.01);
                div()
                    .w_full()
                    .my_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(spec.surface_bg)
                    .overflow_hidden()
                    .child(
                        div()
                            .id(("editor-mermaid-scroll", block_id))
                            .w_full()
                            .overflow_x_scroll()
                            .p_3()
                            .child(
                                div()
                                    .mx_auto()
                                    .w_full()
                                    .min_w(px(min_width))
                                    .max_w(px(width))
                                    .aspect_ratio(ratio)
                                    .child(
                                        img(image)
                                            .id(("editor-mermaid-img", block_id))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
            RenderedDiagram::Error(message) => v_flex()
                .w_full()
                .my_2()
                .rounded_md()
                .border_1()
                .border_color(theme.warning.opacity(0.45))
                .bg(spec.surface_bg)
                .overflow_hidden()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.warning.opacity(0.08))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .xsmall()
                                .text_color(theme.warning),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .font_medium()
                                .text_color(theme.foreground)
                                .child(t(L10nKey::EditorMermaidRenderError)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(message),
                        ),
                )
                .child(
                    div()
                        .id(("editor-mermaid-fallback", block_id))
                        .w_full()
                        .overflow_x_scroll()
                        .px_3()
                        .py_2()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(block.source.clone()),
                )
                .into_any_element(),
        }
    }
}

fn is_mermaid_lang(lang: Option<&str>) -> bool {
    lang.and_then(|s| s.split_whitespace().next())
        .is_some_and(|token| token.eq_ignore_ascii_case("mermaid"))
}

fn hash_str(text: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn stable_block_id(node: &MarkdownNode, source_hash: u64) -> usize {
    let mut hasher = std::hash::DefaultHasher::new();
    node.source_range().map(|range| range.start).hash(&mut hasher);
    source_hash.hash(&mut hasher);
    hasher.finish() as usize
}

#[derive(Clone)]
enum RenderedDiagram {
    Svg {
        image: Arc<Image>,
        width: f32,
        height: f32,
    },
    Error(SharedString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    source_hash: u64,
    source_len: usize,
    theme_hash: u64,
}

struct CacheEntry {
    key: CacheKey,
    source: SharedString,
    rendered: RenderedDiagram,
}

fn diagram_cache() -> &'static Mutex<VecDeque<CacheEntry>> {
    static CACHE: OnceLock<Mutex<VecDeque<CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(MAX_CACHE_ENTRIES)))
}

fn render_cached(source: &SharedString, source_hash: u64, spec: &ThemeSpec) -> RenderedDiagram {
    let key = CacheKey {
        source_hash,
        source_len: source.len(),
        theme_hash: spec.hash,
    };

    {
        let mut cache = diagram_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = cache
            .iter()
            .position(|entry| entry.key == key && entry.source == *source)
            && let Some(entry) = cache.remove(pos)
        {
            let result = entry.rendered.clone();
            cache.push_back(entry);
            return result;
        }
    }

    let rendered = match render_mermaid_svg(source.as_ref(), &spec.mermaid_theme) {
        Ok((svg, width, height)) => RenderedDiagram::Svg {
            image: Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())),
            width,
            height,
        },
        Err(err) => RenderedDiagram::Error(err.into()),
    };

    {
        let mut cache = diagram_cache().lock().unwrap_or_else(|e| e.into_inner());
        if !cache
            .iter()
            .any(|entry| entry.key == key && entry.source == *source)
        {
            if cache.len() >= MAX_CACHE_ENTRIES {
                cache.pop_front();
            }
            cache.push_back(CacheEntry {
                key,
                source: source.clone(),
                rendered: rendered.clone(),
            });
        }
    }

    rendered
}

/// Parse, lay out, and render a Mermaid diagram into an SVG string together
/// with its logical pixel dimensions.
pub(super) fn render_mermaid_svg(
    source: &str,
    theme: &mermaid_rs_renderer::Theme,
) -> Result<(String, f32, f32), String> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(format!(
            "Diagram source exceeds {} KiB limit",
            MAX_SOURCE_BYTES / 1024
        ));
    }

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let parsed = mermaid_rs_renderer::parse_mermaid_strict(source)
            .map_err(|err| single_line_error(&err.to_string()))?;
        let layout_config = mermaid_rs_renderer::LayoutConfig::default();
        let layout = mermaid_rs_renderer::compute_layout(&parsed.graph, theme, &layout_config);
        if let DiagramData::Error(error) = &layout.diagram {
            return Err(single_line_error(&error.message));
        }
        let dims = mermaid_rs_renderer::measure_svg_dimensions(&layout, &layout_config, None);
        let svg = mermaid_rs_renderer::render_svg(&layout, theme, &layout_config);
        if !svg.contains("<svg") {
            return Err("Renderer produced empty SVG output".to_string());
        }
        let width = sanitize_dimension(dims.width);
        let height = sanitize_dimension(dims.height);
        Ok((svg, width, height))
    }));

    match outcome {
        Ok(res) => res,
        Err(_) => Err("Unexpected parser panic while rendering diagram".to_string()),
    }
}

fn sanitize_dimension(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value.clamp(1.0, MAX_DISPLAY_DIM)
    } else {
        1.0
    }
}

fn single_line_error(raw: &str) -> String {
    let compact: String = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if compact.is_empty() {
        "Invalid Mermaid syntax".to_string()
    } else {
        compact
    }
}

/// Snapshot of the active GPUI theme translated into `mermaid-rs-renderer`
/// colors plus a deterministic cache hash.
struct ThemeSpec {
    surface_bg: Hsla,
    mermaid_theme: mermaid_rs_renderer::Theme,
    hash: u64,
}

impl ThemeSpec {
    fn from_gpui_theme(theme: &Theme) -> Self {
        let dark = theme.mode.is_dark();
        let bg = theme.background;
        let surface_rgb = composite_over(theme.muted.opacity(0.35), bg);
        let surface_bg = rgb_hsla(surface_rgb);
        let bg_rgb = composite_over(bg, bg);
        let fg_rgb = composite_over(theme.foreground, bg);
        let muted_rgb = composite_over(theme.muted, bg);
        let muted_fg_rgb = composite_over(theme.muted_foreground, bg);
        let secondary_rgb = composite_over(theme.secondary, bg);
        let border_rgb = composite_over(theme.border, bg);
        let warning_rgb = composite_over(theme.warning, bg);

        let node_fill_rgb = if dark {
            mix_rgb(surface_rgb, secondary_rgb, 0.85)
        } else {
            bg_rgb
        };
        let node_border_rgb = mix_rgb(border_rgb, muted_fg_rgb, 0.35);
        let cluster_bg_rgb = mix_rgb(surface_rgb, muted_rgb, 0.55);
        let note_fill_rgb = mix_rgb(surface_rgb, warning_rgb, 0.14);
        let note_border_rgb = mix_rgb(border_rgb, warning_rgb, 0.55);

        let chart_accents = [
            composite_over(theme.chart_1, bg),
            composite_over(theme.chart_2, bg),
            composite_over(theme.chart_3, bg),
            composite_over(theme.chart_4, bg),
            composite_over(theme.chart_5, bg),
            composite_over(theme.primary, bg),
            composite_over(theme.info, bg),
            composite_over(theme.success, bg),
            composite_over(theme.warning, bg),
            composite_over(theme.danger, bg),
        ];

        let surface_hex = rgb_hex(surface_rgb);
        let fg_hex = rgb_hex(fg_rgb);
        let node_fill_hex = rgb_hex(node_fill_rgb);
        let node_border_hex = rgb_hex(node_border_rgb);
        let line_hex = rgb_hex(muted_fg_rgb);
        let secondary_hex = rgb_hex(secondary_rgb);
        let tertiary_hex = rgb_hex(bg_rgb);
        let cluster_bg_hex = rgb_hex(cluster_bg_rgb);
        let cluster_border_hex = rgb_hex(border_rgb);
        let note_fill_hex = rgb_hex(note_fill_rgb);
        let note_border_hex = rgb_hex(note_border_rgb);

        let font_family = svg_font_stack(theme.font_family.as_ref());
        let font_size = f32::from(theme.font_size).clamp(12.0, 16.0);

        let pie_colors: [String; 12] = std::array::from_fn(|idx| {
            let base = chart_accents[idx % chart_accents.len()];
            let color = if idx >= chart_accents.len() {
                mix_rgb(base, surface_rgb, 0.25)
            } else {
                base
            };
            rgb_hex(color)
        });

        let git_colors: [String; 8] = std::array::from_fn(|idx| {
            rgb_hex(chart_accents[idx % chart_accents.len()])
        });
        let git_inv_colors: [String; 8] = std::array::from_fn(|idx| {
            rgb_hex(mix_rgb(
                chart_accents[idx % chart_accents.len()],
                fg_rgb,
                0.25,
            ))
        });
        let git_branch_label_colors: [String; 8] = std::array::from_fn(|idx| {
            let fill = chart_accents[idx % chart_accents.len()];
            contrast_label_hex(fill, fg_rgb, bg_rgb)
        });

        let mut mermaid_theme = if dark {
            mermaid_rs_renderer::Theme::dark()
        } else {
            mermaid_rs_renderer::Theme::modern()
        };
        mermaid_theme.font_family = font_family.clone();
        mermaid_theme.font_size = font_size;
        mermaid_theme.background = surface_hex.clone();
        mermaid_theme.primary_color = node_fill_hex.clone();
        mermaid_theme.primary_text_color = fg_hex.clone();
        mermaid_theme.primary_border_color = node_border_hex.clone();
        mermaid_theme.line_color = line_hex.clone();
        mermaid_theme.secondary_color = secondary_hex.clone();
        mermaid_theme.tertiary_color = tertiary_hex;
        mermaid_theme.edge_label_background = surface_hex.clone();
        mermaid_theme.cluster_background = cluster_bg_hex;
        mermaid_theme.cluster_border = cluster_border_hex;
        mermaid_theme.sequence_actor_fill = node_fill_hex.clone();
        mermaid_theme.sequence_actor_border = node_border_hex.clone();
        mermaid_theme.sequence_actor_line = line_hex;
        mermaid_theme.sequence_note_fill = note_fill_hex;
        mermaid_theme.sequence_note_border = note_border_hex;
        mermaid_theme.sequence_activation_fill = secondary_hex.clone();
        mermaid_theme.sequence_activation_border = node_border_hex.clone();
        mermaid_theme.text_color = fg_hex.clone();
        mermaid_theme.git_colors = git_colors;
        mermaid_theme.git_inv_colors = git_inv_colors;
        mermaid_theme.git_branch_label_colors = git_branch_label_colors;
        mermaid_theme.git_commit_label_color = fg_hex.clone();
        mermaid_theme.git_commit_label_background = secondary_hex;
        mermaid_theme.git_tag_label_color = fg_hex.clone();
        mermaid_theme.git_tag_label_background = node_fill_hex;
        mermaid_theme.git_tag_label_border = node_border_hex;
        mermaid_theme.pie_colors = pie_colors;
        mermaid_theme.pie_title_text_color = fg_hex.clone();
        mermaid_theme.pie_section_text_color = fg_hex.clone();
        mermaid_theme.pie_legend_text_color = fg_hex;
        mermaid_theme.pie_stroke_color = surface_hex.clone();
        mermaid_theme.pie_stroke_width = 1.5;
        mermaid_theme.pie_outer_stroke_width = 1.5;
        mermaid_theme.pie_outer_stroke_color = surface_hex;
        mermaid_theme.pie_opacity = 0.88;

        let mut hasher = std::hash::DefaultHasher::new();
        dark.hash(&mut hasher);
        surface_rgb.hash(&mut hasher);
        bg_rgb.hash(&mut hasher);
        fg_rgb.hash(&mut hasher);
        muted_rgb.hash(&mut hasher);
        muted_fg_rgb.hash(&mut hasher);
        secondary_rgb.hash(&mut hasher);
        border_rgb.hash(&mut hasher);
        chart_accents.hash(&mut hasher);
        font_family.hash(&mut hasher);
        font_size.to_bits().hash(&mut hasher);

        Self {
            surface_bg,
            mermaid_theme,
            hash: hasher.finish(),
        }
    }
}

fn svg_font_stack(app_font: &str) -> String {
    let trimmed = app_font.trim();
    if trimmed.is_empty() || trimmed.starts_with('.') {
        return DEFAULT_SVG_FONT_STACK.to_string();
    }
    let escaped = trimmed.replace('"', "");
    if escaped.contains(' ') {
        format!("\"{escaped}\", {DEFAULT_SVG_FONT_STACK}")
    } else {
        format!("{escaped}, {DEFAULT_SVG_FONT_STACK}")
    }
}

fn composite_over(fg: Hsla, bg: Hsla) -> (u8, u8, u8) {
    let fg = fg.to_rgb();
    let bg = bg.to_rgb();
    let a = fg.a.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (
        to_u8(fg.r * a + bg.r * inv),
        to_u8(fg.g * a + bg.g * inv),
        to_u8(fg.b * a + bg.b * inv),
    )
}

fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let blend = |x: u8, y: u8| ((x as f32) * inv + (y as f32) * t).round() as u8;
    (blend(a.0, b.0), blend(a.1, b.1), blend(a.2, b.2))
}

fn rgb_hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn rgb_hsla((r, g, b): (u8, u8, u8)) -> Hsla {
    gpui::rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into()
}

fn relative_luminance((r, g, b): (u8, u8, u8)) -> f32 {
    let linear = |c: u8| {
        let s = c as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn contrast_label_hex(fill: (u8, u8, u8), fg: (u8, u8, u8), bg: (u8, u8, u8)) -> String {
    if contrast_ratio(fill, fg) >= contrast_ratio(fill, bg) {
        rgb_hex(fg)
    } else {
        rgb_hex(bg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_mermaid_fence_languages() {
        assert!(is_mermaid_lang(Some("mermaid")));
        assert!(is_mermaid_lang(Some("MERMAID")));
        assert!(is_mermaid_lang(Some("Mermaid title=demo")));
        assert!(!is_mermaid_lang(Some("rust")));
        assert!(!is_mermaid_lang(Some("mermaid-extra")));
        assert!(!is_mermaid_lang(None));
    }

    #[test]
    fn renders_flowchart_sequence_pie_and_cjk_to_svg() {
        let theme = mermaid_rs_renderer::Theme::modern();
        for sample in [
            "flowchart LR\n  A[Start] --> B{Decision}\n  B -->|Yes| C[Done]",
            "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi",
            "pie title Languages\n  \"Rust\" : 70\n  \"Swift\" : 30",
            "flowchart TD\n  A[开始] --> B[渲染 Mermaid 图表]",
        ] {
            let (svg, w, h) = render_mermaid_svg(sample, &theme).expect("valid diagram renders");
            assert!(svg.contains("<svg"), "missing <svg> for: {sample}");
            assert!(svg.contains("</svg>"), "missing </svg> for: {sample}");
            assert!(w > 10.0 && h > 10.0, "degenerate size ({w}x{h}) for: {sample}");
        }
    }

    #[test]
    fn rejects_invalid_syntax_cleanly_without_panicking() {
        let theme = mermaid_rs_renderer::Theme::modern();
        for invalid in [
            "not a mermaid diagram at all",
            "flowchart TD\n  subgraph Unclosed\n    A --> B",
            "flowchart TD\n  --> Broken",
        ] {
            let err = render_mermaid_svg(invalid, &theme).expect_err("invalid diagram errors");
            assert!(!err.is_empty());
            assert!(!err.contains('\n'), "error summary should be single-line: {err}");
        }
    }

    #[test]
    fn skips_dot_prefixed_system_font_in_svg_stack() {
        assert_eq!(svg_font_stack(".SystemUIFont"), DEFAULT_SVG_FONT_STACK);
        assert!(svg_font_stack("Fira Sans").starts_with("\"Fira Sans\", "));
        assert!(svg_font_stack("Inter").starts_with("Inter, "));
    }

    #[test]
    fn theme_spec_differs_between_light_and_dark_themes() {
        let mut light = Theme::default();
        light.mode = gpui_kit::component::ThemeMode::Light;
        let mut dark = Theme::default();
        dark.mode = gpui_kit::component::ThemeMode::Dark;
        dark.background = gpui::rgb(0x18181b).into();
        dark.foreground = gpui::rgb(0xf4f4f5).into();

        let light_spec = ThemeSpec::from_gpui_theme(&light);
        let dark_spec = ThemeSpec::from_gpui_theme(&dark);
        assert_ne!(light_spec.hash, dark_spec.hash);
        assert_ne!(
            light_spec.mermaid_theme.background,
            dark_spec.mermaid_theme.background
        );
        assert_ne!(
            light_spec.mermaid_theme.primary_text_color,
            dark_spec.mermaid_theme.primary_text_color
        );
    }

    #[test]
    fn cache_reuses_same_image_id_and_invalidates_on_theme_change() {
        let mut light = Theme::default();
        light.mode = gpui_kit::component::ThemeMode::Light;
        let mut dark = Theme::default();
        dark.mode = gpui_kit::component::ThemeMode::Dark;
        dark.background = gpui::rgb(0x18181b).into();
        dark.foreground = gpui::rgb(0xf4f4f5).into();

        let light_spec = ThemeSpec::from_gpui_theme(&light);
        let dark_spec = ThemeSpec::from_gpui_theme(&dark);
        let src: SharedString = "flowchart LR\n  CacheA --> CacheB".into();
        let hash = hash_str(src.as_ref());

        let first = render_cached(&src, hash, &light_spec);
        let second = render_cached(&src, hash, &light_spec);
        let third = render_cached(&src, hash, &dark_spec);

        let (RenderedDiagram::Svg { image: img1, .. }, RenderedDiagram::Svg { image: img2, .. }, RenderedDiagram::Svg { image: img3, .. }) =
            (first, second, third)
        else {
            panic!("expected cached SVG diagrams");
        };
        assert_eq!(img1.id(), img2.id(), "same source + theme must hit cache");
        assert_ne!(img1.id(), img3.id(), "theme switch must produce new SVG");
    }
}
