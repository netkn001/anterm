//! Classification and resolution of links clicked inside rendered Markdown
//! previews (`TextView::markdown`).
//!
//! External web URLs go straight to the default browser; `file://` URIs and
//! relative/absolute filesystem links resolve against the active Markdown
//! document's directory and open inside anterm's docked document column.

use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

/// Outcome of classifying a Markdown link destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MarkdownLinkTarget {
    /// External URL (`https://`, `http://`, `mailto:`, `ftp://`, `tel:`).
    ExternalUrl(String),
    /// In-document `#heading` anchor.
    InPageAnchor,
    /// Filesystem target resolved against the current buffer's host and directory.
    File {
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
    },
}

const EXTERNAL_SCHEMES: [&str; 5] = ["https://", "http://", "mailto:", "ftp://", "tel:"];

/// Resolve a Markdown link destination relative to `base_file` using the host's
/// path `separator` (`/` on POSIX, `\` on Windows).
pub(super) fn resolve_markdown_link(
    raw: &str,
    base_file: Option<&Path>,
    separator: char,
) -> MarkdownLinkTarget {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return MarkdownLinkTarget::InPageAnchor;
    }
    if EXTERNAL_SCHEMES
        .iter()
        .any(|scheme| starts_with_ignore_ascii_case(trimmed, scheme))
    {
        return MarkdownLinkTarget::ExternalUrl(trimmed.to_string());
    }
    if starts_with_ignore_ascii_case(trimmed, "file://") {
        return match parse_file_url(trimmed, separator) {
            Some(target) => target,
            None => MarkdownLinkTarget::ExternalUrl(trimmed.to_string()),
        };
    }

    // Other explicit URI schemes (e.g. `discord://`, `slack://`) stay external,
    // while Windows drive paths like `C:\foo` or `C:/foo` remain files.
    if has_non_drive_scheme(trimmed) {
        return MarkdownLinkTarget::ExternalUrl(trimmed.to_string());
    }

    let (before_frag, fragment) = match trimmed.split_once('#') {
        Some((p, f)) => (p, Some(f)),
        None => (trimmed, None),
    };
    let (before_query, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_frag, None),
    };

    let (mut line, mut column) = fragment
        .and_then(parse_line_fragment)
        .unwrap_or((None, None));
    if line.is_none()
        && let Some(q) = query
    {
        let (ql, qc) = parse_line_query(q);
        line = ql;
        column = column.or(qc);
    }

    let decoded = percent_decode_str(before_query).decode_utf8_lossy();
    let (raw_path, path_line, path_col) = if line.is_none() {
        split_colon_location(&decoded)
    } else {
        (decoded.as_ref(), None, None)
    };
    let line = line.or(path_line);
    let column = column.or(path_col);

    if raw_path.is_empty() {
        return MarkdownLinkTarget::InPageAnchor;
    }

    let resolved = resolve_path(raw_path, base_file, separator);
    MarkdownLinkTarget::File {
        path: resolved,
        line,
        column,
    }
}

fn parse_file_url(raw: &str, separator: char) -> Option<MarkdownLinkTarget> {
    let parsed = url::Url::parse(raw).ok()?;
    let decoded = percent_decode_str(parsed.path()).decode_utf8_lossy();
    if decoded.is_empty() || decoded.contains('\0') {
        return None;
    }
    let (mut line, mut column) = parsed
        .fragment()
        .and_then(parse_line_fragment)
        .unwrap_or((None, None));
    if line.is_none()
        && let Some(q) = parsed.query()
    {
        let (ql, qc) = parse_line_query(q);
        line = ql;
        column = column.or(qc);
    }
    let (path_str, path_line, path_col) = if line.is_none() {
        split_colon_location(&decoded)
    } else {
        (decoded.as_ref(), None, None)
    };
    let line = line.or(path_line);
    let column = column.or(path_col);

    let normalized = if separator == '\\' {
        let stripped = strip_leading_slash_drive(path_str).unwrap_or(path_str);
        normalize_windows_path(stripped)
    } else {
        normalize_posix_path(path_str)
    };
    Some(MarkdownLinkTarget::File {
        path: PathBuf::from(normalized),
        line,
        column,
    })
}

fn resolve_path(raw: &str, base_file: Option<&Path>, separator: char) -> PathBuf {
    if separator == '\\' {
        let joined = if is_windows_absolute(raw) {
            raw.to_string()
        } else if let Some(dir) = base_file.and_then(|p| parent_textual(p, '\\')) {
            format!("{dir}\\{raw}")
        } else {
            raw.to_string()
        };
        PathBuf::from(normalize_windows_path(&joined))
    } else {
        let joined = if raw.starts_with('/') {
            raw.to_string()
        } else if let Some(dir) = base_file.and_then(|p| parent_textual(p, '/')) {
            if dir.is_empty() {
                format!("/{raw}")
            } else {
                format!("{dir}/{raw}")
            }
        } else {
            raw.to_string()
        };
        PathBuf::from(normalize_posix_path(&joined))
    }
}

/// Textual parent directory using the host's separator rather than the local OS's
/// `std::path::Path::parent`, so Windows paths resolve accurately on macOS/Linux
/// and POSIX paths resolve accurately on Windows.
fn parent_textual(path: &Path, separator: char) -> Option<String> {
    let text = path.to_string_lossy();
    let trimmed = if separator == '\\' {
        text.trim_end_matches(['\\', '/'])
    } else {
        text.trim_end_matches('/')
    };
    let pos = if separator == '\\' {
        trimmed.rfind(['\\', '/'])?
    } else {
        trimmed.rfind('/')?
    };
    Some(trimmed[..pos].to_string())
}

fn normalize_posix_path(path: &str) -> String {
    let abs = path.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&top) = stack.last() {
                    if top != ".." {
                        stack.pop();
                    } else if !abs {
                        stack.push("..");
                    }
                } else if !abs {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    if abs {
        format!("/{}", stack.join("/"))
    } else if stack.is_empty() {
        ".".to_string()
    } else {
        stack.join("/")
    }
}

fn normalize_windows_path(path: &str) -> String {
    let slash_norm = path.replace('/', "\\");
    let (prefix, rest) = if let Some(drive) = windows_drive_prefix(&slash_norm) {
        let upper = drive.to_ascii_uppercase();
        (upper, &slash_norm[2..])
    } else {
        (String::new(), slash_norm.as_str())
    };
    let abs = rest.starts_with('\\');
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&top) = stack.last() {
                    if top != ".." {
                        stack.pop();
                    } else if !abs {
                        stack.push("..");
                    }
                } else if !abs {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    if !prefix.is_empty() {
        format!("{prefix}\\{}", stack.join("\\"))
    } else if abs {
        format!("\\{}", stack.join("\\"))
    } else if stack.is_empty() {
        ".".to_string()
    } else {
        stack.join("\\")
    }
}

fn windows_drive_prefix(path: &str) -> Option<&str> {
    let mut chars = path.chars();
    let d = chars.next()?;
    let c = chars.next()?;
    (d.is_ascii_alphabetic() && c == ':').then_some(&path[..2])
}

fn is_windows_absolute(path: &str) -> bool {
    path.starts_with("\\\\")
        || windows_drive_prefix(path).is_some()
            && path.get(2..).is_some_and(|r| r.starts_with(['\\', '/']))
}

fn strip_leading_slash_drive(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('/')?;
    is_windows_absolute(rest).then_some(rest)
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn has_non_drive_scheme(raw: &str) -> bool {
    let Some(colon) = raw.find(':') else {
        return false;
    };
    // Single-letter ASCII prefix followed by `:\` or `:/` is a Windows drive.
    if colon <= 1 {
        return false;
    }
    let scheme = &raw[..colon];
    if !scheme
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    raw[colon + 1..].starts_with("//")
}

fn parse_line_fragment(fragment: &str) -> Option<(Option<u32>, Option<u32>)> {
    let head = fragment.trim().split('-').next().unwrap_or("");
    let rest = head.strip_prefix('L').or_else(|| head.strip_prefix('l'))?;
    if let Some((l, c)) = rest
        .split_once('C')
        .or_else(|| rest.split_once('c'))
        .or_else(|| rest.split_once(':'))
    {
        let line = parse_positive_u32(l)?;
        return Some((Some(line), parse_positive_u32(c)));
    }
    let line = parse_positive_u32(rest)?;
    Some((Some(line), None))
}

fn parse_line_query(query: &str) -> (Option<u32>, Option<u32>) {
    let mut line = None;
    let mut col = None;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k.eq_ignore_ascii_case("line") || k.eq_ignore_ascii_case("l") {
            line = line.or_else(|| parse_positive_u32(v));
        } else if k.eq_ignore_ascii_case("column")
            || k.eq_ignore_ascii_case("col")
            || k.eq_ignore_ascii_case("c")
        {
            col = col.or_else(|| parse_positive_u32(v));
        }
    }
    (line, col)
}

fn split_colon_location(path: &str) -> (&str, Option<u32>, Option<u32>) {
    let Some((prefix, last)) = split_numeric_tail(path) else {
        return (path, None, None);
    };
    if let Some((base, line)) = split_numeric_tail(prefix) {
        (base, Some(line), Some(last))
    } else {
        (prefix, Some(last), None)
    }
}

fn split_numeric_tail(text: &str) -> Option<(&str, u32)> {
    let (prefix, suffix) = text.rsplit_once(':')?;
    if prefix.is_empty()
        || (prefix.len() == 1 && prefix.chars().all(|c| c.is_ascii_alphabetic()))
    {
        return None;
    }
    if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let val: u32 = suffix.parse().ok()?;
    (val > 0).then_some((prefix, val))
}

fn parse_positive_u32(s: &str) -> Option<u32> {
    let val: u32 = s.trim().parse().ok()?;
    (val > 0).then_some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_web_and_mailto_externally() {
        for url in [
            "https://example.com/docs",
            "http://localhost:8080",
            "mailto:hi@example.com",
        ] {
            assert_eq!(
                resolve_markdown_link(url, Some(Path::new("/repo/README.md")), '/'),
                MarkdownLinkTarget::ExternalUrl(url.to_string())
            );
        }
    }

    #[test]
    fn resolves_relative_markdown_paths_with_dot_segments_and_line_anchors() {
        let base = Path::new("/repo/docs/ARCHITECTURE.md");
        assert_eq!(
            resolve_markdown_link("../src/lib.rs#L42-L50", Some(base), '/'),
            MarkdownLinkTarget::File {
                path: PathBuf::from("/repo/src/lib.rs"),
                line: Some(42),
                column: None,
            }
        );
        assert_eq!(
            resolve_markdown_link("./KEYBINDINGS.md#overview", Some(base), '/'),
            MarkdownLinkTarget::File {
                path: PathBuf::from("/repo/docs/KEYBINDINGS.md"),
                line: None,
                column: None,
            }
        );
        assert_eq!(
            resolve_markdown_link("./my%20diagram.png", Some(base), '/'),
            MarkdownLinkTarget::File {
                path: PathBuf::from("/repo/docs/my diagram.png"),
                line: None,
                column: None,
            }
        );
    }

    #[test]
    fn resolves_file_uri_and_ignores_in_page_anchors() {
        let base = Path::new("/repo/README.md");
        assert_eq!(
            resolve_markdown_link("#getting-started", Some(base), '/'),
            MarkdownLinkTarget::InPageAnchor
        );
        assert_eq!(
            resolve_markdown_link("file:///repo/Cargo.toml#L10C3", Some(base), '/'),
            MarkdownLinkTarget::File {
                path: PathBuf::from("/repo/Cargo.toml"),
                line: Some(10),
                column: Some(3),
            }
        );
    }

    #[test]
    fn resolves_windows_relative_and_file_uris() {
        let base = Path::new(r"C:\repo\docs\README.md");
        assert_eq!(
            resolve_markdown_link("../src/main.rs#L7", Some(base), '\\'),
            MarkdownLinkTarget::File {
                path: PathBuf::from(r"C:\repo\src\main.rs"),
                line: Some(7),
                column: None,
            }
        );
        assert_eq!(
            resolve_markdown_link("file:///c:/repo/a.png", Some(base), '\\'),
            MarkdownLinkTarget::File {
                path: PathBuf::from(r"C:\repo\a.png"),
                line: None,
                column: None,
            }
        );
    }
}
