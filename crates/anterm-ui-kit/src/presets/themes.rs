use std::path::PathBuf;

use gpui::App;
use serde::Deserialize;

use super::{DEFAULT_ID, Fill, Image, RejectedThemes, Theme, Themes, color, contrast, is_dark};

impl Theme {
    fn from_builtin(b: &BuiltinSpec) -> Theme {
        let bg = b.background.color();
        Theme {
            id: b.id.to_string(),
            name: b.name.to_string(),
            dark: is_dark(bg),
            background: b.background,
            foreground: b.foreground,
            accent: b.accent,
            caret: b.caret,
            selection: b.selection,
            rail: b.rail,
            popover: b.popover,
            opacity: None,
            blur: false,
            image: None,
            ansi16: b.ansi16,
            path: None,
        }
    }
}

pub fn load_registry(cx: &mut App) {
    let (themes, rejected) = load_all();
    cx.set_global(Themes(themes));
    cx.set_global(RejectedThemes(rejected));
}

pub fn all(cx: &App) -> Vec<Theme> {
    cx.try_global::<Themes>()
        .map(|t| t.0.clone())
        .unwrap_or_else(builtins)
}

pub fn rejected(cx: &App) -> Vec<(String, String)> {
    cx.try_global::<RejectedThemes>()
        .map(|r| r.0.clone())
        .unwrap_or_default()
}

pub fn by_id(cx: &App, id: &str) -> Theme {
    let themes = all(cx);
    themes
        .iter()
        .find(|t| t.id == id)
        .or_else(|| themes.iter().find(|t| t.id == DEFAULT_ID))
        .cloned()
        .unwrap_or_else(|| themes.into_iter().next().expect("at least the built-ins"))
}

impl Theme {
    pub fn editable(&self) -> bool {
        self.path
            .as_ref()
            .and_then(|p| p.extension())
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
    }
}

pub fn to_yaml(t: &Theme) -> String {
    fn hex(c: u32) -> String {
        format!("\"#{:06x}\"", c & 0xff_ffff)
    }
    fn rgb_hex((r, g, b): (u8, u8, u8)) -> String {
        format!("\"#{r:02x}{g:02x}{b:02x}\"")
    }
    let mut s = String::new();
    s.push_str(&format!("name: {:?}\n", t.name));
    match &t.background {
        Fill::Solid(c) => s.push_str(&format!("background: {}\n", hex(*c))),
        Fill::Vertical { top, bottom } => s.push_str(&format!(
            "background: {{ top: {}, bottom: {} }}\n",
            hex(*top),
            hex(*bottom)
        )),
        Fill::Horizontal { left, right } => s.push_str(&format!(
            "background: {{ left: {}, right: {} }}\n",
            hex(*left),
            hex(*right)
        )),
    }
    s.push_str(&format!("foreground: {}\n", hex(t.foreground)));
    s.push_str(&format!("accent: {}\n", hex(t.accent)));
    if let Some(c) = t.caret {
        s.push_str(&format!("cursor: {}\n", hex(c)));
    }
    if let Some(c) = t.selection {
        s.push_str(&format!("selection: {}\n", hex(c)));
    }
    if let Some(c) = t.rail {
        s.push_str(&format!("rail: {}\n", hex(c)));
    }
    if let Some(c) = t.popover {
        s.push_str(&format!("popover: {}\n", hex(c)));
    }
    if let Some(o) = t.opacity {
        s.push_str(&format!("opacity: {o}\n"));
    }
    if t.blur {
        s.push_str("blur: true\n");
    }
    if let Some(img) = &t.image {
        s.push_str(&format!(
            "background_image:\n  path: {:?}\n  opacity: {}\n",
            img.path.display().to_string(),
            img.opacity
        ));
    }
    let row = |range: std::ops::Range<usize>| {
        range
            .map(|i| rgb_hex(t.ansi16[i]))
            .collect::<Vec<_>>()
            .join(", ")
    };
    s.push_str("ansi:\n");
    s.push_str(&format!("  normal: [{}]\n", row(0..8)));
    s.push_str(&format!("  bright: [{}]\n", row(8..16)));
    s
}

pub fn fork_to_file(t: &Theme) -> std::io::Result<String> {
    let dir = themes_dir()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no themes directory"))?;
    std::fs::create_dir_all(&dir)?;
    let base = format!("{}-custom", t.id.trim_end_matches("-custom"));
    let mut stem = base.clone();
    let mut n = 2;
    while dir.join(format!("{stem}.yaml")).exists() {
        stem = format!("{base}-{n}");
        n += 1;
    }
    let mut copy = t.clone();
    // The name lands in the YAML on disk and is matched back with
    // `trim_end_matches(" (custom)")`, so it stays English in every locale —
    // a translated suffix would survive a language switch and stack up.
    copy.name = format!("{} (custom)", t.name.trim_end_matches(" (custom)"));
    crate::config::write_atomic(
        &dir.join(format!("{stem}.yaml")),
        to_yaml(&copy).as_bytes(),
    )?;
    Ok(stem)
}

pub fn write_theme_file(t: &Theme) -> std::io::Result<()> {
    let path = t.path.clone().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "theme is not file-backed")
    })?;
    crate::config::write_atomic(&path, to_yaml(t).as_bytes())
}

fn load_all() -> (Vec<Theme>, Vec<(String, String)>) {
    let mut themes = builtins();
    let (user, rejected) = load_user_themes();
    themes.extend(user);
    dedupe_ids(&mut themes);
    (themes, rejected)
}

fn dedupe_ids(themes: &mut [Theme]) {
    let mut seen = std::collections::HashSet::new();
    for t in themes.iter_mut() {
        if seen.insert(t.id.clone()) {
            continue;
        }
        let base = t.id.clone();
        let mut n = 2;
        let mut candidate = format!("{base}-{n}");
        while !seen.insert(candidate.clone()) {
            n += 1;
            candidate = format!("{base}-{n}");
        }
        t.name = format!("{} ({n})", t.name);
        t.id = candidate;
    }
}

pub fn themes_dir() -> Option<PathBuf> {
    crate::config::config_path("themes")
}

fn load_user_themes() -> (Vec<Theme>, Vec<(String, String)>) {
    let Some(dir) = themes_dir() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut out = Vec::new();
    let mut rejected = Vec::new();
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort_by_key(|p| p.to_string_lossy().to_lowercase());
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.starts_with('.') {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        let parsed = match ext.as_deref() {
            Some("yaml") | Some("yml") => load_yaml_theme(&path),
            Some("itermcolors") => load_iterm_theme(&path),
            Some("ghostty") | Some("conf") | Some("theme") => load_ghostty_theme(&path),
            // Ghostty ships its curated themes without a file extension (e.g.
            // `Ayu Mirage`, `TokyoNight`). Accept extensionless regular text
            // files when they contain Ghostty theme directives.
            None if looks_like_ghostty_theme(&path) => load_ghostty_theme(&path),
            _ => continue,
        };
        match parsed {
            Ok(theme) => out.push(theme),
            Err(e) => {
                log::warn!("skipping theme {}: {e}", path.display());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                rejected.push((name, e));
            }
        }
    }
    (out, rejected)
}

fn looks_like_ghostty_theme(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() > 64 * 1024 {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let mut has_bg = false;
    let mut has_palette = false;
    for raw in crate::config::strip_bom(&text).lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = line.split_once('=') {
            match k.trim() {
                "background" => has_bg = true,
                "palette" => has_palette = true,
                _ => {}
            }
        }
    }
    has_bg || has_palette
}

pub(super) fn id_and_name(path: &std::path::Path) -> (String, String) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("theme")
        .to_string();
    let name = stem
        .split(|c| c == '_' || c == '-' || c == ' ')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (
        stem,
        if name.is_empty() {
            // Theme names are data — they get written back to the YAML file,
            // so the fallback stays English rather than following the GUI.
            "Theme".into()
        } else {
            name
        },
    )
}

#[derive(Deserialize)]
pub(super) struct ThemeFile {
    name: Option<String>,
    pub(super) background: FillFile,
    foreground: String,
    accent: String,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    selection: Option<String>,
    #[serde(default)]
    rail: Option<String>,
    #[serde(default)]
    popover: Option<String>,
    #[serde(default)]
    pub(super) opacity: Option<f32>,
    #[serde(default)]
    pub(super) blur: bool,
    #[serde(default)]
    pub(super) background_image: Option<ImageFile>,
    pub(super) ansi: AnsiFile,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum FillFile {
    Solid(String),
    Vertical { top: String, bottom: String },
    Horizontal { left: String, right: String },
}

#[derive(Deserialize)]
pub(super) struct AnsiFile {
    pub(super) normal: [String; 8],
    pub(super) bright: [String; 8],
}

#[derive(Deserialize)]
pub(super) struct ImageFile {
    pub(super) path: String,
    #[serde(default = "default_image_opacity")]
    pub(super) opacity: f32,
}

fn default_image_opacity() -> f32 {
    0.3
}

fn load_yaml_theme(path: &std::path::Path) -> Result<Theme, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let file: ThemeFile =
        serde_yaml::from_str(crate::config::strip_bom(&text)).map_err(|e| e.to_string())?;
    let (id, derived_name) = id_and_name(path);

    let background = file.background.into_fill()?;
    let bg = background.color();
    let mut ansi16 = [(0u8, 0u8, 0u8); 16];
    for i in 0..8 {
        ansi16[i] = parse_rgb(&file.ansi.normal[i])?;
        ansi16[i + 8] = parse_rgb(&file.ansi.bright[i])?;
    }

    Ok(Theme {
        id,
        name: file.name.unwrap_or(derived_name),
        dark: is_dark(bg),
        background,
        foreground: parse_hex(&file.foreground)?,
        accent: parse_hex(&file.accent)?,
        caret: file.cursor.as_deref().map(parse_hex).transpose()?,
        selection: file.selection.as_deref().map(parse_hex).transpose()?,
        rail: file.rail.as_deref().map(parse_hex).transpose()?,
        popover: file.popover.as_deref().map(parse_hex).transpose()?,
        opacity: file.opacity.map(|o| o.clamp(0.0, 1.0)),
        blur: file.blur,
        image: file.background_image.map(|i| Image {
            path: expand_path(&i.path),
            opacity: i.opacity.clamp(0.0, 1.0),
        }),
        ansi16,
        path: Some(path.to_path_buf()),
    })
}

impl FillFile {
    pub(super) fn into_fill(self) -> Result<Fill, String> {
        Ok(match self {
            FillFile::Solid(s) => Fill::Solid(parse_hex(&s)?),
            FillFile::Vertical { top, bottom } => Fill::Vertical {
                top: parse_hex(&top)?,
                bottom: parse_hex(&bottom)?,
            },
            FillFile::Horizontal { left, right } => Fill::Horizontal {
                left: parse_hex(&left)?,
                right: parse_hex(&right)?,
            },
        })
    }
}

fn expand_path(p: &str) -> PathBuf {
    let p = p.trim();
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    let path = PathBuf::from(p);
    if path.is_absolute() {
        return path;
    }
    themes_dir().map(|d| d.join(&path)).unwrap_or(path)
}

/// Parses a Ghostty theme file (`key = value` pairs with `palette = N=#rrggbb`).
pub(super) fn load_ghostty_theme(path: &std::path::Path) -> Result<Theme, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    parse_ghostty_theme(path, &text)
}

pub(super) fn parse_ghostty_theme(path: &std::path::Path, text: &str) -> Result<Theme, String> {
    let mut name: Option<String> = None;
    let mut background: Option<u32> = None;
    let mut foreground: Option<u32> = None;
    let mut cursor: Option<u32> = None;
    let mut selection: Option<u32> = None;
    let mut palette: [Option<(u8, u8, u8)>; 16] = [None; 16];

    fn unquote(s: &str) -> &str {
        let s = s.trim();
        s.strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .or_else(|| {
                s.strip_prefix('\'')
                    .and_then(|rest| rest.strip_suffix('\''))
            })
            .unwrap_or(s)
            .trim()
    }

    for (line_no, raw) in crate::config::strip_bom(text).lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = unquote(val);
        match key {
            "name" if !val.is_empty() => name = Some(val.to_string()),
            "background" => {
                background = Some(parse_hex(val).map_err(|e| format!("line {}: {e}", line_no + 1))?);
            }
            "foreground" => {
                foreground = Some(parse_hex(val).map_err(|e| format!("line {}: {e}", line_no + 1))?);
            }
            "cursor-color" => {
                if !val.eq_ignore_ascii_case("cell-foreground")
                    && !val.eq_ignore_ascii_case("cell-background")
                {
                    cursor =
                        Some(parse_hex(val).map_err(|e| format!("line {}: {e}", line_no + 1))?);
                }
            }
            "selection-background" => {
                if !val.eq_ignore_ascii_case("cell-foreground")
                    && !val.eq_ignore_ascii_case("cell-background")
                {
                    selection =
                        Some(parse_hex(val).map_err(|e| format!("line {}: {e}", line_no + 1))?);
                }
            }
            "palette" => {
                let (idx_str, col_str) = val.split_once('=').ok_or_else(|| {
                    format!(
                        "line {}: expected 'palette = index=#rrggbb', got '{val}'",
                        line_no + 1
                    )
                })?;
                let idx: usize = idx_str
                    .trim()
                    .parse()
                    .map_err(|_| format!("line {}: invalid palette index '{idx_str}'", line_no + 1))?;
                if idx < 16 {
                    let rgb =
                        parse_rgb(unquote(col_str)).map_err(|e| format!("line {}: {e}", line_no + 1))?;
                    palette[idx] = Some(rgb);
                }
            }
            _ => {}
        }
    }

    let background = background.ok_or("missing 'background'")?;
    let foreground = foreground.ok_or("missing 'foreground'")?;
    let mut ansi16 = [(0u8, 0u8, 0u8); 16];
    for i in 0..16 {
        ansi16[i] = palette[i]
            .ok_or_else(|| format!("missing palette entry {i}"))?;
    }

    let blue_normal = pack_rgb_tuple(ansi16[4]);
    let blue_bright = pack_rgb_tuple(ansi16[12]);
    let accent = match cursor {
        Some(c) if c != foreground && contrast(background, c) >= 1.5 && chroma(c) >= 0.04 => c,
        _ if contrast(background, blue_bright) >= 1.5 => blue_bright,
        _ => blue_normal,
    };

    let (id, derived_name) = id_and_name(path);
    Ok(Theme {
        id,
        name: name.unwrap_or(derived_name),
        dark: is_dark(background),
        background: Fill::Solid(background),
        foreground,
        accent,
        caret: cursor,
        selection,
        rail: None,
        popover: None,
        opacity: None,
        blur: false,
        image: None,
        ansi16,
        path: Some(path.to_path_buf()),
    })
}

fn pack_rgb_tuple((r, g, b): (u8, u8, u8)) -> u32 {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

fn chroma(c: u32) -> f32 {
    let (_, a, b) = color::rgb_to_oklab(c);
    (a * a + b * b).sqrt()
}

pub(super) fn load_iterm_theme(path: &std::path::Path) -> Result<Theme, String> {
    let value = plist::Value::from_file(path).map_err(|e| e.to_string())?;
    let dict = value
        .as_dictionary()
        .ok_or("not an iTerm color plist (expected a dictionary)")?;

    let color = |key: &str| -> Option<u32> {
        let c = dict.get(key)?.as_dictionary()?;
        let comp = |k: &str| -> Option<u32> {
            // iTerm2 and plistlib write exact 0 and 1 as `<integer>`.
            let v = c.get(k)?;
            let f = v
                .as_real()
                .or_else(|| v.as_signed_integer().map(|i| i as f64))?;
            Some((f.clamp(0.0, 1.0) * 255.0).round() as u32)
        };
        Some(
            (comp("Red Component")? << 16)
                | (comp("Green Component")? << 8)
                | comp("Blue Component")?,
        )
    };

    let mut ansi16 = [(0u8, 0u8, 0u8); 16];
    for i in 0..16 {
        let c = color(&format!("Ansi {i} Color"))
            .ok_or_else(|| format!("missing or malformed 'Ansi {i} Color'"))?;
        ansi16[i] = ((c >> 16) as u8, (c >> 8) as u8, c as u8);
    }

    let background = color("Background Color").ok_or("missing 'Background Color'")?;
    let foreground = color("Foreground Color").ok_or("missing 'Foreground Color'")?;
    let cursor = color("Cursor Color");
    let selection = color("Selection Color");
    let bright_blue = pack_rgb_tuple(ansi16[12]);
    let accent = match cursor {
        Some(c) if contrast(background, c) >= 1.5 => c,
        _ => bright_blue,
    };

    let (id, name) = id_and_name(path);
    Ok(Theme {
        id,
        name,
        dark: is_dark(background),
        background: Fill::Solid(background),
        foreground,
        accent,
        caret: cursor,
        selection,
        rail: None,
        popover: None,
        opacity: None,
        blur: false,
        image: None,
        ansi16,
        path: Some(path.to_path_buf()),
    })
}

pub(super) fn parse_hex(s: &str) -> Result<u32, String> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return Err(format!("'{s}' is not a 6-digit hex color"));
    }
    u32::from_str_radix(hex, 16).map_err(|_| format!("'{s}' is not a hex color"))
}

pub(super) fn parse_rgb(s: &str) -> Result<(u8, u8, u8), String> {
    let n = parse_hex(s)?;
    Ok(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

pub fn builtins() -> Vec<Theme> {
    BUILTINS.iter().map(Theme::from_builtin).collect()
}

struct BuiltinSpec {
    id: &'static str,
    name: &'static str,
    background: Fill,
    foreground: u32,
    accent: u32,
    caret: Option<u32>,
    selection: Option<u32>,
    rail: Option<u32>,
    popover: Option<u32>,
    ansi16: [(u8, u8, u8); 16],
}

/// Curated Zed-aligned built-in themes: 14 light + 22 dark, mostly paired for
/// seamless Light / Dark / System switching. Every theme preserves crisp
/// surface hierarchy, restrained chroma, and full WCAG readability.
static BUILTINS: [BuiltinSpec; 36] = [
    // ── Light themes (14) ────────────────────────────────────────────────
    BuiltinSpec {
        id: "light",
        name: "Light",
        background: Fill::Solid(0xfafaf9),
        foreground: 0x1f2328,
        accent: 0x2f68c5,
        caret: None,
        selection: Some(0xd8e4f5),
        rail: Some(0xf3f3f1),
        popover: Some(0xffffff),
        ansi16: [
            (0x27, 0x2b, 0x33),
            (0xc4, 0x39, 0x3f),
            (0x28, 0x7a, 0x46),
            (0x9a, 0x67, 0x16),
            (0x2b, 0x62, 0xb8),
            (0x7c, 0x4b, 0xb3),
            (0x1f, 0x7a, 0x82),
            (0x69, 0x70, 0x7a),
            (0x57, 0x60, 0x6a),
            (0xd4, 0x44, 0x4a),
            (0x2e, 0x89, 0x4f),
            (0xac, 0x74, 0x18),
            (0x36, 0x72, 0xcf),
            (0x8e, 0x59, 0xc9),
            (0x24, 0x88, 0x91),
            (0x86, 0x8e, 0x98),
        ],
    },
    BuiltinSpec {
        id: "one_light",
        name: "One Light",
        background: Fill::Solid(0xfafafa),
        foreground: 0x383a42,
        accent: 0x4078f2,
        caret: None,
        selection: Some(0xdce6f7),
        rail: Some(0xf2f2f3),
        popover: Some(0xffffff),
        ansi16: [
            (0x38, 0x3a, 0x42),
            (0xe4, 0x56, 0x49),
            (0x50, 0xa1, 0x4f),
            (0xc1, 0x84, 0x01),
            (0x40, 0x78, 0xf2),
            (0xa6, 0x26, 0xa4),
            (0x01, 0x84, 0xbc),
            (0xa0, 0xa1, 0xa7),
            (0x69, 0x6c, 0x77),
            (0xd1, 0x41, 0x36),
            (0x3f, 0x8c, 0x3e),
            (0xa8, 0x70, 0x00),
            (0x2c, 0x64, 0xd8),
            (0x8f, 0x1d, 0x8d),
            (0x00, 0x70, 0xa2),
            (0x4f, 0x52, 0x5e),
        ],
    },
    BuiltinSpec {
        id: "github_light",
        name: "GitHub Light",
        background: Fill::Solid(0xffffff),
        foreground: 0x1f2328,
        accent: 0x0969da,
        caret: None,
        selection: Some(0xdbeafe),
        rail: Some(0xf6f8fa),
        popover: Some(0xffffff),
        ansi16: [
            (0x24, 0x29, 0x2f),
            (0xcf, 0x22, 0x2e),
            (0x11, 0x63, 0x29),
            (0x8a, 0x5b, 0x00),
            (0x09, 0x69, 0xda),
            (0x82, 0x50, 0xdf),
            (0x1b, 0x7c, 0x83),
            (0x6e, 0x77, 0x81),
            (0x57, 0x60, 0x6a),
            (0xa4, 0x0e, 0x26),
            (0x1a, 0x7f, 0x37),
            (0x63, 0x3c, 0x01),
            (0x21, 0x8b, 0xff),
            (0xa4, 0x75, 0xf9),
            (0x31, 0x92, 0xaa),
            (0x8c, 0x95, 0x9f),
        ],
    },
    BuiltinSpec {
        id: "ayu_light",
        name: "Ayu Light",
        background: Fill::Solid(0xf8f9fa),
        foreground: 0x5c6166,
        accent: 0xd97d1e,
        caret: Some(0xe68a2e),
        selection: Some(0xdbe6f2),
        rail: Some(0xf1f2f4),
        popover: Some(0xffffff),
        ansi16: [
            (0x26, 0x2a, 0x2e),
            (0xd9, 0x4b, 0x45),
            (0x68, 0x9c, 0x1f),
            (0xc2, 0x7a, 0x10),
            (0x34, 0x7d, 0xb8),
            (0x8c, 0x5b, 0xb8),
            (0x36, 0x94, 0x7c),
            (0x82, 0x8c, 0x99),
            (0x68, 0x70, 0x7a),
            (0xc4, 0x38, 0x32),
            (0x54, 0x85, 0x14),
            (0xa8, 0x66, 0x07),
            (0x24, 0x69, 0xa3),
            (0x77, 0x48, 0xa3),
            (0x25, 0x7f, 0x68),
            (0x4b, 0x52, 0x59),
        ],
    },
    BuiltinSpec {
        id: "alabaster",
        name: "Alabaster",
        background: Fill::Solid(0xf7f7f7),
        foreground: 0x1c1c1c,
        accent: 0x325cc0,
        caret: Some(0x325cc0),
        selection: Some(0xd8e4f2),
        rail: Some(0xefefef),
        popover: Some(0xffffff),
        ansi16: [
            (0x1c, 0x1c, 0x1c),
            (0xaa, 0x37, 0x31),
            (0x44, 0x8c, 0x27),
            (0xa8, 0x6f, 0x16),
            (0x32, 0x5c, 0xc0),
            (0x7a, 0x3e, 0x9d),
            (0x00, 0x7e, 0x8a),
            (0x77, 0x77, 0x77),
            (0x5c, 0x5c, 0x5c),
            (0xbf, 0x45, 0x3e),
            (0x4f, 0x9e, 0x2f),
            (0xb8, 0x7b, 0x1b),
            (0x3d, 0x6c, 0xd6),
            (0x8b, 0x4a, 0xb0),
            (0x0f, 0x8e, 0x9c),
            (0x40, 0x40, 0x40),
        ],
    },
    BuiltinSpec {
        id: "flexoki_light",
        name: "Flexoki Light",
        background: Fill::Solid(0xfffcf0),
        foreground: 0x100f0f,
        accent: 0x205ea6,
        caret: Some(0x205ea6),
        selection: Some(0xdde6ed),
        rail: Some(0xf2f0e5),
        popover: Some(0xfffdf5),
        ansi16: [
            (0x10, 0x0f, 0x0f),
            (0xaf, 0x30, 0x29),
            (0x66, 0x80, 0x0b),
            (0xad, 0x83, 0x01),
            (0x20, 0x5e, 0xa6),
            (0xa0, 0x2f, 0x6f),
            (0x24, 0x83, 0x7b),
            (0x6f, 0x6e, 0x69),
            (0x57, 0x56, 0x53),
            (0xc2, 0x3b, 0x32),
            (0x73, 0x91, 0x10),
            (0xbd, 0x8f, 0x06),
            (0x2c, 0x6d, 0xba),
            (0xb3, 0x3b, 0x7e),
            (0x2c, 0x94, 0x8b),
            (0x40, 0x3e, 0x3c),
        ],
    },
    BuiltinSpec {
        id: "everforest_light",
        name: "Everforest Light",
        background: Fill::Solid(0xfdf6e3),
        foreground: 0x4b565c,
        accent: 0x3a94c5,
        caret: Some(0x4b565c),
        selection: Some(0xe3ead7),
        rail: Some(0xf4eedc),
        popover: Some(0xfffaf0),
        ansi16: [
            (0x5c, 0x6a, 0x72),
            (0xd8, 0x4e, 0x52),
            (0x6b, 0x8e, 0x23),
            (0xb8, 0x86, 0x0b),
            (0x3a, 0x82, 0xaf),
            (0xb0, 0x59, 0x87),
            (0x2f, 0x91, 0x6d),
            (0x82, 0x91, 0x81),
            (0x6a, 0x76, 0x7d),
            (0xc9, 0x41, 0x45),
            (0x5d, 0x7f, 0x1a),
            (0xa6, 0x77, 0x06),
            (0x2d, 0x72, 0x9e),
            (0x9e, 0x4a, 0x77),
            (0x24, 0x80, 0x5f),
            (0x47, 0x52, 0x58),
        ],
    },
    BuiltinSpec {
        id: "gruvbox_light",
        name: "Gruvbox Light",
        background: Fill::Solid(0xfbf1c7),
        foreground: 0x3c3836,
        accent: 0xaf3a03,
        caret: Some(0x3c3836),
        selection: Some(0xe3d8b4),
        rail: Some(0xf2e5bc),
        popover: Some(0xfdf6d8),
        ansi16: [
            (0x3c, 0x38, 0x36),
            (0xcc, 0x24, 0x1d),
            (0x79, 0x74, 0x0e),
            (0xb5, 0x76, 0x14),
            (0x07, 0x66, 0x78),
            (0x8f, 0x3f, 0x71),
            (0x42, 0x7b, 0x58),
            (0x7c, 0x6f, 0x64),
            (0x66, 0x5c, 0x54),
            (0x9d, 0x00, 0x06),
            (0x64, 0x60, 0x08),
            (0x9a, 0x62, 0x0e),
            (0x05, 0x55, 0x66),
            (0x7b, 0x32, 0x60),
            (0x34, 0x69, 0x48),
            (0x28, 0x28, 0x28),
        ],
    },
    BuiltinSpec {
        id: "solarized_light",
        name: "Solarized Light",
        background: Fill::Solid(0xfdf6e3),
        foreground: 0x3b535b,
        accent: 0x268bd2,
        caret: Some(0x3b535b),
        selection: Some(0xe4decb),
        rail: Some(0xf3ecda),
        popover: Some(0xfffaf0),
        ansi16: [
            (0x07, 0x36, 0x42),
            (0xdc, 0x32, 0x2f),
            (0x72, 0x85, 0x00),
            (0xb5, 0x89, 0x00),
            (0x26, 0x8b, 0xd2),
            (0xd3, 0x36, 0x82),
            (0x2a, 0xa1, 0x98),
            (0x65, 0x7b, 0x83),
            (0x58, 0x6e, 0x75),
            (0xcb, 0x4b, 0x16),
            (0x5f, 0x70, 0x00),
            (0x9c, 0x74, 0x00),
            (0x1e, 0x74, 0xb3),
            (0x6c, 0x71, 0xc4),
            (0x20, 0x88, 0x80),
            (0x00, 0x2b, 0x36),
        ],
    },
    BuiltinSpec {
        id: "catppuccin_latte",
        name: "Catppuccin Latte",
        background: Fill::Solid(0xeff1f5),
        foreground: 0x4c4f69,
        accent: 0x1e66f5,
        caret: Some(0xdc8a78),
        selection: Some(0xd4dce8),
        rail: Some(0xe6e9ef),
        popover: Some(0xf7f8fb),
        ansi16: [
            (0x5c, 0x5f, 0x77),
            (0xd2, 0x0f, 0x39),
            (0x40, 0xa0, 0x2b),
            (0xdf, 0x8e, 0x1d),
            (0x1e, 0x66, 0xf5),
            (0xea, 0x76, 0xcb),
            (0x17, 0x92, 0x99),
            (0x6c, 0x6f, 0x85),
            (0xac, 0xb0, 0xbe),
            (0xba, 0x0c, 0x31),
            (0x34, 0x8a, 0x22),
            (0xbf, 0x77, 0x13),
            (0x15, 0x55, 0xd6),
            (0xc7, 0x53, 0xa8),
            (0x10, 0x7d, 0x84),
            (0x4c, 0x4f, 0x69),
        ],
    },
    BuiltinSpec {
        id: "rose_pine_dawn",
        name: "Rosé Pine Dawn",
        background: Fill::Solid(0xfaf4ed),
        foreground: 0x575279,
        accent: 0x907aa9,
        caret: Some(0x907aa9),
        selection: Some(0xe5dce4),
        rail: Some(0xf2e9e1),
        popover: Some(0xfffaf3),
        ansi16: [
            (0x57, 0x52, 0x79),
            (0xb4, 0x63, 0x7a),
            (0x28, 0x69, 0x83),
            (0xea, 0x9d, 0x34),
            (0x56, 0x94, 0x9f),
            (0x90, 0x7a, 0xa9),
            (0xd7, 0x82, 0x7e),
            (0x79, 0x75, 0x93),
            (0x98, 0x93, 0xa5),
            (0xa1, 0x51, 0x68),
            (0x1f, 0x58, 0x70),
            (0xc8, 0x7f, 0x1d),
            (0x43, 0x7e, 0x89),
            (0x7c, 0x66, 0x96),
            (0xbf, 0x6b, 0x67),
            (0x47, 0x42, 0x66),
        ],
    },
    BuiltinSpec {
        id: "tokyo_night_day",
        name: "Tokyo Night Day",
        background: Fill::Solid(0xe6e7ed),
        foreground: 0x343b58,
        accent: 0x2e7de9,
        caret: Some(0x2e7de9),
        selection: Some(0xc9d2e6),
        rail: Some(0xdcdee6),
        popover: Some(0xf0f1f5),
        ansi16: [
            (0x34, 0x3b, 0x58),
            (0xd1, 0x34, 0x4e),
            (0x48, 0x7e, 0x26),
            (0x8c, 0x6c, 0x3e),
            (0x2e, 0x7d, 0xe9),
            (0x78, 0x47, 0xbd),
            (0x00, 0x71, 0x97),
            (0x61, 0x72, 0xb0),
            (0x56, 0x5f, 0x89),
            (0xbc, 0x26, 0x40),
            (0x3b, 0x6c, 0x1d),
            (0x7a, 0x5b, 0x2d),
            (0x20, 0x68, 0xcc),
            (0x67, 0x39, 0xa8),
            (0x00, 0x60, 0x82),
            (0x24, 0x29, 0x3d),
        ],
    },
    BuiltinSpec {
        id: "kanagawa_lotus",
        name: "Kanagawa Lotus",
        background: Fill::Solid(0xf2ecbc),
        foreground: 0x545464,
        accent: 0x4d699b,
        caret: Some(0x545464),
        selection: Some(0xdad4aa),
        rail: Some(0xe7e0b0),
        popover: Some(0xf8f3ca),
        ansi16: [
            (0x1f, 0x1f, 0x28),
            (0xc8, 0x40, 0x53),
            (0x6f, 0x89, 0x4e),
            (0x77, 0x71, 0x3f),
            (0x4d, 0x69, 0x9b),
            (0xb3, 0x5b, 0x79),
            (0x59, 0x7b, 0x75),
            (0x54, 0x54, 0x64),
            (0x71, 0x6e, 0x61),
            (0xb5, 0x31, 0x44),
            (0x5c, 0x75, 0x3d),
            (0x66, 0x5f, 0x2e),
            (0x3d, 0x58, 0x88),
            (0x9e, 0x49, 0x67),
            (0x47, 0x69, 0x63),
            (0x43, 0x43, 0x6c),
        ],
    },
    BuiltinSpec {
        id: "verdant",
        name: "Verdant Light",
        background: Fill::Vertical {
            top: 0xfffef7,
            bottom: 0xeefbf2,
        },
        foreground: 0x24362a,
        accent: 0x269e4a,
        caret: Some(0x269e4a),
        selection: Some(0xd5f2de),
        rail: Some(0xf1f9f3),
        popover: Some(0xffffff),
        ansi16: [
            (0x24, 0x36, 0x2a),
            (0xe5, 0x4d, 0x5e),
            (0x26, 0x9e, 0x4a),
            (0xcc, 0x81, 0x06),
            (0x1e, 0x80, 0xe6),
            (0xa8, 0x52, 0xc2),
            (0x0b, 0x96, 0x8e),
            (0x6b, 0x7f, 0x72),
            (0x55, 0x6b, 0x5d),
            (0xc7, 0x34, 0x46),
            (0x1a, 0x7f, 0x39),
            (0xa1, 0x64, 0x03),
            (0x15, 0x68, 0xc4),
            (0x8a, 0x39, 0xa6),
            (0x06, 0x78, 0x72),
            (0x38, 0x4d, 0x3f),
        ],
    },
    // ── Dark themes (22) ─────────────────────────────────────────────────
    BuiltinSpec {
        id: "dark",
        name: "Dark",
        background: Fill::Solid(0x18191c),
        foreground: 0xe3e5ea,
        accent: 0x6c9ee8,
        caret: None,
        selection: Some(0x2b3648),
        rail: Some(0x141518),
        popover: Some(0x212328),
        ansi16: [
            (0x38, 0x3c, 0x46),
            (0xe0, 0x6c, 0x75),
            (0x88, 0xc0, 0x76),
            (0xdf, 0xb8, 0x70),
            (0x6c, 0x9e, 0xe8),
            (0xbd, 0x86, 0xd9),
            (0x5b, 0xb5, 0xbe),
            (0xc8, 0xcc, 0xd4),
            (0x63, 0x69, 0x76),
            (0xec, 0x84, 0x8c),
            (0x9c, 0xd0, 0x8b),
            (0xeb, 0xc9, 0x88),
            (0x87, 0xb3, 0xf2),
            (0xcd, 0x9d, 0xe6),
            (0x74, 0xc7, 0xd0),
            (0xf0, 0xf2, 0xf6),
        ],
    },
    BuiltinSpec {
        id: "one_dark_pro",
        name: "One Dark Pro",
        background: Fill::Solid(0x282c34),
        foreground: 0xabb2bf,
        accent: 0x528bff,
        caret: Some(0x528bff),
        selection: Some(0x3b4456),
        rail: Some(0x21252b),
        popover: Some(0x2f343e),
        ansi16: [
            (0x3f, 0x44, 0x51),
            (0xe0, 0x6c, 0x75),
            (0x98, 0xc3, 0x79),
            (0xe5, 0xc0, 0x7b),
            (0x61, 0xaf, 0xef),
            (0xc6, 0x78, 0xdd),
            (0x56, 0xb6, 0xc2),
            (0xab, 0xb2, 0xbf),
            (0x5c, 0x63, 0x70),
            (0xed, 0x82, 0x8a),
            (0xab, 0xd1, 0x8e),
            (0xef, 0xce, 0x92),
            (0x7c, 0xbf, 0xf5),
            (0xd4, 0x93, 0xe8),
            (0x6f, 0xc8, 0xd3),
            (0xe6, 0xe6, 0xe6),
        ],
    },
    BuiltinSpec {
        id: "github_dark",
        name: "GitHub Dark",
        background: Fill::Solid(0x0d1117),
        foreground: 0xe6edf3,
        accent: 0x58a6ff,
        caret: Some(0x58a6ff),
        selection: Some(0x21354d),
        rail: Some(0x090c10),
        popover: Some(0x161b22),
        ansi16: [
            (0x48, 0x4f, 0x58),
            (0xff, 0x7b, 0x72),
            (0x3f, 0xb9, 0x50),
            (0xd2, 0x99, 0x22),
            (0x58, 0xa6, 0xff),
            (0xbc, 0x8c, 0xff),
            (0x39, 0xc5, 0xcf),
            (0xb1, 0xba, 0xc4),
            (0x6e, 0x76, 0x81),
            (0xff, 0xa1, 0x98),
            (0x56, 0xd3, 0x64),
            (0xe3, 0xb3, 0x41),
            (0x79, 0xc0, 0xff),
            (0xd2, 0xa8, 0xff),
            (0x56, 0xd4, 0xdd),
            (0xf0, 0xf6, 0xfc),
        ],
    },
    BuiltinSpec {
        id: "ayu_dark",
        name: "Ayu Dark",
        background: Fill::Solid(0x0b0e14),
        foreground: 0xbfbdb6,
        accent: 0xd48b28,
        caret: Some(0xe6b450),
        selection: Some(0x253340),
        rail: Some(0x080a0f),
        popover: Some(0x131721),
        ansi16: [
            (0x1c, 0x22, 0x2b),
            (0xea, 0x6c, 0x73),
            (0x7f, 0xd9, 0x62),
            (0xf9, 0xaf, 0x4f),
            (0x53, 0xbd, 0xfa),
            (0xcd, 0xa1, 0xfa),
            (0x90, 0xe1, 0xc6),
            (0xc7, 0xc7, 0xc7),
            (0x68, 0x6e, 0x78),
            (0xf0, 0x71, 0x78),
            (0xaa, 0xd9, 0x4c),
            (0xff, 0xb4, 0x54),
            (0x59, 0xc2, 0xff),
            (0xd2, 0xa6, 0xff),
            (0x95, 0xe6, 0xcb),
            (0xf2, 0xf2, 0xee),
        ],
    },
    BuiltinSpec {
        id: "ayu_mirage",
        name: "Ayu Mirage",
        background: Fill::Solid(0x1f2430),
        foreground: 0xcccac2,
        accent: 0xe09b3d,
        caret: Some(0xffcc66),
        selection: Some(0x33415e),
        rail: Some(0x191e28),
        popover: Some(0x272d3c),
        ansi16: [
            (0x19, 0x1e, 0x2a),
            (0xed, 0x82, 0x74),
            (0xa6, 0xcc, 0x70),
            (0xfa, 0xd0, 0x7b),
            (0x6d, 0xcb, 0xfa),
            (0xcf, 0xba, 0xfa),
            (0x90, 0xe1, 0xc6),
            (0xc7, 0xc7, 0xc7),
            (0x68, 0x70, 0x80),
            (0xf2, 0x87, 0x79),
            (0xba, 0xe6, 0x7e),
            (0xff, 0xd5, 0x80),
            (0x73, 0xd0, 0xff),
            (0xd4, 0xbf, 0xff),
            (0x95, 0xe6, 0xcb),
            (0xf0, 0xee, 0xe6),
        ],
    },
    BuiltinSpec {
        id: "vesper",
        name: "Vesper",
        background: Fill::Solid(0x101010),
        foreground: 0xe6e6e6,
        accent: 0xebaa73,
        caret: Some(0xffc799),
        selection: Some(0x2d2b29),
        rail: Some(0x0b0b0b),
        popover: Some(0x191919),
        ansi16: [
            (0x28, 0x28, 0x28),
            (0xf5, 0x80, 0x80),
            (0x82, 0xd9, 0xc0),
            (0xff, 0xc7, 0x99),
            (0x89, 0xb4, 0xe8),
            (0xc9, 0xa0, 0xeb),
            (0x7c, 0xc7, 0xc9),
            (0xc8, 0xc8, 0xc8),
            (0x60, 0x60, 0x60),
            (0xff, 0x99, 0x99),
            (0x99, 0xff, 0xe4),
            (0xff, 0xd6, 0xb3),
            (0xa3, 0xc6, 0xf2),
            (0xd8, 0xb8, 0xf5),
            (0x99, 0xdb, 0xdd),
            (0xff, 0xff, 0xff),
        ],
    },
    BuiltinSpec {
        id: "flexoki_dark",
        name: "Flexoki Dark",
        background: Fill::Solid(0x100f0f),
        foreground: 0xcecdc3,
        accent: 0x4385be,
        caret: Some(0xcecdc3),
        selection: Some(0x253240),
        rail: Some(0x171615),
        popover: Some(0x1c1b1a),
        ansi16: [
            (0x28, 0x27, 0x26),
            (0xd1, 0x4d, 0x41),
            (0x87, 0x9a, 0x39),
            (0xd0, 0xa2, 0x15),
            (0x43, 0x85, 0xbe),
            (0xce, 0x5d, 0x97),
            (0x3a, 0xa9, 0x9f),
            (0xb7, 0xb5, 0xac),
            (0x57, 0x56, 0x53),
            (0xe0, 0x64, 0x58),
            (0x9c, 0xb0, 0x4a),
            (0xe3, 0xb4, 0x29),
            (0x5a, 0x9c, 0xd4),
            (0xde, 0x76, 0xab),
            (0x52, 0xbf, 0xb5),
            (0xe6, 0xe4, 0xd9),
        ],
    },
    BuiltinSpec {
        id: "everforest_dark",
        name: "Everforest Dark",
        background: Fill::Solid(0x2d353b),
        foreground: 0xd3c6aa,
        accent: 0x83b074,
        caret: Some(0xd3c6aa),
        selection: Some(0x425047),
        rail: Some(0x272e33),
        popover: Some(0x343f44),
        ansi16: [
            (0x47, 0x52, 0x58),
            (0xe6, 0x7e, 0x80),
            (0xa7, 0xc0, 0x80),
            (0xdb, 0xbc, 0x7f),
            (0x7f, 0xbb, 0xb3),
            (0xd6, 0x99, 0xb6),
            (0x83, 0xc0, 0x92),
            (0xd3, 0xc6, 0xaa),
            (0x7a, 0x84, 0x78),
            (0xf0, 0x92, 0x94),
            (0xb8, 0xd0, 0x92),
            (0xe6, 0xca, 0x93),
            (0x94, 0xcc, 0xc4),
            (0xe3, 0xac, 0xc6),
            (0x98, 0xd1, 0xa6),
            (0xe6, 0xdc, 0xc5),
        ],
    },
    BuiltinSpec {
        id: "gruvbox_dark",
        name: "Gruvbox Dark",
        background: Fill::Solid(0x282828),
        foreground: 0xebdbb2,
        accent: 0xfe8019,
        caret: Some(0xebdbb2),
        selection: Some(0x4a433d),
        rail: Some(0x212121),
        popover: Some(0x32302f),
        ansi16: [
            (0x28, 0x28, 0x28),
            (0xcc, 0x24, 0x1d),
            (0x98, 0x97, 0x1a),
            (0xd7, 0x99, 0x21),
            (0x45, 0x85, 0x88),
            (0xb1, 0x62, 0x86),
            (0x68, 0x9d, 0x6a),
            (0xa8, 0x99, 0x84),
            (0x92, 0x83, 0x74),
            (0xfb, 0x49, 0x34),
            (0xb8, 0xbb, 0x26),
            (0xfa, 0xbd, 0x2f),
            (0x83, 0xa5, 0x98),
            (0xd3, 0x86, 0x9b),
            (0x8e, 0xc0, 0x7c),
            (0xeb, 0xdb, 0xb2),
        ],
    },
    BuiltinSpec {
        id: "solarized_dark",
        name: "Solarized Dark",
        background: Fill::Solid(0x002b36),
        foreground: 0x9dabab,
        accent: 0x268bd2,
        caret: Some(0x9dabab),
        selection: Some(0x164452),
        rail: Some(0x00232c),
        popover: Some(0x073642),
        ansi16: [
            (0x07, 0x36, 0x42),
            (0xdc, 0x32, 0x2f),
            (0x85, 0x99, 0x00),
            (0xb5, 0x89, 0x00),
            (0x26, 0x8b, 0xd2),
            (0xd3, 0x36, 0x82),
            (0x2a, 0xa1, 0x98),
            (0xee, 0xe8, 0xd5),
            (0x58, 0x6e, 0x75),
            (0xcb, 0x4b, 0x16),
            (0x9d, 0xb2, 0x19),
            (0xd1, 0xa1, 0x1f),
            (0x4b, 0xa3, 0xe3),
            (0x6c, 0x71, 0xc4),
            (0x47, 0xb8, 0xaf),
            (0xfd, 0xf6, 0xe3),
        ],
    },
    BuiltinSpec {
        id: "catppuccin_mocha",
        name: "Catppuccin Mocha",
        background: Fill::Solid(0x1e1e2e),
        foreground: 0xcdd6f4,
        accent: 0x89b4fa,
        // Rosewater, the cursor colour Catppuccin's own terminal spec names —
        // the accent fallback would paint it blue.
        caret: Some(0xf5e0dc),
        selection: Some(0x353751),
        rail: Some(0x181825),
        popover: Some(0x262639),
        ansi16: [
            (0x45, 0x47, 0x5a),
            (0xf3, 0x8b, 0xa8),
            (0xa6, 0xe3, 0xa1),
            (0xf9, 0xe2, 0xaf),
            (0x89, 0xb4, 0xfa),
            (0xf5, 0xc2, 0xe7),
            (0x94, 0xe2, 0xd5),
            (0xba, 0xc2, 0xde),
            (0x58, 0x5b, 0x70),
            (0xf7, 0xa1, 0xb8),
            (0xba, 0xec, 0xb6),
            (0xfb, 0xeb, 0xc4),
            (0xa1, 0xc4, 0xfc),
            (0xf8, 0xd3, 0xee),
            (0xab, 0xeb, 0xe0),
            (0xd9, 0xe0, 0xee),
        ],
    },
    BuiltinSpec {
        id: "catppuccin_macchiato",
        name: "Catppuccin Macchiato",
        background: Fill::Solid(0x24273a),
        foreground: 0xcad3f5,
        accent: 0x8aadf4,
        caret: Some(0xf4dbd6),
        selection: Some(0x3b405c),
        rail: Some(0x1e2030),
        popover: Some(0x2d3147),
        ansi16: [
            (0x49, 0x4d, 0x64),
            (0xed, 0x87, 0x96),
            (0xa6, 0xda, 0x95),
            (0xee, 0xd4, 0x9f),
            (0x8a, 0xad, 0xf4),
            (0xf5, 0xbd, 0xe6),
            (0x8b, 0xd5, 0xca),
            (0xb8, 0xc0, 0xe0),
            (0x5b, 0x60, 0x78),
            (0xf2, 0x9c, 0xa8),
            (0xba, 0xe5, 0xac),
            (0xf4, 0xdf, 0xb5),
            (0xa1, 0xbe, 0xf7),
            (0xf8, 0xcf, 0xed),
            (0xa3, 0xe0, 0xd7),
            (0xd8, 0xe0, 0xf8),
        ],
    },
    BuiltinSpec {
        id: "rose_pine",
        name: "Rosé Pine",
        background: Fill::Solid(0x191724),
        foreground: 0xe0def4,
        accent: 0xc4a7e7,
        caret: Some(0xc4a7e7),
        selection: Some(0x312e45),
        rail: Some(0x14121d),
        popover: Some(0x232033),
        ansi16: [
            (0x26, 0x23, 0x3a),
            (0xeb, 0x6f, 0x92),
            (0x31, 0x74, 0x8f),
            (0xf6, 0xc1, 0x77),
            (0x9c, 0xcf, 0xd8),
            (0xc4, 0xa7, 0xe7),
            (0xeb, 0xbc, 0xba),
            (0xe0, 0xde, 0xf4),
            (0x6e, 0x6a, 0x86),
            (0xf2, 0x88, 0xa6),
            (0x47, 0x8f, 0xab),
            (0xf9, 0xcf, 0x93),
            (0xb2, 0xdc, 0xe3),
            (0xd2, 0xba, 0xef),
            (0xf2, 0xcc, 0xca),
            (0xf0, 0xee, 0xfc),
        ],
    },
    BuiltinSpec {
        id: "rose_pine_moon",
        name: "Rosé Pine Moon",
        background: Fill::Solid(0x232136),
        foreground: 0xe0def4,
        accent: 0xc4a7e7,
        caret: Some(0xc4a7e7),
        selection: Some(0x3a3754),
        rail: Some(0x1d1b2d),
        popover: Some(0x2c2944),
        ansi16: [
            (0x39, 0x35, 0x52),
            (0xeb, 0x6f, 0x92),
            (0x3e, 0x8f, 0xb0),
            (0xf6, 0xc1, 0x77),
            (0x9c, 0xcf, 0xd8),
            (0xc4, 0xa7, 0xe7),
            (0xea, 0x9a, 0x97),
            (0xe0, 0xde, 0xf4),
            (0x6e, 0x6a, 0x86),
            (0xf2, 0x88, 0xa6),
            (0x56, 0xa5, 0xc4),
            (0xf9, 0xcf, 0x93),
            (0xb2, 0xdc, 0xe3),
            (0xd2, 0xba, 0xef),
            (0xf1, 0xb0, 0xad),
            (0xf0, 0xee, 0xfc),
        ],
    },
    BuiltinSpec {
        id: "tokyo_night",
        name: "Tokyo Night",
        background: Fill::Solid(0x1a1b26),
        foreground: 0xc0caf5,
        accent: 0x7aa2f7,
        caret: Some(0xc0caf5),
        selection: Some(0x2e3654),
        rail: Some(0x15161f),
        popover: Some(0x222434),
        ansi16: [
            (0x15, 0x16, 0x1e),
            (0xf7, 0x76, 0x8e),
            (0x9e, 0xce, 0x6a),
            (0xe0, 0xaf, 0x68),
            (0x7a, 0xa2, 0xf7),
            (0xbb, 0x9a, 0xf7),
            (0x7d, 0xcf, 0xff),
            (0xa9, 0xb1, 0xd6),
            (0x41, 0x48, 0x68),
            (0xf9, 0x91, 0xa5),
            (0xb0, 0xda, 0x82),
            (0xeb, 0xc0, 0x82),
            (0x94, 0xb6, 0xfa),
            (0xca, 0xaf, 0xfa),
            (0x99, 0xdb, 0xff),
            (0xd5, 0xdc, 0xfa),
        ],
    },
    BuiltinSpec {
        id: "tokyo_night_storm",
        name: "Tokyo Night Storm",
        background: Fill::Solid(0x24283b),
        foreground: 0xc0caf5,
        accent: 0x7aa2f7,
        caret: Some(0xc0caf5),
        selection: Some(0x364063),
        rail: Some(0x1f2335),
        popover: Some(0x2d3249),
        ansi16: [
            (0x1d, 0x20, 0x2f),
            (0xf7, 0x76, 0x8e),
            (0x9e, 0xce, 0x6a),
            (0xe0, 0xaf, 0x68),
            (0x7a, 0xa2, 0xf7),
            (0xbb, 0x9a, 0xf7),
            (0x7d, 0xcf, 0xff),
            (0xa9, 0xb1, 0xd6),
            (0x41, 0x48, 0x68),
            (0xf9, 0x91, 0xa5),
            (0xb0, 0xda, 0x82),
            (0xeb, 0xc0, 0x82),
            (0x94, 0xb6, 0xfa),
            (0xca, 0xaf, 0xfa),
            (0x99, 0xdb, 0xff),
            (0xd5, 0xdc, 0xfa),
        ],
    },
    BuiltinSpec {
        id: "kanagawa_wave",
        name: "Kanagawa Wave",
        background: Fill::Solid(0x1f1f28),
        foreground: 0xdcd7ba,
        accent: 0x7e9cd8,
        caret: Some(0xdcd7ba),
        selection: Some(0x2d3a54),
        rail: Some(0x191921),
        popover: Some(0x282834),
        ansi16: [
            (0x16, 0x16, 0x1d),
            (0xc3, 0x40, 0x43),
            (0x76, 0x94, 0x6a),
            (0xc0, 0xa3, 0x6e),
            (0x7e, 0x9c, 0xd8),
            (0x95, 0x7f, 0xb8),
            (0x6a, 0x95, 0x89),
            (0xc8, 0xc0, 0x93),
            (0x72, 0x71, 0x69),
            (0xe8, 0x24, 0x24),
            (0x98, 0xbb, 0x6c),
            (0xe6, 0xc3, 0x84),
            (0x7f, 0xb4, 0xca),
            (0x93, 0x8a, 0xa9),
            (0x7a, 0xa8, 0x9f),
            (0xdc, 0xd7, 0xba),
        ],
    },
    BuiltinSpec {
        id: "nord",
        name: "Nord",
        background: Fill::Solid(0x2e3440),
        foreground: 0xd8dee9,
        accent: 0x88c0d0,
        caret: Some(0xd8dee9),
        selection: Some(0x434c5e),
        rail: Some(0x272c36),
        popover: Some(0x363d4b),
        ansi16: [
            (0x3b, 0x42, 0x52),
            (0xbf, 0x61, 0x6a),
            (0xa3, 0xbe, 0x8c),
            (0xeb, 0xcb, 0x8b),
            (0x81, 0xa1, 0xc1),
            (0xb4, 0x8e, 0xad),
            (0x88, 0xc0, 0xd0),
            (0xe5, 0xe9, 0xf0),
            (0x4c, 0x56, 0x6a),
            (0xd0, 0x78, 0x80),
            (0xb5, 0xce, 0xa0),
            (0xf2, 0xd7, 0xa0),
            (0x95, 0xb3, 0xd1),
            (0xc6, 0xa3, 0xbf),
            (0x9c, 0xce, 0xdc),
            (0xec, 0xef, 0xf4),
        ],
    },
    BuiltinSpec {
        id: "dracula",
        name: "Dracula",
        background: Fill::Solid(0x282a36),
        foreground: 0xf8f8f2,
        accent: 0xbd93f9,
        caret: Some(0xf8f8f2),
        selection: Some(0x44475a),
        rail: Some(0x21222c),
        popover: Some(0x313443),
        ansi16: [
            (0x21, 0x22, 0x2c),
            (0xff, 0x55, 0x55),
            (0x50, 0xfa, 0x7b),
            (0xf1, 0xfa, 0x8c),
            (0xbd, 0x93, 0xf9),
            (0xff, 0x79, 0xc6),
            (0x8b, 0xe9, 0xfd),
            (0xf8, 0xf8, 0xf2),
            (0x55, 0x55, 0x55),
            (0xff, 0x6e, 0x6e),
            (0x69, 0xff, 0x94),
            (0xff, 0xff, 0xa5),
            (0xd6, 0xac, 0xff),
            (0xff, 0x92, 0xdf),
            (0xa4, 0xff, 0xff),
            (0xff, 0xff, 0xff),
        ],
    },
    BuiltinSpec {
        id: "harbor",
        name: "Harbor",
        background: Fill::Solid(0x1d2022),
        foreground: 0xe4eef5,
        accent: 0x6c96b4,
        caret: None,
        selection: Some(0x2f3b44),
        rail: Some(0x181b1d),
        popover: Some(0x25292c),
        ansi16: [
            (0x2b, 0x30, 0x33),
            (0xc7, 0x61, 0x56),
            (0x57, 0xc7, 0x8a),
            (0xc8, 0xa3, 0x5a),
            (0x57, 0x85, 0xc7),
            (0xc7, 0x56, 0xa9),
            (0x57, 0xc7, 0xc3),
            (0xee, 0xed, 0xeb),
            (0x29, 0x29, 0x29),
            (0xdf, 0x7d, 0x73),
            (0x74, 0xd8, 0xa1),
            (0xdc, 0xba, 0x74),
            (0x74, 0x9e, 0xd9),
            (0xd9, 0x74, 0xbf),
            (0x74, 0xd8, 0xd4),
            (0xff, 0xff, 0xff),
        ],
    },
    BuiltinSpec {
        id: "montserrat_dark",
        name: "Montserrat Dark",
        background: Fill::Solid(0x262b28),
        foreground: 0xe2ddd5,
        accent: 0x62b878,
        caret: Some(0x7ac98d),
        selection: Some(0x36463c),
        rail: Some(0x1f2421),
        popover: Some(0x2f3531),
        ansi16: [
            (0x37, 0x3d, 0x39),
            (0xdf, 0x77, 0x7a),
            (0x62, 0xb8, 0x78),
            (0xe0, 0xc5, 0x7c),
            (0x6e, 0xae, 0xe2),
            (0xc1, 0x88, 0xcf),
            (0x64, 0xc0, 0xc4),
            (0xcc, 0xc7, 0xbe),
            (0x6d, 0x75, 0x70),
            (0xec, 0x91, 0x93),
            (0x80, 0xcd, 0x93),
            (0xec, 0xd6, 0x99),
            (0x8d, 0xc2, 0xed),
            (0xd3, 0xa3, 0xdf),
            (0x83, 0xd4, 0xd7),
            (0xf2, 0xee, 0xe7),
        ],
    },
    BuiltinSpec {
        id: "verdant_dark",
        name: "Verdant Dark",
        background: Fill::Vertical {
            top: 0x252d31,
            bottom: 0x1f2e28,
        },
        foreground: 0xe6efe9,
        accent: 0x52cf7c,
        caret: Some(0x76e39b),
        selection: Some(0x2f4b40),
        rail: Some(0x1d2527),
        popover: Some(0x2d373a),
        ansi16: [
            (0x34, 0x3f, 0x41),
            (0xf4, 0x78, 0x88),
            (0x52, 0xcf, 0x7c),
            (0xf0, 0xca, 0x6e),
            (0x6a, 0xb6, 0xf7),
            (0xcf, 0x8c, 0xe6),
            (0x4d, 0xd4, 0xc8),
            (0xcd, 0xdb, 0xd2),
            (0x6b, 0x7c, 0x79),
            (0xff, 0x96, 0xa3),
            (0x7a, 0xe2, 0x9c),
            (0xf8, 0xdc, 0x92),
            (0x8e, 0xcb, 0xfc),
            (0xe0, 0xab, 0xf2),
            (0x78, 0xe5, 0xdb),
            (0xf2, 0xf8, 0xf4),
        ],
    },
];
