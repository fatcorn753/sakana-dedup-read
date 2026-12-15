//! `@me/dedup-read` — short-circuits redundant `read_file` calls on unchanged files.
//!
//! Safety guarantees:
//! 1. Verifies file `(len, mtime_sec, mtime_nsec)` via WASI read-only metadata before
//!    short-circuiting, so any external or bash modification forces a fresh read.
//! 2. Invalidates tracked entries when `write_file` / `edit_file` / `apply_patch` touch a path.
//! 3. Detects context compaction (`messages.len()` decreasing in `model.before_call`)
//!    and clears all tracked entries so the model can re-read after compaction.
//! 4. If the model immediately retries the exact same short-circuited read, lets it through
//!    once so the model is never stuck.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings;

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use sakanacode_sdk::middleware as protocol;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use protocol::{MiddlewareEventEnvelope, MiddlewareEventPayload};

const PLUGIN_API: &str = "sakanacode.middleware.v0";

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Params {
    pub min_bytes: u64,
    pub max_entries: usize,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            min_bytes: 1500,
            max_entries: 64,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub size: u64,
    pub mtime_sec: u64,
    pub mtime_nsec: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ReadRecord {
    pub key: String,
    pub path: String,
    pub fingerprint: FileFingerprint,
    pub short_circuited_once: bool,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct State {
    pub last_message_count: usize,
    pub records: Vec<ReadRecord>,
}

#[cfg(target_arch = "wasm32")]
struct GuestComponent;

#[cfg(target_arch = "wasm32")]
impl bindings::Guest for GuestComponent {
    fn handle(event_json: String) -> String {
        let params: Params =
            serde_json::from_str(&bindings::sakanacode::middleware::host::parameters())
                .unwrap_or_default();
        let mut state: State =
            serde_json::from_str(&bindings::sakanacode::middleware::host::get_state())
                .unwrap_or_default();
        let (resp, dirty) = handle_event(&event_json, &params, &mut state);
        if dirty {
            if let Ok(s) = serde_json::to_string(&state) {
                bindings::sakanacode::middleware::host::set_state(&s);
            }
        }
        resp
    }

    fn slash_commands(_context_json: String) -> String {
        protocol::no_slash_commands()
    }
}

#[cfg(target_arch = "wasm32")]
bindings::export!(GuestComponent with_types_in bindings);

fn response(invocation_id: &str, actions: Vec<Value>) -> String {
    json!({
        "plugin_api": PLUGIN_API,
        "invocation_id": invocation_id,
        "actions": actions,
    })
    .to_string()
}

fn normalize_path(cwd: &str, raw: &str) -> String {
    let p = Path::new(raw);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        Path::new(cwd).join(p)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out.to_string_lossy().into_owned()
}

fn file_fingerprint(path: &str) -> Option<FileFingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let (mtime_sec, mtime_nsec) = mtime
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    Some(FileFingerprint {
        size: meta.len(),
        mtime_sec,
        mtime_nsec,
    })
}

fn parse_read_args(cwd: &str, tool_input: &str) -> Option<(String, String, u64, u64)> {
    let v: Value = serde_json::from_str(tool_input).ok()?;
    let raw_path = v.get("path").and_then(Value::as_str)?;
    let norm = normalize_path(cwd, raw_path);
    let offset = v.get("offset").and_then(Value::as_u64).unwrap_or(1).max(1);
    let limit = v.get("limit").and_then(Value::as_u64).unwrap_or(2000).max(1);
    let key = format!("{norm}#{offset}:{limit}");
    Some((key, norm, offset, limit))
}

fn invalidate_path(state: &mut State, path: &str) -> bool {
    let before = state.records.len();
    state.records.retain(|r| r.path != path);
    state.records.len() != before
}

pub fn handle_event(event_json: &str, params: &Params, state: &mut State) -> (String, bool) {
    let Ok(event) = serde_json::from_str::<MiddlewareEventEnvelope>(event_json) else {
        return (response("", Vec::new()), false);
    };
    let cwd = &event.runtime.cwd;

    match &event.payload {
        MiddlewareEventPayload::ModelBeforeCallPayload(payload) => {
            let count = payload.messages.len();
            let mut dirty = false;
            if count < state.last_message_count && !state.records.is_empty() {
                // Context compaction occurred — forget prior reads.
                state.records.clear();
                dirty = true;
            }
            if count != state.last_message_count {
                state.last_message_count = count;
                dirty = true;
            }
            (response(&event.invocation_id, Vec::new()), dirty)
        }

        MiddlewareEventPayload::ToolBeforeExecutePayload(payload) => {
            if payload.tool_name != "read_file" {
                return (response(&event.invocation_id, Vec::new()), false);
            }
            let Some((key, norm_path, offset, limit)) = parse_read_args(cwd, &payload.tool_input) else {
                return (response(&event.invocation_id, Vec::new()), false);
            };
            let Some(fp) = file_fingerprint(&norm_path) else {
                return (response(&event.invocation_id, Vec::new()), false);
            };
            if fp.size < params.min_bytes {
                return (response(&event.invocation_id, Vec::new()), false);
            }

            if let Some(pos) = state.records.iter().position(|r| r.key == key) {
                if state.records[pos].fingerprint == fp {
                    if state.records[pos].short_circuited_once {
                        // Escape hatch: model explicitly retried after notice, let it read fresh.
                        state.records[pos].short_circuited_once = false;
                        return (response(&event.invocation_id, Vec::new()), true);
                    }
                    state.records[pos].short_circuited_once = true;
                    let msg = format!(
                        "[dedup-read] `{norm_path}` (offset={offset}, limit={limit}, {} bytes) was already read earlier in this session and has not changed on disk. Refer to the earlier read_file output in this conversation (or call read_file again to force a fresh copy).",
                        fp.size
                    );
                    return (
                        response(
                            &event.invocation_id,
                            vec![json!({
                                "type": "tool.short_circuit",
                                "result": msg,
                                "exit_code": 0,
                            })],
                        ),
                        true,
                    );
                } else {
                    // File changed on disk — drop stale entry and let read proceed.
                    state.records.remove(pos);
                    return (response(&event.invocation_id, Vec::new()), true);
                }
            }
            (response(&event.invocation_id, Vec::new()), false)
        }

        MiddlewareEventPayload::ToolAfterExecutePayload(payload) => {
            if payload.tool_name == "read_file" {
                if !payload.success {
                    return (response(&event.invocation_id, Vec::new()), false);
                }
                let Some((key, norm_path, _, _)) = parse_read_args(cwd, &payload.tool_input) else {
                    return (response(&event.invocation_id, Vec::new()), false);
                };
                let Some(fp) = file_fingerprint(&norm_path) else {
                    return (response(&event.invocation_id, Vec::new()), false);
                };
                if fp.size < params.min_bytes {
                    return (response(&event.invocation_id, Vec::new()), false);
                }
                state.records.retain(|r| r.key != key);
                state.records.push(ReadRecord {
                    key,
                    path: norm_path,
                    fingerprint: fp,
                    short_circuited_once: false,
                });
                let cap = params.max_entries.max(8);
                if state.records.len() > cap {
                    let excess = state.records.len() - cap;
                    state.records.drain(0..excess);
                }
                return (response(&event.invocation_id, Vec::new()), true);
            }

            if matches!(payload.tool_name.as_str(), "write_file" | "edit_file") {
                if let Ok(v) = serde_json::from_str::<Value>(&payload.tool_input) {
                    if let Some(p) = v
                        .get("path")
                        .or_else(|| v.get("file_path"))
                        .and_then(Value::as_str)
                    {
                        let norm = normalize_path(cwd, p);
                        let dirty = invalidate_path(state, &norm);
                        return (response(&event.invocation_id, Vec::new()), dirty);
                    }
                }
            } else if payload.tool_name == "apply_patch" && !state.records.is_empty() {
                state.records.clear();
                return (response(&event.invocation_id, Vec::new()), true);
            }

            (response(&event.invocation_id, Vec::new()), false)
        }

        _ => (response(&event.invocation_id, Vec::new()), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_before(cwd: &str, tool_input: &str) -> String {
        json!({
            "plugin_api": PLUGIN_API,
            "module_id": "@me/dedup-read",
            "invocation_id": "inv1",
            "session_id": "s1",
            "point": "tool.before_execute",
            "timestamp_ms": 1,
            "runtime": { "cwd": cwd, "is_subagent": false, "ui_kind": "cli" },
            "limits": { "timeout_ms": 2000, "memory_mb": 32, "max_output_bytes": 16384 },
            "state": {},
            "payload": {
                "point": "tool_before_execute",
                "tool_name": "read_file",
                "call_id": "c1",
                "tool_input": tool_input
            }
        })
        .to_string()
    }

    fn env_after(cwd: &str, tool_name: &str, tool_input: &str) -> String {
        json!({
            "plugin_api": PLUGIN_API,
            "module_id": "@me/dedup-read",
            "invocation_id": "inv2",
            "session_id": "s1",
            "point": "tool.after_execute",
            "timestamp_ms": 2,
            "runtime": { "cwd": cwd, "is_subagent": false, "ui_kind": "cli" },
            "limits": { "timeout_ms": 2000, "memory_mb": 32, "max_output_bytes": 16384 },
            "state": {},
            "payload": {
                "point": "tool_after_execute",
                "tool_name": tool_name,
                "call_id": "c1",
                "tool_input": tool_input,
                "tool_result": "ok",
                "success": true
            }
        })
        .to_string()
    }

    #[test]
    fn dedups_unchanged_file_and_allows_retry_or_modified_file() {
        let dir = std::env::temp_dir().join(format!("dedup_read_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("big.rs");
        std::fs::write(&file, "x".repeat(3000)).unwrap();

        let cwd = dir.to_string_lossy().to_string();
        let input = json!({ "path": "big.rs" }).to_string();
        let params = Params::default();
        let mut state = State::default();

        // 1st read: passes through and gets recorded
        let (r1, _) = handle_event(&env_before(&cwd, &input), &params, &mut state);
        assert!(!r1.contains("tool.short_circuit"), "{r1}");
        let raw_after = env_after(&cwd, "read_file", &input);
        let _: MiddlewareEventEnvelope = serde_json::from_str(&raw_after).unwrap();
        let (_, dirty) = handle_event(&raw_after, &params, &mut state);
        assert!(dirty);

        // 2nd identical read: short-circuited!
        let (r2, _) = handle_event(&env_before(&cwd, &input), &params, &mut state);
        assert!(r2.contains("tool.short_circuit"), "{r2}");
        assert!(r2.contains("[dedup-read]"), "{r2}");

        // 3rd immediate retry: escape hatch lets it through!
        let (r3, _) = handle_event(&env_before(&cwd, &input), &params, &mut state);
        assert!(!r3.contains("tool.short_circuit"), "{r3}");

        // Edit invalidates record -> next read passes through
        let edit_in = json!({ "file_path": "big.rs" }).to_string();
        handle_event(&env_after(&cwd, "edit_file", &edit_in), &params, &mut state);
        let (r4, _) = handle_event(&env_before(&cwd, &input), &params, &mut state);
        assert!(!r4.contains("tool.short_circuit"), "{r4}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
