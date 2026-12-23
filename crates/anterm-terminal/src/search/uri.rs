//! Classification and parsing of `file://` URIs and editor deep-links.
//!
//! Terminals increasingly receive explicit links via OSC 8 (`\x1b]8;;file://...\x1b\\`)
//! or literal `file://` / `vscode://file/...` text from coding agents and modern
//! CLIs (`rg`, `ls --hyperlink`, `cargo`, `delta`). Without scheme-aware routing
//! those links fall straight through to `cx.open_url`, handing files back to
//! external OS apps instead of opening them inside anterm's docked document column.

use std::path::PathBuf;
use std::sync::OnceLock;

use percent_encoding::percent_decode_str;

use super::links::PathStyle;

/// A `file://` URI or editor deep-link parsed into a path and optional location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedFileUri {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

/// Which `file://` authority hostnames belong to the pane being inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileUriHostPolicy<'a> {
    /// Local pane: empty host, `localhost`, `127.0.0.1`, or this machine's hostname.
    Local { local_hostname: Option<&'a str> },
    /// Remote workspace pane with an active `Host`: accept empty/localhost or any
    /// reported hostname and let the remote `Host` probe verify existence.
    Remote,
    /// Pane whose filesystem is not reachable through an attached `Host` (e.g.
    /// native SSH without an active host bridge): refuse to route `file://` to
    /// the local OS opener so clicks never open an unrelated local file.
    Unavailable,
}

/// Result of classifying a URI emitted via OSC 8 or detected in terminal text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UriClassification {
    /// Resolved to a filesystem target on the pane's host.
    File(ParsedFileUri),
    /// A `file://` URI that cannot be resolved on this pane's host and must not
    /// be handed to `cx.open_url`.
    UnreachableFile,
    /// A non-file external URL (`https://`, `http://`, `mailto:`, `ftp://`, or an
    /// editor deep-link left for external handling).
    ExternalUrl,
}

/// Cached hostname of the machine running anterm, used to match `file://<host>/...`
/// links emitted by `ls --hyperlink`, `eza`, `rg`, and macOS tools.
pub(crate) fn local_hostname() -> Option<&'static str> {
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(detect_local_hostname).as_deref()
}

fn detect_local_hostname() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `gethostname` writes at most `buf.len()` bytes into `buf`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(name) = std::str::from_utf8(&buf[..end]) {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Classify a URI string as an in-app file target, an unreachable file URI, or
/// an external URL that belongs to the OS / default browser.
pub(crate) fn classify_uri(
    raw: &str,
    style: PathStyle,
    policy: FileUriHostPolicy<'_>,
    intercept_editor_links: bool,
) -> UriClassification {
    let trimmed = raw.trim();
    if starts_with_ignore_ascii_case(trimmed, "file://") {
        return match policy {
            FileUriHostPolicy::Unavailable => UriClassification::UnreachableFile,
            FileUriHostPolicy::Local { .. } | FileUriHostPolicy::Remote => {
                match parse_file_uri(trimmed, style, policy) {
                    Some(parsed) => UriClassification::File(parsed),
                    None => UriClassification::UnreachableFile,
                }
            }
        };
    }

    if intercept_editor_links && is_editor_file_uri(trimmed) {
        return match policy {
            FileUriHostPolicy::Unavailable => UriClassification::UnreachableFile,
            FileUriHostPolicy::Local { .. } | FileUriHostPolicy::Remote => {
                match parse_editor_file_uri(trimmed, style) {
                    Some(parsed) => UriClassification::File(parsed),
                    None => UriClassification::ExternalUrl,
                }
            }
        };
    }

    UriClassification::ExternalUrl
}

/// Editor deep-link schemes whose `//file/<path>[:line[:col]]` authority points
/// directly at a source file.
const EDITOR_SCHEMES: [&str; 5] = [
    "vscode://",
    "vscode-insiders://",
    "cursor://",
    "zed://",
    "windsurf://",
];

pub(crate) fn is_editor_file_uri(raw: &str) -> bool {
    EDITOR_SCHEMES
        .iter()
        .any(|scheme| starts_with_ignore_ascii_case(raw, scheme))
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Whether `uri_host` matches the local machine's hostname (case-insensitive,
/// allowing macOS `Host.local` vs `Host` short-name differences).
fn host_matches_local(uri_host: Option<&str>, local_hostname: Option<&str>) -> bool {
    let Some(host) = uri_host.filter(|h| !h.is_empty()) else {
        return true;
    };
    if host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" {
        return true;
    }
    let Some(local) = local_hostname.filter(|h| !h.is_empty()) else {
        return false;
    };
    if host.eq_ignore_ascii_case(local) {
        return true;
    }
    let short_a = host.split('.').next().unwrap_or(host);
    let short_b = local.split('.').next().unwrap_or(local);
    !short_a.is_empty() && short_a.eq_ignore_ascii_case(short_b)
}

fn parse_file_uri(
    raw: &str,
    style: PathStyle,
    policy: FileUriHostPolicy<'_>,
) -> Option<ParsedFileUri> {
    let parsed = url::Url::parse(raw).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("file") {
        return None;
    }
    let host = parsed.host_str();
    match policy {
        FileUriHostPolicy::Local { local_hostname } => {
            if !host_matches_local(host, local_hostname) {
                return None;
            }
        }
        FileUriHostPolicy::Remote => {}
        FileUriHostPolicy::Unavailable => return None,
    }
    extract_path_and_location(&parsed, style)
}

fn parse_editor_file_uri(raw: &str, style: PathStyle) -> Option<ParsedFileUri> {
    let parsed = url::Url::parse(raw).ok()?;
    if !parsed
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("file"))
    {
        return None;
    }
    extract_path_and_location(&parsed, style)
}

fn extract_path_and_location(parsed: &url::Url, style: PathStyle) -> Option<ParsedFileUri> {
    let decoded = percent_decode_str(parsed.path()).decode_utf8_lossy();
    if decoded.is_empty() || decoded.contains('\0') {
        return None;
    }

    let (mut line, mut column) = parsed
        .fragment()
        .and_then(parse_location_fragment)
        .unwrap_or((None, None));

    if line.is_none() {
        let (q_line, q_col) = parse_location_query(parsed);
        line = q_line;
        column = column.or(q_col);
    }

    let (path_str, path_line, path_col) = if line.is_none() {
        split_trailing_colon_location(&decoded)
    } else {
        (decoded.as_ref(), None, None)
    };
    let line = line.or(path_line);
    let column = column.or(path_col);

    let normalized = normalize_uri_path(path_str, style)?;
    Some(ParsedFileUri {
        path: PathBuf::from(normalized),
        line,
        column,
    })
}

/// Normalize a URL-decoded path string into the pane's host path dialect.
fn normalize_uri_path(raw: &str, style: PathStyle) -> Option<String> {
    if raw.is_empty() || raw == "/" {
        return None;
    }
    // RFC 8089 encodes Windows drive paths as `/C:/Users/...`.
    if let Some(win_path) = strip_leading_slash_windows_drive(raw) {
        return style.rooted(win_path);
    }
    match style {
        PathStyle::Posix => raw.starts_with('/').then(|| raw.to_string()),
        PathStyle::Windows => style.rooted(raw),
    }
}

fn strip_leading_slash_windows_drive(path: &str) -> Option<&str> {
    let rest = path.strip_prefix('/')?;
    let mut chars = rest.chars();
    let drive = chars.next()?;
    let colon = chars.next()?;
    let sep = chars.next()?;
    (drive.is_ascii_alphabetic() && colon == ':' && matches!(sep, '/' | '\\')).then_some(rest)
}

/// Split trailing `:line` or `:line:column` from a decoded URI path while
/// leaving Windows drive letters (`C:\...`) untouched.
fn split_trailing_colon_location(path: &str) -> (&str, Option<u32>, Option<u32>) {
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
    // Do not strip a Windows drive prefix like `C:` or an empty prefix.
    if prefix.is_empty()
        || (prefix.len() == 1 && prefix.chars().all(|c| c.is_ascii_alphabetic()))
        || (prefix.len() == 2 && prefix.starts_with('/') && prefix[1..].chars().all(|c| c.is_ascii_alphabetic()))
    {
        return None;
    }
    if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let val: u32 = suffix.parse().ok()?;
    (val > 0).then_some((prefix, val))
}

/// Parse URL fragments pointing at a line/column:
/// - `L10`, `L10-L20`, `L10C5`, `L10C5-L20C8`, `L10:5`
/// - `10`, `10:5`, `line=10`
fn parse_location_fragment(fragment: &str) -> Option<(Option<u32>, Option<u32>)> {
    let frag = fragment.trim();
    if frag.is_empty() {
        return None;
    }
    // Strip range end (`L10-L20` -> `L10`, `L10C5-L12C1` -> `L10C5`).
    let head = frag.split('-').next().unwrap_or(frag);

    if let Some(rest) = head.strip_prefix('L').or_else(|| head.strip_prefix('l')) {
        if let Some((l, c)) = rest
            .split_once('C')
            .or_else(|| rest.split_once('c'))
            .or_else(|| rest.split_once(':'))
        {
            let line = parse_positive_u32(l)?;
            let col = parse_positive_u32(c);
            return Some((Some(line), col));
        }
        let line = parse_positive_u32(rest)?;
        return Some((Some(line), None));
    }

    if let Some(rest) = head.strip_prefix("line=") {
        let line = parse_positive_u32(rest)?;
        return Some((Some(line), None));
    }

    if let Some((l, c)) = head.split_once(':') {
        let line = parse_positive_u32(l)?;
        let col = parse_positive_u32(c)?;
        return Some((Some(line), Some(col)));
    }

    let line = parse_positive_u32(head)?;
    Some((Some(line), None))
}

fn parse_location_query(parsed: &url::Url) -> (Option<u32>, Option<u32>) {
    let mut line = None;
    let mut col = None;
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case("line") || k.eq_ignore_ascii_case("l") {
            line = line.or_else(|| parse_positive_u32(&v));
        } else if k.eq_ignore_ascii_case("column")
            || k.eq_ignore_ascii_case("col")
            || k.eq_ignore_ascii_case("c")
        {
            col = col.or_else(|| parse_positive_u32(&v));
        }
    }
    (line, col)
}

fn parse_positive_u32(s: &str) -> Option<u32> {
    let val: u32 = s.trim().parse().ok()?;
    (val > 0).then_some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local<'a>(host: Option<&'a str>) -> FileUriHostPolicy<'a> {
        FileUriHostPolicy::Local {
            local_hostname: host,
        }
    }

    #[test]
    fn parses_local_file_uris_with_spaces_cjk_and_line_anchors() {
        assert_eq!(
            classify_uri(
                "file:///Users/me/my%20docs/%E4%B8%AD%E6%96%87.md#L12-L20",
                PathStyle::Posix,
                local(Some("MacBook.local")),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/Users/me/my docs/中文.md"),
                line: Some(12),
                column: None,
            })
        );

        assert_eq!(
            classify_uri(
                "file://localhost/tmp/main.rs#L42C7",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/tmp/main.rs"),
                line: Some(42),
                column: Some(7),
            })
        );

        assert_eq!(
            classify_uri(
                "file://MacBook/tmp/lib.rs:19:4",
                PathStyle::Posix,
                local(Some("macbook.local")),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/tmp/lib.rs"),
                line: Some(19),
                column: Some(4),
            })
        );

        assert_eq!(
            classify_uri(
                "file:///tmp/app.rs?line=8&column=3",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/tmp/app.rs"),
                line: Some(8),
                column: Some(3),
            })
        );
    }

    #[test]
    fn rejects_foreign_host_file_uri_on_local_pane_and_on_unavailable_pane() {
        assert_eq!(
            classify_uri(
                "file://prod-server-01/etc/hosts",
                PathStyle::Posix,
                local(Some("MacBook.local")),
                true,
            ),
            UriClassification::UnreachableFile
        );

        assert_eq!(
            classify_uri(
                "file:///etc/hosts",
                PathStyle::Posix,
                FileUriHostPolicy::Unavailable,
                true,
            ),
            UriClassification::UnreachableFile
        );

        // Remote pane with an active Host accepts any hostname and lets Host::stat verify.
        assert_eq!(
            classify_uri(
                "file://prod-server-01/etc/hosts",
                PathStyle::Posix,
                FileUriHostPolicy::Remote,
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/etc/hosts"),
                line: None,
                column: None,
            })
        );
    }

    #[test]
    fn parses_windows_file_uris_and_wsl_drive_paths() {
        assert_eq!(
            classify_uri(
                "file:///c:/Users/me/src/main.rs#L10",
                PathStyle::Windows,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from(r"C:\Users\me\src\main.rs"),
                line: Some(10),
                column: None,
            })
        );

        assert_eq!(
            classify_uri(
                "file:///C:/Users/me/src/main.rs",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/mnt/c/Users/me/src/main.rs"),
                line: None,
                column: None,
            })
        );
    }

    #[test]
    fn intercepts_editor_file_deep_links_only_when_enabled() {
        assert_eq!(
            classify_uri(
                "vscode://file/Users/me/project/src/lib.rs:55:9",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/Users/me/project/src/lib.rs"),
                line: Some(55),
                column: Some(9),
            })
        );

        assert_eq!(
            classify_uri(
                "cursor://file/Users/me/project/README.md#L3",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::File(ParsedFileUri {
                path: PathBuf::from("/Users/me/project/README.md"),
                line: Some(3),
                column: None,
            })
        );

        // Non-file extension deep-links remain external.
        assert_eq!(
            classify_uri(
                "vscode://vscode.git/clone",
                PathStyle::Posix,
                local(None),
                true,
            ),
            UriClassification::ExternalUrl
        );

        // When interception is off (e.g. user chose System/Command mode), editor
        // deep-links pass through externally.
        assert_eq!(
            classify_uri(
                "vscode://file/Users/me/project/src/lib.rs:55:9",
                PathStyle::Posix,
                local(None),
                false,
            ),
            UriClassification::ExternalUrl
        );
    }

    #[test]
    fn leaves_web_and_mailto_urls_external() {
        for url in [
            "https://example.com/path",
            "http://localhost:3000/api",
            "ftp://files.example.com/a.tar.gz",
            "mailto:dev@example.com",
        ] {
            assert_eq!(
                classify_uri(url, PathStyle::Posix, local(None), true),
                UriClassification::ExternalUrl,
                "url {url}"
            );
        }
    }
}
