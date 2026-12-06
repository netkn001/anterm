//! Client-side logical-line reflow for zero-PC-interference mobile viewing.
//!
//! Unwraps soft-wrapped rows (marked with `Flags::WRAPLINE` by `alacritty_terminal`)
//! back into logical lines and either re-wraps them to an explicit column width
//! (`target_cols > 0`) or emits clean unwrapped logical lines (`target_cols == 0`)
//! so native mobile text layouts (SwiftUI / CoreText) wrap precisely to the
//! device's exact pixel width without double-wrapping — never issuing `TIOCSWINSZ`
//! to the host PTY.

use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use serde::{Deserialize, Serialize};
use unicode_width::UnicodeWidthChar as _;

use crate::frame::{PaletteRgba, cell_style, pack_style};

const REFLOW_STYLE_MASK: u16 = cell_style::BOLD
    | cell_style::ITALIC
    | cell_style::UNDERLINE
    | cell_style::STRIKETHROUGH
    | cell_style::DIM
    | cell_style::INVERSE;

/// One contiguous ANSI-styled text run inside a [`ReflowedLine`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflowSpan {
    /// UTF-8 text belonging to this styled run.
    pub text: String,
    /// Resolved foreground RGBA (`0xRRGGBBAA`).
    pub fg_rgba: u32,
    /// Resolved background RGBA (`0xRRGGBBAA`), or `0` for the default terminal background.
    pub bg_rgba: u32,
    /// Style bitmask matching [`crate::frame::cell_style`].
    pub style: u16,
}

/// One visual or logical line produced by client-side reflow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflowedLine {
    /// Logical line index from the top of the captured buffer.
    pub logical_index: usize,
    /// True if this row is a continuation wrapped purely on the mobile client.
    pub is_continuation: bool,
    /// Plain UTF-8 text of this row.
    pub text: String,
    /// Contiguous ANSI-styled runs whose concatenated text equals `text`.
    pub spans: Vec<ReflowSpan>,
}

/// Extract logical lines from `term` using the default Anterm dark palette.
pub fn reflow_terminal<T>(
    term: &Term<T>,
    target_cols: usize,
    max_logical_lines: usize,
) -> Vec<ReflowedLine> {
    reflow_terminal_styled(term, &PaletteRgba::default(), target_cols, max_logical_lines)
}

/// Extract styled logical lines from `term` (scrollback tail + visible screen)
/// without mutating the terminal or host PTY.
///
/// - When `target_cols > 0`, each logical line is wrapped to `target_cols.max(8)`
///   display columns using Unicode East Asian width while preserving ANSI spans.
/// - When `target_cols == 0`, each unwrapped logical line is returned intact so
///   the native mobile UI can wrap once at exact pixel boundaries (avoiding
///   double-wrapping on CJK, emoji, or varying screen widths).
pub fn reflow_terminal_styled<T>(
    term: &Term<T>,
    palette: &PaletteRgba,
    target_cols: usize,
    max_logical_lines: usize,
) -> Vec<ReflowedLine> {
    let cols = term.columns();
    let grid = term.grid();
    let topmost = grid.topmost_line().0;
    let bottommost = grid.bottommost_line().0;

    // Assemble logical lines by joining consecutive rows ending in WRAPLINE,
    // merging adjacent cells with identical resolved style into ReflowSpans.
    let mut logical_lines: Vec<(String, Vec<ReflowSpan>)> = Vec::new();
    let mut current_spans: Vec<ReflowSpan> = Vec::new();

    for y in topmost..=bottommost {
        let line = Line(y);
        let mut row_wrapped = false;
        for col in 0..cols {
            let cell = &grid[Point::new(line, Column(col))];
            // Check WRAPLINE *before* skipping spacer cells: when a wide CJK glyph
            // occupies the last two columns (cols-2, cols-1), alacritty places
            // WRAPLINE on the trailing WIDE_CHAR_SPACER cell at cols-1.
            if col + 1 == cols && cell.flags.contains(Flags::WRAPLINE) {
                row_wrapped = true;
            }
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }

            let mut fg = palette.resolve(cell.fg, palette.fg);
            let mut bg = palette.resolve(cell.bg, palette.bg);
            let mut has_bg = cell.bg != Color::Named(NamedColor::Background);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                has_bg = true;
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg &= 0xFFFF_FF00;
            }
            let bg_rgba = if has_bg && bg != palette.bg { bg } else { 0 };
            let style = pack_style(cell.flags) & REFLOW_STYLE_MASK;

            push_styled_char(
                &mut current_spans,
                cell.c,
                cell.zerowidth(),
                fg,
                bg_rgba,
                style,
            );
        }
        if !row_wrapped {
            logical_lines.push(finalize_logical_line(
                std::mem::take(&mut current_spans),
                target_cols,
                palette.fg,
            ));
        }
    }
    if !current_spans.is_empty() {
        logical_lines.push(finalize_logical_line(current_spans, target_cols, palette.fg));
    }

    // Drop trailing empty viewport padding rows while keeping at least one line.
    while logical_lines.len() > 1 && logical_lines.last().is_some_and(|(t, _)| t.is_empty()) {
        logical_lines.pop();
    }
    // Also drop leading blank screen padding when history is empty (e.g. after `clear`).
    while logical_lines.len() > 1 && logical_lines.first().is_some_and(|(t, _)| t.is_empty()) {
        logical_lines.remove(0);
    }

    if max_logical_lines > 0 && logical_lines.len() > max_logical_lines {
        let keep_from = logical_lines.len() - max_logical_lines;
        logical_lines.drain(..keep_from);
    }

    if target_cols == 0 {
        return logical_lines
            .into_iter()
            .enumerate()
            .map(|(logical_index, (text, spans))| ReflowedLine {
                logical_index,
                is_continuation: false,
                text,
                spans,
            })
            .collect();
    }

    let wrap_cols = target_cols.max(8);
    let mut out = Vec::with_capacity(logical_lines.len());
    for (idx, (text, spans)) in logical_lines.into_iter().enumerate() {
        wrap_logical_line(idx, &text, &spans, wrap_cols, &mut out);
    }
    out
}

fn push_styled_char(
    spans: &mut Vec<ReflowSpan>,
    ch: char,
    zerowidth: Option<&[char]>,
    fg_rgba: u32,
    bg_rgba: u32,
    style: u16,
) {
    if let Some(last) = spans.last_mut()
        && last.fg_rgba == fg_rgba
        && last.bg_rgba == bg_rgba
        && last.style == style
    {
        last.text.push(ch);
        if let Some(extra) = zerowidth {
            for &zw in extra {
                last.text.push(zw);
            }
        }
        return;
    }

    let mut text = String::new();
    text.push(ch);
    if let Some(extra) = zerowidth {
        for &zw in extra {
            text.push(zw);
        }
    }
    spans.push(ReflowSpan {
        text,
        fg_rgba,
        bg_rgba,
        style,
    });
}

fn finalize_logical_line(
    mut spans: Vec<ReflowSpan>,
    target_cols: usize,
    default_fg_rgba: u32,
) -> (String, Vec<ReflowSpan>) {
    // Strip trailing space padding from the terminal row while preserving styles.
    while let Some(last) = spans.last_mut() {
        let trimmed_len = last.text.trim_end_matches(' ').len();
        if trimmed_len == 0 {
            spans.pop();
        } else {
            last.text.truncate(trimmed_len);
            break;
        }
    }

    let mut plain = String::new();
    for s in &spans {
        plain.push_str(&s.text);
    }

    // Collapse desktop-wide pure horizontal rule lines (`────────...` spanning
    // 100+ PC columns) so they stay a single clean divider on narrow phone screens.
    let t = plain.trim();
    if t.chars().count() >= 12
        && let Some(first) = t.chars().next()
        && matches!(first, '─' | '━' | '═' | '⎯' | '╌' | '╍' | '┄' | '┅')
        && t.chars().all(|c| c == first)
    {
        let len = if target_cols == 0 {
            24
        } else {
            target_cols.clamp(8, 48)
        };
        let collapsed: String = std::iter::repeat_n(first, len).collect();
        let (fg_rgba, bg_rgba, style) = spans
            .iter()
            .find(|s| s.text.contains(first))
            .map(|s| (s.fg_rgba, s.bg_rgba, s.style))
            .unwrap_or((default_fg_rgba, 0, 0));
        return (
            collapsed.clone(),
            vec![ReflowSpan {
                text: collapsed,
                fg_rgba,
                bg_rgba,
                style,
            }],
        );
    }

    (plain, spans)
}

fn wrap_logical_line(
    logical_index: usize,
    text: &str,
    spans: &[ReflowSpan],
    target_cols: usize,
    out: &mut Vec<ReflowedLine>,
) {
    if text.is_empty() {
        out.push(ReflowedLine {
            logical_index,
            is_continuation: false,
            text: String::new(),
            spans: Vec::new(),
        });
        return;
    }

    let mut current_text = String::new();
    let mut current_spans: Vec<ReflowSpan> = Vec::new();
    let mut width = 0usize;
    let mut continuation = false;

    for span in spans {
        for ch in span.text.chars() {
            let cw = ch.width().unwrap_or(0);
            if width + cw > target_cols && !current_text.is_empty() {
                out.push(ReflowedLine {
                    logical_index,
                    is_continuation: continuation,
                    text: std::mem::take(&mut current_text),
                    spans: std::mem::take(&mut current_spans),
                });
                width = 0;
                continuation = true;
            }
            current_text.push(ch);
            push_styled_char(
                &mut current_spans,
                ch,
                None,
                span.fg_rgba,
                span.bg_rgba,
                span.style,
            );
            width += cw;
        }
    }

    if !current_text.is_empty() {
        out.push(ReflowedLine {
            logical_index,
            is_continuation: continuation,
            text: current_text,
            spans: current_spans,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    #[test]
    fn unwraps_desktop_wide_line_and_rewraps_for_narrow_phone() {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 6), VoidListener);
        let mut proc: Processor = Processor::new();
        proc.advance(&mut term, b"abcdefghijklmnopqrstuvwxyz\r\nOK");

        let rows = reflow_terminal(&term, 10, 100);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].text, "abcdefghij");
        assert!(!rows[0].is_continuation);
        assert_eq!(rows[1].text, "klmnopqrst");
        assert!(rows[1].is_continuation);
        assert_eq!(rows[2].text, "uvwxyz");
        assert!(rows[2].is_continuation);
        assert_eq!(rows[3].text, "OK");
        assert!(!rows[3].is_continuation);
        assert_eq!(term.columns(), 20);
    }

    #[test]
    fn target_cols_zero_emits_unwrapped_logical_lines_including_cjk() {
        // Desktop terminal is 10 cols wide (5 CJK chars per row). Writing 8 CJK chars
        // wraps onto row 1 with WRAPLINE set on the trailing WIDE_CHAR_SPACER cell.
        let mut term = Term::new(Config::default(), &TermSize::new(10, 6), VoidListener);
        let mut proc: Processor = Processor::new();
        proc.advance(&mut term, "你好世界测试一下\r\n完成".as_bytes());

        let rows = reflow_terminal(&term, 0, 100);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "你好世界测试一下");
        assert!(!rows[0].is_continuation);
        assert_eq!(rows[1].text, "完成");
    }

    #[test]
    fn cjk_wide_characters_never_overflow_target_cols() {
        let mut term = Term::new(Config::default(), &TermSize::new(40, 4), VoidListener);
        let mut proc: Processor = Processor::new();
        proc.advance(&mut term, "你好世界测试".as_bytes());
        let rows = reflow_terminal(&term, 8, 100);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "你好世界");
        assert_eq!(rows[1].text, "测试");
    }

    #[test]
    fn collapses_wide_desktop_horizontal_rules() {
        let mut term = Term::new(Config::default(), &TermSize::new(120, 4), VoidListener);
        let mut proc: Processor = Processor::new();
        let rule: String = std::iter::repeat_n('─', 110).collect();
        proc.advance(&mut term, format!("\x1b[36m{rule}\x1b[0m\r\nhello").as_bytes());

        let rows = reflow_terminal(&term, 0, 100);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text.chars().count(), 24);
        assert_eq!(rows[0].spans.len(), 1);
        assert_eq!(rows[0].spans[0].fg_rgba, PaletteRgba::default().ansi16[6]);
        assert_eq!(rows[1].text, "hello");
    }

    #[test]
    fn preserves_ansi_colors_truecolor_background_and_styles() {
        let palette = PaletteRgba::default();
        let mut term = Term::new(Config::default(), &TermSize::new(80, 4), VoidListener);
        let mut proc: Processor = Processor::new();
        // Bold green "PASS", default space, truecolor fg+bg "+diff", inverse "SEL"
        proc.advance(
            &mut term,
            b"\x1b[1;32mPASS\x1b[0m \x1b[38;2;10;20;30;48;2;40;80;60m+diff\x1b[0m \x1b[7mSEL\x1b[0m",
        );

        let rows = reflow_terminal_styled(&term, &palette, 0, 100);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "PASS +diff SEL");

        let spans = &rows[0].spans;
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[0].text, "PASS");
        assert_eq!(spans[0].fg_rgba, palette.ansi16[2]);
        assert_eq!(spans[0].bg_rgba, 0);
        assert_ne!(spans[0].style & cell_style::BOLD, 0);

        assert_eq!(spans[1].text, " ");
        assert_eq!(spans[1].fg_rgba, palette.fg);
        assert_eq!(spans[1].bg_rgba, 0);

        assert_eq!(spans[2].text, "+diff");
        assert_eq!(spans[2].fg_rgba, crate::frame::rgba(10, 20, 30, 0xFF));
        assert_eq!(spans[2].bg_rgba, crate::frame::rgba(40, 80, 60, 0xFF));

        assert_eq!(spans[4].text, "SEL");
        assert_eq!(spans[4].fg_rgba, palette.bg);
        assert_eq!(spans[4].bg_rgba, palette.fg);
        assert_ne!(spans[4].style & cell_style::INVERSE, 0);
    }
}
