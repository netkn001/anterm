//! Host-side structured coding-agent transcript tailer (`TranscriptStream`).
//!
//! Reads native JSONL session transcripts written by CLI coding agents
//! (Claude Code, Codex, etc.) on the machine where the agent actually runs,
//! normalizing entries into [`anterm_protocol::transcript::TranscriptBatch`] so
//! mobile clients can render native Markdown, collapsible tool calls, and inline
//! diffs with zero impact on the desktop PTY dimensions.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anterm_protocol::cli_agent::CLIAgent;
use anterm_protocol::transcript::{TranscriptBatch, TranscriptEntry, TranscriptEntryKind};

/// Cap on preview strings emitted over mobile links to avoid shipping megabytes
/// of raw command stdout inside a single tool result card.
const MAX_PREVIEW_CHARS: usize = 4_096;

/// Tighter cap for verbose tool outputs (e.g. `read_file` / long command logs)
/// so long multi-hundred-step sessions stay fast to stream on mobile.
const MAX_TOOL_RESULT_CHARS: usize = 2_048;

/// Incremental reader tracking a single pane's structured transcript file.
#[derive(Debug)]
pub struct TranscriptTailer {
    pane_id: u64,
    agent: Option<CLIAgent>,
    session_id: Option<String>,
    path: Option<PathBuf>,
    last_len: u64,
    last_modified: Option<SystemTime>,
    source_switched: bool,
    entries: Vec<TranscriptEntry>,
}

impl TranscriptTailer {
    pub fn new(
        pane_id: u64,
        agent: Option<CLIAgent>,
        session_id: Option<String>,
        path: Option<PathBuf>,
    ) -> Self {
        Self {
            pane_id,
            agent,
            session_id,
            path,
            last_len: 0,
            last_modified: None,
            source_switched: false,
            entries: Vec::new(),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Update transcript source if the agent started a new session or reported
    /// its transcript path for the first time.
    pub fn update_source(
        &mut self,
        agent: Option<CLIAgent>,
        session_id: Option<String>,
        path: Option<PathBuf>,
    ) {
        self.agent = agent;
        let switched = self.path != path || self.session_id != session_id;
        if switched {
            let had_prior = self.path.is_some() || !self.entries.is_empty();
            self.session_id = session_id;
            self.path = path;
            self.last_len = 0;
            self.last_modified = None;
            self.source_switched = had_prior;
            self.entries.clear();
        }
    }

    /// Poll the underlying transcript file and return every normalized entry
    /// strictly newer than `since_seq` (0 = full timeline).
    pub fn poll_since(&mut self, since_seq: u64) -> TranscriptBatch {
        let Some(path) = self.path.clone() else {
            return TranscriptBatch {
                pane_id: self.pane_id,
                agent: self.agent,
                session_id: self.session_id.clone(),
                next_seq: 0,
                reset: false,
                available: false,
                entries: Vec::new(),
            };
        };

        let Ok(meta) = fs::metadata(&path) else {
            return TranscriptBatch {
                pane_id: self.pane_id,
                agent: self.agent,
                session_id: self.session_id.clone(),
                next_seq: 0,
                reset: false,
                available: false,
                entries: Vec::new(),
            };
        };

        let len = meta.len();
        let modified = meta.modified().ok();
        let mut reset = false;
        if self.source_switched {
            self.source_switched = false;
            if since_seq > 0 {
                reset = true;
            }
        }
        if len < self.last_len {
            // File was truncated or rewritten (e.g. `/clear` or compaction).
            self.last_len = 0;
            self.last_modified = None;
            self.entries.clear();
            reset = true;
        }

        let file_changed = len != self.last_len || modified != self.last_modified;
        if file_changed || self.entries.is_empty() {
            if let Ok(parsed) = parse_transcript_file(&path, self.agent) {
                let common = self.entries.len().min(parsed.len());
                let mutated_in_place = parsed.len() < self.entries.len()
                    || self.entries[..common] != parsed[..common];
                if mutated_in_place && since_seq > 0 {
                    reset = true;
                }
                self.entries = parsed;
                self.last_len = len;
                self.last_modified = modified;
            }
        }

        let next_seq = self.entries.len() as u64;
        if since_seq > next_seq {
            reset = true;
        }
        let start = if reset {
            0
        } else {
            usize::try_from(since_seq).unwrap_or(self.entries.len())
        };
        let slice = self.entries.get(start..).unwrap_or(&[]).to_vec();

        TranscriptBatch {
            pane_id: self.pane_id,
            agent: self.agent,
            session_id: self.session_id.clone(),
            next_seq,
            reset,
            available: true,
            entries: slice,
        }
    }
}

/// Best-effort discovery of a native transcript path when hooks reported a
/// `session_id` without an explicit `transcript_path`.
pub fn discover_transcript_path(
    agent: CLIAgent,
    session_id: &str,
    explicit: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = explicit
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }
    if session_id.is_empty()
        || session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains("..")
    {
        return None;
    }
    let home = crate::util::home_dir()?;
    match agent {
        CLIAgent::Claude => {
            let projects_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"))
                .join("projects");
            let target_name = format!("{session_id}.jsonl");
            find_named_file(&projects_dir, &target_name, 3)
        }
        CLIAgent::Codex => {
            let sessions_dir = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
                .join("sessions");
            find_file_containing(&sessions_dir, session_id, ".jsonl", 4)
        }
        CLIAgent::Antigravity => discover_antigravity_transcript(&home, session_id),
        _ => None,
    }
}

fn discover_antigravity_transcript(home: &Path, session_id: &str) -> Option<PathBuf> {
    let mut roots = Vec::with_capacity(3);
    if let Some(custom) = std::env::var_os("ANTIGRAVITY_CLI_DATA_DIR") {
        let dir = PathBuf::from(custom);
        if !dir.as_os_str().is_empty() {
            roots.push(dir);
        }
    }
    roots.push(home.join(".gemini").join("antigravity-cli"));
    roots.push(home.join(".gemini").join("antigravity"));

    for root in roots {
        let logs = root
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs");
        // Prefer `transcript_full.jsonl` because it carries untruncated native JSON
        // `edit_file` (`Target`/`Replacement`/`Edits`) and `write_file` arguments for
        // complete inline diffs on mobile; fall back to compact `transcript.jsonl`.
        for filename in ["transcript_full.jsonl", "transcript.jsonl"] {
            let candidate = logs.join(filename);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_named_file(root: &Path, filename: &str, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(filename) {
            return Some(path);
        }
        if path.is_dir()
            && let Some(found) = find_named_file(&path, filename, max_depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn find_file_containing(
    root: &Path,
    needle: &str,
    suffix: &str,
    max_depth: usize,
) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    let mut best: Option<(u128, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.ends_with(suffix) && name.contains(needle) {
                let mtime = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                if best.as_ref().is_none_or(|(prev, _)| mtime >= *prev) {
                    best = Some((mtime, path));
                }
            }
        } else if path.is_dir()
            && let Some(found) = find_file_containing(&path, needle, suffix, max_depth - 1)
        {
            return Some(found);
        }
    }
    best.map(|(_, p)| p)
}

/// Parse an entire JSONL transcript file into monotonically sequenced entries.
pub fn parse_transcript_file(
    path: &Path,
    agent: Option<CLIAgent>,
) -> std::io::Result<Vec<TranscriptEntry>> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut out = Vec::new();
    let mut seq = 0u64;
    let mut pending_agy_tools = VecDeque::new();

    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let ts = parse_timestamp_ms(&value);
        let mut parsed_kinds = match agent {
            Some(CLIAgent::Codex) => parse_codex_line(&value),
            Some(CLIAgent::Antigravity) => parse_antigravity_line(&value, &mut pending_agy_tools),
            _ => {
                let claude = parse_claude_line(&value);
                if !claude.is_empty() {
                    claude
                } else {
                    let codex = parse_codex_line(&value);
                    if !codex.is_empty() {
                        codex
                    } else {
                        parse_antigravity_line(&value, &mut pending_agy_tools)
                    }
                }
            }
        };
        for kind in parsed_kinds.drain(..) {
            seq = seq.saturating_add(1);
            out.push(TranscriptEntry {
                seq,
                timestamp_ms: ts,
                kind,
            });
        }
    }
    Ok(out)
}

fn parse_claude_line(v: &serde_json::Value) -> Vec<TranscriptEntryKind> {
    let Some(kind) = v.get("type").and_then(|t| t.as_str()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match kind {
        "user" => {
            if v.get("isMeta").and_then(|b| b.as_bool()) == Some(true) {
                return out;
            }
            let Some(content) = v.get("message").and_then(|m| m.get("content")) else {
                return out;
            };
            match content {
                serde_json::Value::String(text) => {
                    let t = text.trim();
                    if !t.is_empty() {
                        out.push(TranscriptEntryKind::UserMessage {
                            text: clip_chars(t, MAX_PREVIEW_CHARS),
                        });
                    }
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        match item.get("type").and_then(|t| t.as_str()) {
                            Some("text") => {
                                if let Some(text) = item
                                    .get("text")
                                    .and_then(|t| t.as_str())
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty())
                                {
                                    out.push(TranscriptEntryKind::UserMessage {
                                        text: clip_chars(text, MAX_PREVIEW_CHARS),
                                    });
                                }
                            }
                            Some("tool_result") => {
                                let call_id = item
                                    .get("tool_use_id")
                                    .and_then(|s| s.as_str())
                                    .map(str::to_string);
                                let is_error = item
                                    .get("is_error")
                                    .and_then(|b| b.as_bool())
                                    .unwrap_or(false);
                                let preview = extract_tool_result_text(item.get("content"));
                                out.push(TranscriptEntryKind::ToolResult {
                                    call_id,
                                    name: None,
                                    output_preview: clip_chars(&preview, MAX_PREVIEW_CHARS),
                                    is_error,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        "assistant" => {
            let msg = v.get("message");
            let model = msg
                .and_then(|m| m.get("model"))
                .and_then(|m| m.as_str())
                .map(str::to_string);
            let Some(items) = msg
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array())
            else {
                return out;
            };
            for item in items {
                match item.get("type").and_then(|t| t.as_str()) {
                    Some("thinking") => {
                        if let Some(text) = item
                            .get("thinking")
                            .and_then(|t| t.as_str())
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                        {
                            out.push(TranscriptEntryKind::Thinking {
                                text: clip_chars(text, MAX_PREVIEW_CHARS),
                            });
                        }
                    }
                    Some("text") => {
                        if let Some(text) = item
                            .get("text")
                            .and_then(|t| t.as_str())
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                        {
                            out.push(TranscriptEntryKind::AssistantText {
                                markdown: text.to_string(),
                                model: model.clone(),
                            });
                        }
                    }
                    Some("tool_use") => {
                        let name = item
                            .get("name")
                            .and_then(|s| s.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        let call_id = item
                            .get("id")
                            .and_then(|s| s.as_str())
                            .map(str::to_string);
                        let input = item.get("input");
                        let summary = summarize_tool_input(&name, input);
                        let input_preview = input.map(|val| {
                            clip_chars(&val.to_string(), MAX_PREVIEW_CHARS / 2)
                        });
                        out.push(TranscriptEntryKind::ToolUse {
                            call_id,
                            name: name.clone(),
                            summary,
                            input_preview,
                        });
                        if let Some(diff) = extract_inline_edit_diff(&name, input) {
                            out.push(diff);
                        }
                    }
                    _ => {}
                }
            }
        }
        "system" => {
            if let Some(text) = v
                .get("content")
                .or_else(|| v.get("message"))
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                out.push(TranscriptEntryKind::SystemNotice {
                    text: clip_chars(text, MAX_PREVIEW_CHARS),
                });
            }
        }
        _ => {}
    }
    out
}

fn parse_codex_line(v: &serde_json::Value) -> Vec<TranscriptEntryKind> {
    let mut out = Vec::new();
    let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    if kind == "response_item"
        && let Some(payload) = v.get("payload")
    {
        let ptype = payload.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match ptype {
            "message" => {
                let role = payload.get("role").and_then(|r| r.as_str()).unwrap_or("");
                let text = extract_codex_message_text(payload.get("content"));
                if !text.is_empty() {
                    match role {
                        "user" => out.push(TranscriptEntryKind::UserMessage {
                            text: clip_chars(&text, MAX_PREVIEW_CHARS),
                        }),
                        "assistant" => out.push(TranscriptEntryKind::AssistantText {
                            markdown: text,
                            model: None,
                        }),
                        _ => {}
                    }
                }
            }
            "reasoning" => {
                if let Some(summary) = payload
                    .get("summary")
                    .and_then(|s| s.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .filter(|s| !s.trim().is_empty())
                {
                    out.push(TranscriptEntryKind::Thinking {
                        text: clip_chars(summary.trim(), MAX_PREVIEW_CHARS),
                    });
                }
            }
            "function_call" => {
                let name = payload
                    .get("name")
                    .and_then(|s| s.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let call_id = payload
                    .get("call_id")
                    .and_then(|s| s.as_str())
                    .map(str::to_string);
                let args_raw = payload
                    .get("arguments")
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let parsed_args = serde_json::from_str::<serde_json::Value>(args_raw).ok();
                let summary = summarize_tool_input(&name, parsed_args.as_ref());
                out.push(TranscriptEntryKind::ToolUse {
                    call_id,
                    name,
                    summary,
                    input_preview: (!args_raw.is_empty())
                        .then(|| clip_chars(args_raw, MAX_PREVIEW_CHARS / 2)),
                });
            }
            "function_call_output" => {
                let call_id = payload
                    .get("call_id")
                    .and_then(|s| s.as_str())
                    .map(str::to_string);
                let output = payload
                    .get("output")
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                out.push(TranscriptEntryKind::ToolResult {
                    call_id,
                    name: None,
                    output_preview: clip_chars(output, MAX_PREVIEW_CHARS),
                    is_error: false,
                });
            }
            _ => {}
        }
    }
    out
}

fn extract_codex_message_text(content: Option<&serde_json::Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.trim().to_string();
    }
    let Some(arr) = content.as_array() else {
        return String::new();
    };
    arr.iter()
        .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_tool_result_text(content: Option<&serde_json::Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if let Some(arr) = content.as_array() {
        return arr
            .iter()
            .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
    }
    content.to_string()
}

fn summarize_tool_input(name: &str, input: Option<&serde_json::Value>) -> String {
    let Some(obj) = input.and_then(|v| v.as_object()) else {
        return name.to_string();
    };
    for key in [
        "toolSummary",
        "CommandLine",
        "command",
        "cmd",
        "file_path",
        "Path",
        "path",
        "pattern",
        "query",
        "Query",
        "url",
        "Url",
        "description",
        "Description",
    ] {
        if let Some(s) = obj
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return clip_chars(s, 140);
        }
    }
    name.to_string()
}

fn extract_inline_edit_diff(
    tool_name: &str,
    input: Option<&serde_json::Value>,
) -> Option<TranscriptEntryKind> {
    if !matches!(tool_name, "Edit" | "edit_file" | "MultiEdit") {
        return None;
    }
    let obj = input?.as_object()?;
    let path = obj
        .get("file_path")
        .or_else(|| obj.get("path"))
        .and_then(|v| v.as_str())?
        .to_string();
    let old = obj.get("old_string").and_then(|v| v.as_str())?;
    let new = obj.get("new_string").and_then(|v| v.as_str())?;
    let mut diff = String::new();
    for line in old.lines() {
        diff.push('-');
        diff.push_str(line);
        diff.push('\n');
    }
    for line in new.lines() {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    Some(TranscriptEntryKind::FileDiff {
        path,
        unified_diff: clip_chars(&diff, MAX_PREVIEW_CHARS),
    })
}

fn parse_antigravity_line(
    v: &serde_json::Value,
    pending_tools: &mut VecDeque<String>,
) -> Vec<TranscriptEntryKind> {
    let Some(kind) = v.get("type").and_then(|t| t.as_str()) else {
        return Vec::new();
    };
    let mut out = Vec::new();

    match kind {
        "USER_INPUT" => {
            pending_tools.clear();
            let raw = v.get("content").and_then(|c| c.as_str()).unwrap_or("");
            if let Some(user_text) = extract_antigravity_user_text(raw) {
                out.push(TranscriptEntryKind::UserMessage {
                    text: clip_chars(&user_text, MAX_PREVIEW_CHARS),
                });
            } else if raw.contains("<CONTEXT_SUMMARY>") {
                out.push(TranscriptEntryKind::SystemNotice {
                    text: "Context compacted".into(),
                });
            }
        }
        "PLANNER_RESPONSE" => {
            pending_tools.clear();
            let model = v
                .get("model")
                .and_then(|m| m.as_str())
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);

            if let Some(thinking) = v
                .get("thinking")
                .and_then(|t| t.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                out.push(TranscriptEntryKind::Thinking {
                    text: clip_chars(thinking, MAX_PREVIEW_CHARS),
                });
            }

            if let Some(tool_calls) = v.get("tool_calls").and_then(|t| t.as_array()) {
                for tc in tool_calls {
                    let name = tc
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    let args = decode_antigravity_args(tc.get("args"));
                    let (summary, input_preview) =
                        summarize_antigravity_tool(&name, args.as_ref());
                    pending_tools.push_back(name.clone());
                    out.push(TranscriptEntryKind::ToolUse {
                        call_id: None,
                        name: name.clone(),
                        summary,
                        input_preview,
                    });
                    if let Some(diff) = extract_antigravity_file_diff(&name, args.as_ref()) {
                        out.push(diff);
                    }
                }
            }

            if let Some(markdown) = v
                .get("content")
                .and_then(|c| c.as_str())
                .map(str::trim)
                .filter(|c| !c.is_empty())
            {
                out.push(TranscriptEntryKind::AssistantText {
                    markdown: markdown.to_string(),
                    model,
                });
            }
        }
        "GENERIC" => {
            let tool_name = pending_tools.pop_front();
            let status = v.get("status").and_then(|s| s.as_str()).unwrap_or("");
            let error_msg = v
                .get("error")
                .and_then(|e| e.as_str())
                .map(str::trim)
                .filter(|e| !e.is_empty());
            let is_error = status == "ERROR" || error_msg.is_some();

            let raw_body = v.get("content").and_then(|c| c.as_str()).unwrap_or("");
            let cleaned = strip_antigravity_step_timestamps(raw_body);

            // `update_steps` already rendered the structured checklist on its ToolUse card;
            // skip noisy bare "OK" acknowledgements.
            if !is_error
                && tool_name.as_deref() == Some("update_steps")
                && cleaned.eq_ignore_ascii_case("ok")
            {
                return out;
            }

            let mut preview = cleaned.to_string();
            if let Some(err) = error_msg
                && !preview.contains(err)
            {
                if preview.is_empty() {
                    preview = err.to_string();
                } else {
                    preview = format!("{err}\n{preview}");
                }
            }
            if preview.is_empty() && status == "RUNNING" {
                preview = "Running…".to_string();
            }
            if !preview.is_empty() {
                out.push(TranscriptEntryKind::ToolResult {
                    call_id: None,
                    name: tool_name,
                    output_preview: clip_chars(&preview, MAX_TOOL_RESULT_CHARS),
                    is_error,
                });
            }
        }
        "SYSTEM_MESSAGE" => {
            let raw = v.get("content").and_then(|c| c.as_str()).unwrap_or("");
            if let Some((body, is_error)) = extract_antigravity_task_notification(raw) {
                out.push(TranscriptEntryKind::ToolResult {
                    call_id: None,
                    name: Some("background_task".into()),
                    output_preview: clip_chars(&body, MAX_TOOL_RESULT_CHARS),
                    is_error,
                });
            }
        }
        "CHECKPOINT" => {
            out.push(TranscriptEntryKind::SystemNotice {
                text: "Context compacted".into(),
            });
        }
        "ERROR_MESSAGE" => {
            let msg = v
                .get("error")
                .or_else(|| v.get("content"))
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(msg) = msg {
                out.push(TranscriptEntryKind::ToolResult {
                    call_id: None,
                    name: Some("Error".into()),
                    output_preview: clip_chars(msg, MAX_TOOL_RESULT_CHARS),
                    is_error: true,
                });
            }
        }
        _ => {}
    }

    out
}

fn extract_antigravity_user_text(raw: &str) -> Option<String> {
    if let Some(inner) = extract_xml_tag_body(raw, "USER_REQUEST") {
        let trimmed = inner.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    if raw.contains("<CONTEXT_SUMMARY>") {
        return None;
    }
    let mut cleaned = raw.to_string();
    for tag in ["ADDITIONAL_METADATA", "USER_SETTINGS_CHANGE"] {
        cleaned = strip_xml_tag_block(&cleaned, tag);
    }
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_xml_tag_body<'a>(raw: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = raw.find(&open)? + open.len();
    let end = raw[start..].find(&close)? + start;
    Some(&raw[start..end])
}

fn strip_xml_tag_block(raw: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = raw.to_string();
    while let Some(start) = out.find(&open) {
        if let Some(end_rel) = out[start..].find(&close) {
            let end = start + end_rel + close.len();
            out.replace_range(start..end, "");
        } else {
            out.truncate(start);
            break;
        }
    }
    out
}

fn strip_antigravity_step_timestamps(raw: &str) -> &str {
    let mut rest = raw.trim();
    loop {
        if let Some(after) = rest
            .strip_prefix("Created At:")
            .or_else(|| rest.strip_prefix("Completed At:"))
        {
            rest = match after.find('\n') {
                Some(idx) => after[idx + 1..].trim_start_matches(['\r', '\n']),
                None => "",
            };
        } else {
            break;
        }
    }
    rest.trim()
}

fn extract_antigravity_task_notification(raw: &str) -> Option<(String, bool)> {
    let body = extract_xml_tag_body(raw, "SYSTEM_MESSAGE").unwrap_or(raw);
    let marker = "finished with result:";
    let idx = body.find(marker)?;
    let result = body[idx + marker.len()..].trim();
    if result.is_empty() {
        return None;
    }
    // Trim trailing `Log: file://...` noise line if present.
    let cleaned = match result.rfind("\nLog: file://") {
        Some(pos) => result[..pos].trim(),
        None => result,
    };
    let is_error = cleaned
        .lines()
        .find_map(|l| l.trim().strip_prefix("Command exited with code "))
        .and_then(|rest| rest.trim_end_matches('.').parse::<i32>().ok())
        .is_some_and(|code| code != 0);
    Some((cleaned.to_string(), is_error))
}

/// Normalize `tool_calls[].args` from both `transcript_full.jsonl` (native JSON
/// values) and compact `transcript.jsonl` (JSON-encoded strings per field).
fn decode_antigravity_args(raw: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let obj = raw?.as_object()?;
    let mut decoded = serde_json::Map::with_capacity(obj.len());
    for (k, v) in obj {
        let parsed = match v {
            serde_json::Value::String(s) => {
                let t = s.trim();
                if (t.starts_with('"') && t.ends_with('"'))
                    || (t.starts_with('[') && t.ends_with(']'))
                    || (t.starts_with('{') && t.ends_with('}'))
                    || t == "true"
                    || t == "false"
                {
                    serde_json::from_str::<serde_json::Value>(t).unwrap_or_else(|_| v.clone())
                } else {
                    v.clone()
                }
            }
            other => other.clone(),
        };
        decoded.insert(k.clone(), parsed);
    }
    Some(serde_json::Value::Object(decoded))
}

fn short_basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(path)
}

fn summarize_antigravity_tool(
    name: &str,
    args: Option<&serde_json::Value>,
) -> (String, Option<String>) {
    let Some(obj) = args.and_then(|v| v.as_object()) else {
        return (name.to_string(), None);
    };
    let str_field = |k: &str| {
        obj.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match name {
        "run_command" => {
            let cmd = str_field("CommandLine").or_else(|| str_field("command"));
            let summary = str_field("toolSummary")
                .or(cmd)
                .map(|s| clip_chars(s, 140))
                .unwrap_or_else(|| name.to_string());
            let preview = cmd.map(|s| clip_chars(s, MAX_TOOL_RESULT_CHARS));
            (summary, preview)
        }
        "read_file" => {
            let path = str_field("Path").or_else(|| str_field("path"));
            let start = obj.get("StartLine").and_then(|v| v.as_u64());
            let end = obj.get("EndLine").and_then(|v| v.as_u64());
            let summary = match (path, start, end) {
                (Some(p), Some(s), Some(e)) => format!("{}:{s}-{e}", short_basename(p)),
                (Some(p), Some(s), None) => format!("{}:{s}+", short_basename(p)),
                (Some(p), _, _) => short_basename(p).to_string(),
                _ => name.to_string(),
            };
            (summary, path.map(str::to_string))
        }
        "edit_file" => {
            let path = str_field("Path").or_else(|| str_field("path"));
            let edit_count = obj
                .get("Edits")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(1);
            let summary = match (path, edit_count) {
                (Some(p), n) if n > 1 => format!("{} ({n} edits)", short_basename(p)),
                (Some(p), _) => short_basename(p).to_string(),
                _ => name.to_string(),
            };
            (summary, path.map(str::to_string))
        }
        "write_file" => {
            let path = str_field("Path").or_else(|| str_field("path"));
            let summary = path
                .map(|p| short_basename(p).to_string())
                .unwrap_or_else(|| name.to_string());
            (summary, path.map(str::to_string))
        }
        "update_steps" => {
            if let Some(steps) = obj.get("steps").and_then(|v| v.as_array()) {
                let total = steps.len();
                let done = steps
                    .iter()
                    .filter(|s| s.get("status").and_then(|x| x.as_str()) == Some("done"))
                    .count();
                let current = steps
                    .iter()
                    .find(|s| s.get("status").and_then(|x| x.as_str()) == Some("in_progress"))
                    .and_then(|s| s.get("title").and_then(|x| x.as_str()));
                let summary = match current {
                    Some(title) => clip_chars(&format!("Tasks ({done}/{total}) · {title}"), 140),
                    None => format!("Tasks ({done}/{total})"),
                };
                let body = steps
                    .iter()
                    .filter_map(|s| {
                        let title = s.get("title").and_then(|x| x.as_str())?;
                        let icon = match s.get("status").and_then(|x| x.as_str()) {
                            Some("done") => "✓",
                            Some("in_progress") => "▶",
                            Some("failed") => "✗",
                            Some("skipped") => "–",
                            _ => "○",
                        };
                        Some(format!("{icon} {title}"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return (summary, (!body.is_empty()).then_some(body));
            }
            (name.to_string(), None)
        }
        "search_web" => {
            let q = str_field("query").or_else(|| str_field("Query"));
            let summary = q
                .map(|s| clip_chars(s, 140))
                .unwrap_or_else(|| name.to_string());
            (summary, q.map(str::to_string))
        }
        "invoke_subagent" => {
            let role = str_field("Role").or_else(|| str_field("TypeName"));
            let summary = role
                .map(|r| clip_chars(r, 140))
                .unwrap_or_else(|| name.to_string());
            let preview = str_field("Prompt").map(|p| clip_chars(p, MAX_TOOL_RESULT_CHARS));
            (summary, preview)
        }
        "ask_question" => {
            let first_q = obj
                .get("questions")
                .and_then(|q| q.as_array())
                .and_then(|a| a.first())
                .and_then(|q| q.get("question"))
                .and_then(|s| s.as_str());
            let summary = first_q
                .map(|q| clip_chars(q, 140))
                .unwrap_or_else(|| name.to_string());
            (summary, first_q.map(str::to_string))
        }
        _ => {
            let summary = summarize_tool_input(name, args);
            let preview = args.map(|val| clip_chars(&val.to_string(), MAX_TOOL_RESULT_CHARS));
            (summary, preview)
        }
    }
}

fn extract_antigravity_file_diff(
    tool_name: &str,
    args: Option<&serde_json::Value>,
) -> Option<TranscriptEntryKind> {
    let obj = args?.as_object()?;
    let path = obj
        .get("Path")
        .or_else(|| obj.get("path"))
        .or_else(|| obj.get("file_path"))
        .and_then(|v| v.as_str())?
        .to_string();

    match tool_name {
        "edit_file" => {
            let mut diff = String::new();
            if let Some(edits) = obj.get("Edits").and_then(|v| v.as_array()) {
                for (i, edit) in edits.iter().enumerate() {
                    let Some(target) = edit.get("Target").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let Some(replacement) = edit.get("Replacement").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if edits.len() > 1 {
                        diff.push_str(&format!("@@ edit {} @@\n", i + 1));
                    }
                    push_simple_diff_hunk(&mut diff, target, replacement);
                }
            } else if let (Some(target), Some(replacement)) = (
                obj.get("Target").and_then(|v| v.as_str()),
                obj.get("Replacement").and_then(|v| v.as_str()),
            ) {
                push_simple_diff_hunk(&mut diff, target, replacement);
            }
            if diff.is_empty() {
                return None;
            }
            Some(TranscriptEntryKind::FileDiff {
                path,
                unified_diff: clip_chars(&diff, MAX_PREVIEW_CHARS),
            })
        }
        "write_file" => {
            let content = obj.get("Content").and_then(|v| v.as_str())?;
            if content.is_empty() {
                return None;
            }
            let mut diff = String::new();
            for line in content.lines() {
                diff.push('+');
                diff.push_str(line);
                diff.push('\n');
                if diff.len() > MAX_PREVIEW_CHARS * 2 {
                    break;
                }
            }
            Some(TranscriptEntryKind::FileDiff {
                path,
                unified_diff: clip_chars(&diff, MAX_PREVIEW_CHARS),
            })
        }
        _ => None,
    }
}

fn push_simple_diff_hunk(out: &mut String, old: &str, new: &str) {
    for line in old.lines() {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in new.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
}

fn parse_timestamp_ms(v: &serde_json::Value) -> Option<u64> {
    if let Some(ts) = v.get("timestamp") {
        if let Some(n) = ts.as_u64() {
            return Some(n);
        }
        if let Some(s) = ts.as_str()
            && let Some(ms) = parse_rfc3339_utc_ms(s)
        {
            return Some(ms);
        }
    }
    v.get("created_at")
        .and_then(|t| t.as_str())
        .and_then(parse_rfc3339_utc_ms)
}

/// Minimal zero-dependency parser for UTC ISO-8601 timestamps such as
/// `2026-12-07T01:36:21Z` or `2026-12-07T01:36:21.123Z`.
fn parse_rfc3339_utc_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    let body = s.strip_suffix('Z')?;
    let (date, time) = body.split_once('T')?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (hms, frac) = match time.split_once('.') {
        Some((h, f)) => (h, Some(f)),
        None => (time, None),
    };
    let mut t = hms.split(':');
    let hour: u64 = t.next()?.parse().ok()?;
    let min: u64 = t.next()?.parse().ok()?;
    let sec: u64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let ms: u64 = match frac {
        Some(f) if !f.is_empty() => {
            let digits: String = f.chars().take(3).collect();
            let val: u64 = digits.parse().ok()?;
            match digits.len() {
                1 => val * 100,
                2 => val * 10,
                _ => val,
            }
        }
        _ => 0,
    };

    let days = days_from_civil(year, month, day)?;
    let secs = days.checked_mul(86_400)? + hour * 3_600 + min * 60 + sec;
    secs.checked_mul(1_000)?.checked_add(ms)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01 (UTC).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<u64> {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days).ok()
}

fn clip_chars(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let clipped: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_jsonl_parses_user_thinking_tools_diff_and_delta_tails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess-1.jsonl");
        let initial = concat!(
            r#"{"type":"user","message":{"content":"Fix bug in lib.rs"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"model":"claude-opus-4-6","content":[{"type":"thinking","thinking":"Checking lib.rs"},{"type":"tool_use","id":"t1","name":"Edit","input":{"file_path":"src/lib.rs","old_string":"let a = 1;","new_string":"let a = 2;"}}]}}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"Updated src/lib.rs"}]}}"#,
            "\n",
        );
        fs::write(&path, initial).unwrap();

        let mut tailer = TranscriptTailer::new(
            7,
            Some(CLIAgent::Claude),
            Some("sess-1".into()),
            Some(path.clone()),
        );
        let first = tailer.poll_since(0);
        assert!(first.available);
        assert!(!first.reset);
        assert_eq!(first.entries.len(), 5);
        assert!(matches!(
            &first.entries[0].kind,
            TranscriptEntryKind::UserMessage { text } if text == "Fix bug in lib.rs"
        ));
        assert!(matches!(
            &first.entries[1].kind,
            TranscriptEntryKind::Thinking { .. }
        ));
        assert!(matches!(
            &first.entries[2].kind,
            TranscriptEntryKind::ToolUse { name, .. } if name == "Edit"
        ));
        assert!(matches!(
            &first.entries[3].kind,
            TranscriptEntryKind::FileDiff { path, unified_diff }
                if path == "src/lib.rs" && unified_diff.contains("-let a = 1;") && unified_diff.contains("+let a = 2;")
        ));
        assert!(matches!(
            &first.entries[4].kind,
            TranscriptEntryKind::ToolResult { output_preview, is_error: false, .. }
                if output_preview == "Updated src/lib.rs"
        ));

        // Append assistant final reply and verify incremental delta fetch.
        let mut appended = initial.to_string();
        appended.push_str(
            r#"{"type":"assistant","message":{"model":"claude-opus-4-6","content":[{"type":"text","text":"Fixed `a` to `2`."}]}}"#,
        );
        appended.push('\n');
        fs::write(&path, appended).unwrap();

        let delta = tailer.poll_since(first.next_seq);
        assert!(delta.available);
        assert!(!delta.reset);
        assert_eq!(delta.entries.len(), 1);
        assert_eq!(delta.entries[0].seq, 6);
        assert!(matches!(
            &delta.entries[0].kind,
            TranscriptEntryKind::AssistantText { markdown, model }
                if markdown == "Fixed `a` to `2`." && model.as_deref() == Some("claude-opus-4-6")
        ));

        // Truncate file to simulate `/clear` and confirm `reset: true`.
        fs::write(
            &path,
            r#"{"type":"user","message":{"content":"Fresh start"}}"#,
        )
        .unwrap();
        let after_clear = tailer.poll_since(delta.next_seq);
        assert!(after_clear.reset);
        assert_eq!(after_clear.entries.len(), 1);
        assert_eq!(after_clear.next_seq, 1);
    }

    #[test]
    fn codex_jsonl_parses_messages_reasoning_and_function_calls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-abc.jsonl");
        let body = concat!(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Run tests"}]}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"reasoning","summary":[{"text":"Will run cargo test"}]}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"c1","name":"shell","arguments":"{\"command\":\"cargo test\"}"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"ok"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"All green!"}]}}"#,
            "\n",
        );
        fs::write(&path, body).unwrap();

        let mut tailer = TranscriptTailer::new(
            9,
            Some(CLIAgent::Codex),
            Some("abc".into()),
            Some(path),
        );
        let batch = tailer.poll_since(0);
        assert!(batch.available);
        assert_eq!(batch.entries.len(), 5);
        assert!(matches!(
            &batch.entries[2].kind,
            TranscriptEntryKind::ToolUse { summary, .. } if summary == "cargo test"
        ));
        assert!(matches!(
            &batch.entries[4].kind,
            TranscriptEntryKind::AssistantText { markdown, .. } if markdown == "All green!"
        ));
    }

    #[test]
    fn antigravity_jsonl_parses_full_timeline_diffs_and_in_place_updates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transcript_full.jsonl");
        let initial = concat!(
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-07T02:05:39Z","content":"<USER_REQUEST>\n完美支持 agy\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-07T10:05:39+08:00.\n</ADDITIONAL_METADATA>"}"#,
            "\n",
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T02:05:40Z","model":"gemini-4-neon-xhigh","thinking":"Inspecting transcript format","tool_calls":[{"name":"edit_file","args":{"Path":"/repo/src/lib.rs","Edits":[{"Target":"let x = 1;","Replacement":"let x = 2;"}]}},{"name":"run_command","args":{"CommandLine":"cargo test","toolSummary":"Run unit tests"}},{"name":"update_steps","args":{"steps":[{"title":"Parse agy","status":"done"},{"title":"Run tests","status":"in_progress"}]}}]}"#,
            "\n",
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-07T02:05:41Z","content":"Created At: 2026-12-07T10:05:41+08:00\nCompleted At: 2026-12-07T10:05:41+08:00\nMade 1 replacement"}"#,
            "\n",
            r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"RUNNING","created_at":"2026-12-07T02:05:42Z","content":"Created At: 2026-12-07T10:05:42+08:00\nTool is running as a background task"}"#,
            "\n",
            r#"{"step_index":4,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-07T02:05:42Z","content":"OK"}"#,
            "\n",
        );
        fs::write(&path, initial).unwrap();

        let mut tailer = TranscriptTailer::new(
            12,
            Some(CLIAgent::Antigravity),
            Some("conv-1".into()),
            Some(path.clone()),
        );
        let first = tailer.poll_since(0);
        assert!(first.available);
        assert!(!first.reset);
        // Expected entries:
        // 0: UserMessage ("完美支持 agy")
        // 1: Thinking
        // 2: ToolUse (edit_file)
        // 3: FileDiff (/repo/src/lib.rs)
        // 4: ToolUse (run_command)
        // 5: ToolUse (update_steps)
        // 6: ToolResult (edit_file)
        // 7: ToolResult (run_command, RUNNING)
        // (step 4 update_steps "OK" skipped!)
        assert_eq!(first.entries.len(), 8);
        assert!(first.entries[0].timestamp_ms.is_some());
        assert!(matches!(
            &first.entries[0].kind,
            TranscriptEntryKind::UserMessage { text } if text == "完美支持 agy"
        ));
        assert!(matches!(
            &first.entries[2].kind,
            TranscriptEntryKind::ToolUse { name, summary, .. }
                if name == "edit_file" && summary == "lib.rs"
        ));
        assert!(matches!(
            &first.entries[3].kind,
            TranscriptEntryKind::FileDiff { path, unified_diff }
                if path == "/repo/src/lib.rs"
                    && unified_diff.contains("-let x = 1;")
                    && unified_diff.contains("+let x = 2;")
        ));
        assert!(matches!(
            &first.entries[4].kind,
            TranscriptEntryKind::ToolUse { name, summary, input_preview, .. }
                if name == "run_command"
                    && summary == "Run unit tests"
                    && input_preview.as_deref() == Some("cargo test")
        ));
        assert!(matches!(
            &first.entries[5].kind,
            TranscriptEntryKind::ToolUse { name, summary, input_preview, .. }
                if name == "update_steps"
                    && summary.contains("1/2")
                    && input_preview.as_deref().is_some_and(|s| s.contains("✓ Parse agy"))
        ));
        assert!(matches!(
            &first.entries[6].kind,
            TranscriptEntryKind::ToolResult { name, output_preview, is_error: false, .. }
                if name.as_deref() == Some("edit_file") && output_preview == "Made 1 replacement"
        ));
        assert!(matches!(
            &first.entries[7].kind,
            TranscriptEntryKind::ToolResult { name, .. }
                if name.as_deref() == Some("run_command")
        ));

        // Simulate in-place step 3 update (RUNNING -> DONE) + final assistant reply.
        let updated = initial.replace(
            r#""status":"RUNNING","created_at":"2026-12-07T02:05:42Z","content":"Created At: 2026-12-07T10:05:42+08:00\nTool is running as a background task""#,
            r#""status":"DONE","created_at":"2026-12-07T02:05:42Z","content":"Created At: 2026-12-07T10:05:42+08:00\nCompleted At: 2026-12-07T10:05:45+08:00\nCommand exited with code 0.\nall tests passed""#,
        ) + r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-07T02:05:46Z","model":"gemini-4-neon-xhigh","content":"全部完成！"}"#
            + "\n";
        fs::write(&path, updated).unwrap();

        let second = tailer.poll_since(first.next_seq);
        assert!(second.available);
        assert!(second.reset, "in-place update of an earlier step must trigger reset");
        assert_eq!(second.entries.len(), 9);
        assert!(matches!(
            &second.entries[8].kind,
            TranscriptEntryKind::AssistantText { markdown, model }
                if markdown == "全部完成！" && model.as_deref() == Some("gemini-4-neon-xhigh")
        ));
    }

    #[test]
    fn antigravity_compact_jsonl_decodes_stringified_args_and_discovers_path() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir
            .path()
            .join(".gemini")
            .join("antigravity-cli")
            .join("brain")
            .join("sess-agy")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs).unwrap();
        let compact = logs.join("transcript.jsonl");
        fs::write(
            &compact,
            concat!(
                r#"{"step_index":0,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"edit_file","args":{"Path":"\"/repo/a.rs\"","Target":"\"old\"","Replacement":"\"new\""}}]}"#,
                "\n",
                r##"{"step_index":1,"source":"SYSTEM","type":"CHECKPOINT","status":"DONE","content":"# Resuming"}"##,
                "\n",
                r#"{"step_index":2,"source":"SYSTEM","type":"ERROR_MESSAGE","status":"DONE","error":"rate limited"}"#,
                "\n",
            ),
        )
        .unwrap();

        let found = discover_antigravity_transcript(dir.path(), "sess-agy")
            .expect("should find compact transcript.jsonl");
        assert_eq!(found, compact);

        let entries = parse_transcript_file(&found, Some(CLIAgent::Antigravity)).unwrap();
        assert_eq!(entries.len(), 4);
        assert!(matches!(
            &entries[1].kind,
            TranscriptEntryKind::FileDiff { path, unified_diff }
                if path == "/repo/a.rs" && unified_diff.contains("-old") && unified_diff.contains("+new")
        ));
        assert!(matches!(
            &entries[2].kind,
            TranscriptEntryKind::SystemNotice { text } if text == "Context compacted"
        ));
        assert!(matches!(
            &entries[3].kind,
            TranscriptEntryKind::ToolResult { is_error: true, output_preview, .. }
                if output_preview == "rate limited"
        ));

        // When `transcript_full.jsonl` also exists, discovery must prefer it.
        let full = logs.join("transcript_full.jsonl");
        fs::write(&full, "").unwrap();
        let preferred = discover_antigravity_transcript(dir.path(), "sess-agy").unwrap();
        assert_eq!(preferred, full);
    }
}
