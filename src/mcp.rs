use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::call::{Call, Output};
use crate::desktop::{
    Desktop, Isolation, MAX_HEIGHT, MAX_TYPE_CHARS, MAX_WIDTH, check_control, check_text,
};
use crate::diagnostics::debug;
use crate::error::{Code, ToolError};
use crate::geometry::{self, Region};
use crate::input::Button;
use crate::policy::{Action, Intent, parse_intent};
use crate::screen::Frame;
use crate::{approval, chord, runtime};

fn coordinate(value: &Value, key: &str) -> Result<u32, ToolError> {
    value[key]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| ToolError::invalid(format!("{key} must be a non-negative integer")))
}

fn point(args: &Value) -> Result<(u32, u32), ToolError> {
    Ok((coordinate(args, "x")?, coordinate(args, "y")?))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| ToolError::invalid(format!("{key} must be a string"))),
    }
}

fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    optional_str(args, key)?.ok_or_else(|| ToolError::invalid(format!("{key} must be a string")))
}

fn declaration(args: &Value) -> Result<(Intent, Option<&str>), ToolError> {
    let name = optional_str(args, "intent")?.unwrap_or("ordinary");
    let intent = parse_intent(name).ok_or_else(|| ToolError::invalid("unknown action intent"))?;
    Ok((intent, optional_str(args, "domain")?))
}

fn button(args: &Value) -> Result<Button, ToolError> {
    match optional_str(args, "button")? {
        None => Ok(Button::Left),
        Some(name) => Button::parse(name).map_err(ToolError::invalid),
    }
}

fn check_allowed_keys(args: &Value, allowed: &[&str]) -> Result<(), ToolError> {
    let object = args
        .as_object()
        .ok_or_else(|| ToolError::invalid("tool arguments must be an object"))?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(ToolError::invalid(format!("unknown argument {key:?}")));
    }
    Ok(())
}

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
const DEFAULT_WINDOW_TIMEOUT_MS: u64 = 10_000;
const MAX_WINDOW_TIMEOUT_MS: u64 = 60_000;
const MAX_WAIT_MS: u64 = 30_000;
const MAX_KEY_LEN: usize = 256;
const MAX_CLICKS: u64 = 3;
const MAX_NOTCHES: i64 = 20;
const SAMPLE_INTERVAL: Duration = Duration::from_millis(100);
const NOTE_POLL: Duration = Duration::from_secs(1);

// The levels of notifications/message, from the least to the most severe.
const LOG_LEVELS: [&str; 8] = [
    "debug",
    "info",
    "notice",
    "warning",
    "error",
    "critical",
    "alert",
    "emergency",
];
const NOTE_LEVEL: &str = "notice";

pub const NOTE_MARKER: &str = "[sellaite] Note from the user";

const INSTRUCTIONS: &str = "While a desktop runs, the user watches it in the sellaite dashboard and can send you a short note. sellaite appends each note, exactly once, as its own text item to the result of your next tool call, after the tool's own output, starting with \"[sellaite] Note from the user\". A result that carries notes has no structured content, so that clients show its text items. The note comes from the user who runs you: read it and take it into account before your next step, as if the user had said it in the conversation.";

#[derive(Default)]
pub struct Server {
    desktop: Option<Desktop>,
    approval: approval::Options,
    shared: Arc<Shared>,
}

/// What the reader, the executor and the note watcher share.
#[derive(Default)]
struct Shared {
    calls: Mutex<HashMap<String, Arc<AtomicBool>>>,
    notes: Mutex<NoteWatch>,
}

#[derive(Default)]
struct NoteWatch {
    /// Whether the client asked for messages of the level of notes.
    enabled: bool,
    desktop: Option<PathBuf>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A `tools/call` request that waits for the executor.
struct Job {
    id: Value,
    name: String,
    arguments: Value,
    progress_token: Option<Value>,
    cancelled: Arc<AtomicBool>,
}

enum Routed {
    Nothing,
    Reply(Value),
    Run(Job),
}

fn button_schema() -> Value {
    json!({"type": "string", "enum": ["left", "right", "middle"], "description": "Default left"})
}

fn intent_schema(description: &str) -> Value {
    json!({
        "type": "string",
        "enum": ["ordinary", "send", "submit", "purchase", "password", "navigate"],
        "description": description
    })
}

fn domain_schema() -> Value {
    json!({"type": "string", "description": "Destination hostname when intent is navigate"})
}

fn tools() -> Value {
    json!([
        {
            "name": "start_desktop",
            "description": "Start the agent's own headless desktop (sway) with an agent seat and a user seat. The agent's clicks and keystrokes go only to the agent seat. The user watches the desktop in the sellaite dashboard and can pause the agent; while it is paused, launch, move, click, drag, scroll, type and key return an error. ApprovalTargets says whether sensitive targets can be detected through AT-SPI2 (Available, Unavailable or Disabled). The user can also send a note from the dashboard: it is appended once to the result of the next tool call as a text item starting with \"[sellaite] Note from the user\"; take it into account before the next step. Open applications in it with launch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "width": {"type": "integer", "minimum": 1, "maximum": MAX_WIDTH, "description": "Width in pixels (default 1280)"},
                    "height": {"type": "integer", "minimum": 1, "maximum": MAX_HEIGHT, "description": "Height in pixels (default 720)"},
                    "xwayland": {"type": ["boolean", "null"], "default": true, "description": "Enable Xwayland for X11 applications (default true)"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_desktop_status",
            "description": "Inspect the desktop's dimensions, pause reason, approval target detection (ApprovalTargets) and the liveness of sway, both VNC workers and the user-seat watcher. Works while paused and sends no input.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "stop_desktop",
            "description": "Stop the desktop and every application running in it.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "launch",
            "description": "Start a program inside the desktop, detached, with the desktop's WAYLAND_DISPLAY, XDG_RUNTIME_DIR and SWAYSOCK, and its Xwayland DISPLAY when sway runs Xwayland, so X11 programs open too. stop_desktop stops it and every process it started. With wait_for_window, returns after a window of the program (or of a process it started) has mapped; a new window gets the agent seat's keyboard focus, so type and key can follow without a click. Returns Pid, Log and, when waited, Window (Id, AppId, Pid, Name, and Class for an X11 window).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "argv": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "The program and its arguments, such as [\"foot\"]; no shell is involved"},
                    "isolation": {"type": "string", "enum": ["shared", "private"], "default": "shared", "description": "shared: the program uses the user's HOME and D-Bus session. private: it gets an empty home directory that lasts as long as the desktop, and no D-Bus session, so it finds no profile or login of the user by default and its controls are not detected for approval. It still runs as the same operating-system user"},
                    "wait_for_window": {"type": "boolean", "description": "Wait until a window has mapped (default false)"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": MAX_WINDOW_TIMEOUT_MS, "description": "How long to wait for the window (default 10000)"}
                },
                "required": ["argv"],
                "additionalProperties": false
            }
        },
        {
            "name": "wait",
            "description": "Sleep for the given number of milliseconds (at most 30000), for example to let an application finish drawing before a screenshot.",
            "inputSchema": {
                "type": "object",
                "properties": {"milliseconds": {"type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS}},
                "required": ["milliseconds"],
                "additionalProperties": false
            }
        },
        {
            "name": "wait_for_stable_screen",
            "description": "Wait until sampled desktop screenshots match for quiet_ms (timeout_ms must exceed quiet_ms). With region, only that part of the desktop counts; with max_changed_pixels, a sample matches while at most that many pixels differ from the first one of the quiet period, for example under a blinking caret. Returns an error while the user has taken over the desktop. Use after a window maps or an action starts drawing. Increase quiet_ms for slow startup; this does not detect a shell prompt specifically.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "quiet_ms": {"type": "integer", "minimum": 100, "maximum": MAX_WAIT_MS, "default": 500},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": MAX_WAIT_MS, "default": 10000},
                    "region": {
                        "type": "object",
                        "description": "The rectangle to compare (default the whole desktop)",
                        "properties": {
                            "x": {"type": "integer", "minimum": 0},
                            "y": {"type": "integer", "minimum": 0},
                            "width": {"type": "integer", "minimum": 1},
                            "height": {"type": "integer", "minimum": 1}
                        },
                        "required": ["x", "y", "width", "height"],
                        "additionalProperties": false
                    },
                    "max_changed_pixels": {"type": "integer", "minimum": 0, "default": 0}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "screenshot",
            "description": "Capture the whole desktop as a PNG image. Returns an error while the user has taken over the desktop, because the user may be entering something private.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "move",
            "description": "Move the agent's pointer to (x, y) without pressing a button, for example to open a hover menu or a tooltip.",
            "inputSchema": {
                "type": "object",
                "properties": {"x": {"type": "integer", "minimum": 0}, "y": {"type": "integer", "minimum": 0}},
                "required": ["x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "click",
            "description": "Move the agent's pointer to (x, y) and click. Only the agent seat's pointer and focus move.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "minimum": 0},
                    "y": {"type": "integer", "minimum": 0},
                    "button": button_schema(),
                    "count": {"type": "integer", "minimum": 1, "maximum": MAX_CLICKS, "default": 1, "description": "2 for a double click, 3 for a triple click"},
                    "intent": intent_schema("Declare sensitive actions, including clicking links that leave the allowed domains"),
                    "domain": domain_schema()
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "drag",
            "description": "Press a button at (x, y), move the agent's pointer in a straight line to (to_x, to_y) and release it there, for example to move a window, select text or drop a file. When the user pauses the agent on the way, the pointer returns to (x, y) before the release.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "minimum": 0},
                    "y": {"type": "integer", "minimum": 0},
                    "to_x": {"type": "integer", "minimum": 0},
                    "to_y": {"type": "integer", "minimum": 0},
                    "button": button_schema(),
                    "intent": intent_schema("Declare a sensitive drop, such as one that sends or uploads a file"),
                    "domain": domain_schema()
                },
                "required": ["x", "y", "to_x", "to_y"],
                "additionalProperties": false
            }
        },
        {
            "name": "scroll",
            "description": "Move the agent's pointer to (x, y) and turn the wheel there by dx and dy notches. Positive dy scrolls down and positive dx scrolls right.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "minimum": 0},
                    "y": {"type": "integer", "minimum": 0},
                    "dx": {"type": "integer", "minimum": -MAX_NOTCHES, "maximum": MAX_NOTCHES, "default": 0},
                    "dy": {"type": "integer", "minimum": -MAX_NOTCHES, "maximum": MAX_NOTCHES, "default": 0}
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "type",
            "description": "Type text into the window that has the agent seat's keyboard focus. The only control characters are newline, tab, backspace and escape; use \\n instead of \\r\\n. An X11 window receives printable ASCII and these 4 characters. Other characters return an error.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "maxLength": MAX_TYPE_CHARS},
                    "intent": intent_schema("Declare sensitive text entry, such as typing passwords, submitting forms, or entering URLs outside the allowed domains"),
                    "domain": domain_schema()
                },
                "required": ["text"],
                "additionalProperties": false
            }
        },
        {
            "name": "key",
            "description": "Press a key or a chord on the agent seat's keyboard, such as Return, ctrl+l or alt+Tab. Modifiers (shift, ctrl, alt, super) are held as modifier state while the key is pressed. The key is one character or Return, Tab, Escape, BackSpace, Delete, Insert, Home, End, Page_Up, Page_Down, Left, Right, Up, Down, space, plus, Menu, Print or F1 to F24.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"type": "string", "maxLength": MAX_KEY_LEN, "description": "Modifiers and a key joined by +"},
                    "intent": intent_schema("Declare a sensitive key press, such as Return that sends a message or submits a form"),
                    "domain": domain_schema()
                },
                "required": ["keys"],
                "additionalProperties": false
            }
        }
    ])
}

fn text_result(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}]})
}

fn structured_result(body: Value) -> Value {
    let mut result = text_result(body.to_string());
    result["structuredContent"] = body;
    result
}

// The message is part of the structured content too, because Claude Code shows
// only the structured content of a result that has it.
fn error_result(error: ToolError) -> Value {
    json!({
        "content": [{"type": "text", "text": error.message}],
        "structuredContent": {"Code": error.code, "Message": error.message},
        "isError": true
    })
}

fn rpc_error(id: &Value, code: i32, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn note_text(text: &str) -> String {
    format!(
        "{NOTE_MARKER} (sent from the sellaite dashboard while you were working; shown once):\n{text}"
    )
}

fn bounded(args: &Value, key: &str, default: Option<u64>, max: u64) -> Result<u64, ToolError> {
    let value = match args.get(key) {
        None | Some(Value::Null) => {
            default.ok_or_else(|| ToolError::invalid(format!("{key} is required")))?
        }
        Some(v) => v
            .as_u64()
            .ok_or_else(|| ToolError::invalid(format!("{key} must be a non-negative integer")))?,
    };
    if value > max {
        return Err(ToolError::invalid(format!("{key} must be at most {max}")));
    }
    Ok(value)
}

fn dimension(args: &Value, key: &str, default: u32, max: u32) -> Result<u32, ToolError> {
    let value = match args.get(key) {
        None | Some(Value::Null) => default,
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| ToolError::invalid(format!("{key} must be a positive integer")))?,
    };
    if value == 0 {
        return Err(ToolError::invalid(format!("{key} must be at least 1")));
    }
    if value > max {
        return Err(ToolError::invalid(format!("{key} must be at most {max}")));
    }
    Ok(value)
}

fn notches(args: &Value, key: &str) -> Result<i32, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v
            .as_i64()
            .filter(|n| (-MAX_NOTCHES..=MAX_NOTCHES).contains(n))
            .map(|n| n as i32)
            .ok_or_else(|| {
                ToolError::invalid(format!(
                    "{key} must be an integer from -{MAX_NOTCHES} to {MAX_NOTCHES}"
                ))
            }),
    }
}

fn boolean(args: &Value, key: &str, default: bool) -> Result<bool, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| ToolError::invalid(format!("{key} must be a boolean"))),
    }
}

fn check_inside(what: &str, point: (u32, u32), size: (u32, u32)) -> Result<(), ToolError> {
    if geometry::inside(size, point) {
        return Ok(());
    }
    Err(ToolError::invalid(format!(
        "{what} ({}, {}) is outside the {}x{} desktop",
        point.0, point.1, size.0, size.1
    )))
}

fn region(args: &Value, size: (u32, u32)) -> Result<Option<Region>, ToolError> {
    let value = match args.get("region") {
        None | Some(Value::Null) => return Ok(None),
        Some(value) if value.is_object() => value,
        Some(_) => return Err(ToolError::invalid("region must be an object")),
    };
    check_allowed_keys(value, &["x", "y", "width", "height"])?;
    let (x, y) = point(value)?;
    let (width, height) = (coordinate(value, "width")?, coordinate(value, "height")?);
    Region::new(size, x, y, width, height)
        .map(Some)
        .ok_or_else(|| {
            ToolError::invalid(format!(
                "region {width}x{height} at ({x}, {y}) is empty or not inside the {}x{} desktop",
                size.0, size.1
            ))
        })
}

/// Refuses a capture while the user controls the desktop, when the screen may
/// show what the user enters.
fn check_visible(desktop: &Desktop) -> Result<(), ToolError> {
    if desktop.taking_over() {
        return Err(ToolError::new(
            Code::TakenOver,
            "the user has taken over the desktop, so its screen is private; wait until the user gives it back",
        ));
    }
    Ok(())
}

impl Server {
    pub fn new(approval: approval::Options) -> Self {
        Self {
            approval,
            ..Self::default()
        }
    }

    fn take_notes(&self) -> Vec<String> {
        self.desktop
            .as_ref()
            .map(Desktop::take_notes)
            .unwrap_or_default()
    }

    /// Runs a tool. A cancelled call has no result, and leaves the notes for
    /// the next call.
    fn call_tool(&mut self, name: &str, args: &Value, call: &mut Call) -> Option<Value> {
        if call.is_cancelled() {
            return None;
        }
        let mut notes = if name == "stop_desktop" {
            self.take_notes()
        } else {
            Vec::new()
        };
        let started = Instant::now();
        let result = self.call(name, args, call);
        debug(|| {
            let outcome = match &result {
                Ok(_) => "ok".to_string(),
                Err(error) => format!("{:?}", error.code),
            };
            format!(
                "tool {name:?}: {outcome} after {} ms",
                started.elapsed().as_millis()
            )
        });
        // stop_desktop has already taken the notes, so it always answers.
        if call.is_cancelled() && notes.is_empty() {
            return None;
        }
        let mut result = result.unwrap_or_else(error_result);
        notes.extend(self.take_notes());
        if notes.is_empty() {
            return Some(result);
        }
        let notes: Vec<String> = notes.iter().map(|n| note_text(n)).collect();
        if let Some(content) = result["content"].as_array_mut() {
            content.extend(notes.iter().map(|n| json!({"type": "text", "text": n})));
        }
        if let Some(object) = result.as_object_mut() {
            object.remove("structuredContent");
        }
        Some(result)
    }

    fn desktop(&mut self) -> Result<&mut Desktop, ToolError> {
        self.desktop.as_mut().ok_or_else(|| {
            ToolError::new(
                Code::NoDesktop,
                "no desktop is running; call start_desktop first",
            )
        })
    }

    fn input_desktop(&mut self) -> Result<&mut Desktop, ToolError> {
        let desktop = self.desktop()?;
        match desktop.paused() {
            Some(reason) => Err(ToolError::paused(&reason)),
            None => Ok(desktop),
        }
    }

    fn call(&mut self, name: &str, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        match name {
            "start_desktop" => self.call_start_desktop(args),
            "get_desktop_status" => self.call_get_desktop_status(args),
            "stop_desktop" => self.call_stop_desktop(args),
            "launch" => self.call_launch(args, call),
            "wait" => self.call_wait(args, call),
            "wait_for_stable_screen" => self.call_wait_for_stable_screen(args, call),
            "screenshot" => self.call_screenshot(args),
            "move" => self.call_move(args),
            "click" => self.call_click(args, call),
            "drag" => self.call_drag(args, call),
            "scroll" => self.call_scroll(args),
            "type" => self.call_type(args, call),
            "key" => self.call_key(args, call),
            other => Err(ToolError::new(
                Code::UnknownTool,
                format!("unknown tool {other:?}"),
            )),
        }
    }

    fn call_start_desktop(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["width", "height", "xwayland"])?;
        let width = dimension(args, "width", DEFAULT_WIDTH, MAX_WIDTH)?;
        let height = dimension(args, "height", DEFAULT_HEIGHT, MAX_HEIGHT)?;
        let xwayland = boolean(args, "xwayland", true)?;
        if self.desktop.is_some() {
            return Err(ToolError::new(
                Code::DesktopRunning,
                "a desktop is already running; call stop_desktop first",
            ));
        }
        let desktop = Desktop::start(width, height, xwayland)?;
        let info = desktop.info();
        lock(&self.shared.notes).desktop = Some(info.runtime_dir.clone());
        self.desktop = Some(desktop);
        Ok(structured_result(json!({
            "Id": info.id,
            "Width": info.width,
            "Height": info.height,
            "XdgRuntimeDir": info.runtime_dir,
            "WaylandDisplay": info.wayland_display,
            "Swaysock": info.swaysock,
            "VncSocket": info.vnc_socket,
            "ApprovalTargets": approval::targets(),
        })))
    }

    fn call_get_desktop_status(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &[])?;
        let desktop = self.desktop()?;
        let info = desktop.info();
        Ok(structured_result(json!({
            "Id": info.id,
            "Width": info.width,
            "Height": info.height,
            "PauseReason": desktop.paused(),
            "ApprovalTargets": approval::targets(),
            "Services": desktop.services(),
        })))
    }

    fn call_stop_desktop(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &[])?;
        lock(&self.shared.notes).desktop = None;
        self.desktop
            .take()
            .ok_or_else(|| ToolError::new(Code::NoDesktop, "no desktop is running"))?;
        Ok(text_result("stopped".into()))
    }

    fn call_launch(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(
            args,
            &["argv", "isolation", "wait_for_window", "timeout_ms"],
        )?;
        let argv: Vec<String> = args
            .get("argv")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .ok_or_else(|| ToolError::invalid("argv must be an array of strings"))?;
        if argv.is_empty() {
            return Err(ToolError::invalid("argv must name a program"));
        }
        let isolation = match optional_str(args, "isolation")? {
            None => Isolation::Shared,
            Some(name) => Isolation::parse(name).map_err(ToolError::invalid)?,
        };
        let wait = boolean(args, "wait_for_window", false)?;
        let timeout = bounded(
            args,
            "timeout_ms",
            Some(DEFAULT_WINDOW_TIMEOUT_MS),
            MAX_WINDOW_TIMEOUT_MS,
        )?;
        if timeout == 0 {
            return Err(ToolError::invalid("timeout_ms must be positive"));
        }
        let wait = wait.then(|| Duration::from_millis(timeout));
        let launched = self.input_desktop()?.launch(&argv, isolation, wait, call)?;
        let mut body = json!({"Pid": launched.pid, "Log": launched.log});
        if let Some(window) = launched.window {
            body["Window"] = json!({
                "Id": window["id"],
                "AppId": window["app_id"],
                "Pid": window["pid"],
                "Name": window["name"],
                "Class": window["window_properties"]["class"],
            });
        }
        Ok(structured_result(body))
    }

    fn call_wait(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["milliseconds"])?;
        let ms = bounded(args, "milliseconds", None, MAX_WAIT_MS)?;
        call.sleep(Duration::from_millis(ms), "waiting")?;
        Ok(text_result(format!("waited {ms} ms")))
    }

    fn call_wait_for_stable_screen(
        &mut self,
        args: &Value,
        call: &mut Call,
    ) -> Result<Value, ToolError> {
        check_allowed_keys(
            args,
            &["quiet_ms", "timeout_ms", "region", "max_changed_pixels"],
        )?;
        let quiet = bounded(args, "quiet_ms", Some(500), MAX_WAIT_MS)?;
        let timeout = bounded(args, "timeout_ms", Some(10_000), MAX_WAIT_MS)?;
        if quiet < 100 || timeout <= quiet {
            return Err(ToolError::invalid(
                "quiet_ms must be at least 100 and timeout_ms must exceed quiet_ms",
            ));
        }
        let max_changed = bounded(args, "max_changed_pixels", Some(0), u64::MAX)?;
        let desktop = self.desktop()?;
        let info = desktop.info();
        let region = region(args, (info.width, info.height))?;
        let settled_ms = wait_for_stable_with(quiet, timeout, max_changed, call, || {
            check_visible(desktop)?;
            let frame = desktop.capture(region)?;
            check_visible(desktop)?;
            Ok(frame)
        })?;
        Ok(text_result(format!("screen settled in {settled_ms} ms")))
    }

    fn call_screenshot(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &[])?;
        let desktop = self.desktop()?;
        check_visible(desktop)?;
        let png = desktop.screenshot()?;
        check_visible(desktop)?;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        Ok(json!({"content": [{"type": "image", "data": data, "mimeType": "image/png"}]}))
    }

    fn call_move(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["x", "y"])?;
        let to = point(args)?;
        let desktop = self.input_desktop()?;
        let info = desktop.info();
        check_inside("move", to, (info.width, info.height))?;
        desktop.move_to(to)?;
        Ok(text_result(format!("moved to ({}, {})", to.0, to.1)))
    }

    fn call_click(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["x", "y", "button", "count", "intent", "domain"])?;
        let at = point(args)?;
        let button = button(args)?;
        let count = bounded(args, "count", Some(1), MAX_CLICKS)?;
        if count == 0 {
            return Err(ToolError::invalid("count must be at least 1"));
        }
        let (intent, domain) = declaration(args)?;
        let options = self.approval;
        let desktop = self.input_desktop()?;
        let info = desktop.info();
        check_inside("click", at, (info.width, info.height))?;
        let request = approval::Request {
            tool: "click",
            intent,
            domain,
            action: Action {
                enters_text: false,
                activates: true,
                submits: false,
            },
            point: Some(at),
            release: None,
            keys: None,
        };
        let at = match approval::check(desktop, &options, call, &request)? {
            Some(approval::Decision::EditClick { x, y }) => (x, y),
            _ => at,
        };
        desktop.click(at, button, count as u32, call)?;
        let clicked = match count {
            1 => "clicked",
            2 => "double-clicked",
            _ => "triple-clicked",
        };
        Ok(text_result(format!("{clicked} at ({}, {})", at.0, at.1)))
    }

    fn call_drag(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(
            args,
            &["x", "y", "to_x", "to_y", "button", "intent", "domain"],
        )?;
        let from = point(args)?;
        let to = (coordinate(args, "to_x")?, coordinate(args, "to_y")?);
        let button = button(args)?;
        let (intent, domain) = declaration(args)?;
        let options = self.approval;
        let desktop = self.input_desktop()?;
        let info = desktop.info();
        let size = (info.width, info.height);
        check_inside("drag start", from, size)?;
        check_inside("drag end", to, size)?;
        let request = approval::Request {
            tool: "drag",
            intent,
            domain,
            action: Action {
                enters_text: false,
                activates: true,
                submits: false,
            },
            point: Some(from),
            release: Some(to),
            keys: None,
        };
        approval::check(desktop, &options, call, &request)?;
        desktop.drag(from, to, button, call)?;
        Ok(text_result(format!(
            "dragged from ({}, {}) to ({}, {})",
            from.0, from.1, to.0, to.1
        )))
    }

    fn call_scroll(&mut self, args: &Value) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["x", "y", "dx", "dy"])?;
        let at = point(args)?;
        let turn = (notches(args, "dx")?, notches(args, "dy")?);
        if turn == (0, 0) {
            return Err(ToolError::invalid("dx or dy must be other than 0"));
        }
        let desktop = self.input_desktop()?;
        let info = desktop.info();
        check_inside("scroll", at, (info.width, info.height))?;
        desktop.scroll(at, turn)?;
        Ok(text_result(format!(
            "scrolled by ({}, {}) at ({}, {})",
            turn.0, turn.1, at.0, at.1
        )))
    }

    fn call_type(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["text", "intent", "domain"])?;
        let text = string(args, "text")?;
        check_text(text).map_err(ToolError::invalid)?;
        let (intent, domain) = declaration(args)?;
        let options = self.approval;
        let desktop = self.input_desktop()?;
        let request = approval::Request {
            tool: "type",
            intent,
            domain,
            action: Action {
                enters_text: true,
                activates: text.contains(['\n', ' ']),
                submits: false,
            },
            point: None,
            release: None,
            keys: None,
        };
        let decision = approval::check(desktop, &options, call, &request)?;
        let text = match &decision {
            Some(approval::Decision::EditType { text }) => text.as_str(),
            _ => text,
        };
        desktop.type_text(text, call)?;
        Ok(text_result(format!(
            "typed {} characters",
            text.chars().count()
        )))
    }

    fn call_key(&mut self, args: &Value, call: &mut Call) -> Result<Value, ToolError> {
        check_allowed_keys(args, &["keys", "intent", "domain"])?;
        let keys = string(args, "keys")?;
        if keys.chars().count() > MAX_KEY_LEN {
            return Err(ToolError::invalid(format!(
                "keys must be at most {MAX_KEY_LEN} characters"
            )));
        }
        check_control("keys", keys).map_err(ToolError::invalid)?;
        let chord = chord::parse(keys).map_err(ToolError::invalid)?;
        let (intent, domain) = declaration(args)?;
        let options = self.approval;
        let desktop = self.input_desktop()?;
        let request = approval::Request {
            tool: "key",
            intent,
            domain,
            action: chord.action(),
            point: None,
            release: None,
            keys: Some(keys),
        };
        approval::check(desktop, &options, call, &request)?;
        desktop.key(&chord)?;
        Ok(text_result(format!("pressed {keys}")))
    }

    fn run(&mut self, job: Job, output: Option<&Output>) -> Option<Value> {
        let progress = output.cloned().zip(job.progress_token);
        let mut call = Call::new(job.cancelled, progress);
        let result = self.call_tool(&job.name, &job.arguments, &mut call);
        lock(&self.shared.calls).remove(&job.id.to_string());
        result.map(|result| json!({"jsonrpc": "2.0", "id": job.id, "result": result}))
    }

    #[cfg(test)]
    fn handle(&mut self, message: &Value) -> Option<Value> {
        match self.shared.route(message) {
            Routed::Nothing => None,
            Routed::Reply(reply) => Some(reply),
            Routed::Run(job) => self.run(job, None),
        }
    }

    /// Serves MCP until the input ends and every call read from it has run.
    ///
    /// A reader thread answers everything but tool calls at once, so `ping`
    /// and `notifications/cancelled` work during a long call. The tools run
    /// one after another on the calling thread, which has to live as long as
    /// the server: the kernel kills the desktop's processes when the thread
    /// that started them ends (`PR_SET_PDEATHSIG`).
    pub fn serve(
        &mut self,
        input: impl BufRead + Send + 'static,
        output: Output,
    ) -> std::io::Result<()> {
        let (jobs, queue) = mpsc::channel();
        let shared = Arc::clone(&self.shared);
        let replies = output.clone();
        std::thread::spawn(move || {
            let read = || -> std::io::Result<()> {
                for line in input.lines() {
                    let line = line?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    let routed = match serde_json::from_str::<Value>(&line) {
                        Ok(message) => shared.route(&message),
                        Err(e) => Routed::Reply(rpc_error(
                            &Value::Null,
                            -32700,
                            format!("parse error: {e}"),
                        )),
                    };
                    match routed {
                        Routed::Nothing => {}
                        Routed::Reply(reply) => replies.send(&reply)?,
                        Routed::Run(job) => {
                            if jobs.send(Ok(job)).is_err() {
                                break;
                            }
                        }
                    }
                }
                Ok(())
            };
            if let Err(error) = read() {
                let _ = jobs.send(Err(error));
            }
        });
        let serving = Arc::new(());
        watch_notes(&self.shared, &serving, output.clone());
        for job in queue {
            if let Some(response) = self.run(job?, Some(&output)) {
                output.send(&response)?;
            }
        }
        Ok(())
    }
}

/// Tells a client that asked for log messages that a note waits, for as long
/// as `serving` lives. The message leaves the text out: the note itself comes
/// once, with the result of the next tool call.
fn watch_notes(shared: &Arc<Shared>, serving: &Arc<()>, output: Output) {
    let shared = Arc::downgrade(shared);
    let serving = Arc::downgrade(serving);
    std::thread::spawn(move || {
        let mut announced: Option<(PathBuf, String)> = None;
        while serving.strong_count() > 0 {
            std::thread::sleep(NOTE_POLL);
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let desktop = {
                let notes = lock(&shared.notes);
                notes.desktop.clone().filter(|_| notes.enabled)
            };
            let Some(dir) = desktop else { continue };
            let Some(newest) = runtime::newest_note(&dir) else {
                continue;
            };
            let newest = Some((dir.clone(), newest));
            if newest == announced {
                continue;
            }
            announced = newest;
            let _ = output.send(&json!({
                "jsonrpc": "2.0",
                "method": "notifications/message",
                "params": {
                    "level": NOTE_LEVEL,
                    "logger": "sellaite",
                    "data": {
                        "Message": "the user sent a note; it comes with the result of the next tool call",
                        "DesktopId": runtime::id_of(&dir),
                        "PendingNotes": runtime::pending_notes(&dir),
                    }
                }
            }));
        }
    });
}

impl Shared {
    /// Answers a message, or turns it into a job for the executor.
    fn route(&self, message: &Value) -> Routed {
        let is_response = message.get("method").is_none()
            && (message.get("result").is_some() || message.get("error").is_some());
        if message["jsonrpc"] == "2.0" && is_response {
            return Routed::Nothing;
        }
        let refuse = |id: &Value, code, text: &str| Routed::Reply(rpc_error(id, code, text));
        let Some(method) = message
            .get("method")
            .and_then(Value::as_str)
            .filter(|_| message["jsonrpc"] == "2.0")
        else {
            return refuse(&Value::Null, -32600, "invalid request");
        };
        let Some(id) = message.get("id") else {
            if method == "notifications/cancelled" {
                self.cancel(&message["params"]["requestId"]);
            }
            return Routed::Nothing;
        };
        if !matches!(id, Value::Number(_) | Value::String(_)) {
            return refuse(&Value::Null, -32600, "invalid request ID");
        }
        let empty = json!({});
        let params = message.get("params").unwrap_or(&empty);
        if !params.is_object() {
            return refuse(id, -32602, "params must be an object");
        }
        let result = match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = requested
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}, "logging": {}},
                    "serverInfo": {"name": "sellaite", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS
                })
            }
            "ping" => json!({}),
            "logging/setLevel" => {
                let rank = |level: &str| LOG_LEVELS.iter().position(|known| *known == level);
                let Some(level) = params.get("level").and_then(Value::as_str).and_then(rank) else {
                    return refuse(id, -32602, "unknown log level");
                };
                lock(&self.notes).enabled = Some(level) <= rank(NOTE_LEVEL);
                json!({})
            }
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => return self.enqueue(id, params),
            other => return refuse(id, -32601, &format!("method not found: {other}")),
        };
        Routed::Reply(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    fn enqueue(&self, id: &Value, params: &Value) -> Routed {
        let refuse = |code, text: &str| Routed::Reply(rpc_error(id, code, text));
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return refuse(-32602, "tool name must be a string");
        };
        let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
        if !arguments.is_object() {
            return refuse(-32602, "tool arguments must be an object");
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        match lock(&self.calls).entry(id.to_string()) {
            std::collections::hash_map::Entry::Occupied(_) => {
                return refuse(-32600, "a call with this request ID is still running");
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Arc::clone(&cancelled));
            }
        }
        Routed::Run(Job {
            id: id.clone(),
            name: name.to_owned(),
            arguments,
            progress_token: params["_meta"]
                .get("progressToken")
                .filter(|token| token.is_string() || token.is_number())
                .cloned(),
            cancelled,
        })
    }

    fn cancel(&self, id: &Value) {
        if let Some(cancelled) = lock(&self.calls).get(&id.to_string()) {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

/// Waits until no sample of a quiet period differs in more than `max_changed`
/// pixels from the first one of that period, so a slow drift does not pass as
/// a stable screen.
fn wait_for_stable_with<F>(
    quiet: u64,
    timeout: u64,
    max_changed: u64,
    call: &mut Call,
    mut capture: F,
) -> Result<u128, ToolError>
where
    F: FnMut() -> Result<Frame, ToolError>,
{
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout);
    let mut baseline = capture()?;
    let mut unchanged_since = Instant::now();
    loop {
        call.check()?;
        call.report(
            "waiting for a stable screen",
            Duration::from_millis(timeout),
        );
        std::thread::sleep(SAMPLE_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
        let current = capture()?;
        let now = Instant::now();
        if baseline.changed_pixels(&current) > max_changed {
            baseline = current;
            unchanged_since = now;
        } else if now.duration_since(unchanged_since) >= Duration::from_millis(quiet) {
            return Ok(start.elapsed().as_millis());
        }
        if now >= deadline {
            return Err(ToolError::new(
                Code::TimedOut,
                format!("screen did not settle within {timeout} ms"),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Server {
        fn tool(&mut self, name: &str, args: &Value) -> Value {
            self.call_tool(name, args, &mut Call::default()).unwrap()
        }
    }

    #[derive(Clone, Default)]
    struct Written(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Written {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Written {
        fn messages(&self) -> Vec<Value> {
            String::from_utf8(lock(&self.0).clone())
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    fn call_message(id: Value, name: &str, arguments: Value) -> Value {
        json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        })
    }

    #[test]
    fn a_long_call_leaves_ping_and_cancellation_responsive() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let output = Written::default();
        let served = output.clone();
        let serving = std::thread::spawn(move || {
            Server::default().serve(std::io::BufReader::new(reader), Output::new(served))
        });
        let mut send = |message: Value| {
            use std::io::Write;
            writeln!(writer, "{message}").unwrap();
        };
        let wait_until = |what: &str, done: &dyn Fn(&[Value]) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !done(&output.messages()) {
                assert!(Instant::now() < deadline, "{what}: {:?}", output.messages());
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let started = Instant::now();
        let mut long = call_message(json!(1), "wait", json!({"milliseconds": 30_000}));
        long["params"]["_meta"] = json!({"progressToken": "p"});
        send(long.clone());
        send(call_message(
            json!(2),
            "wait",
            json!({"milliseconds": 30_000}),
        ));
        send(call_message(
            json!("last"),
            "wait",
            json!({"milliseconds": 0}),
        ));
        send(json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}));
        send(long);
        wait_until("the replies during the call", &|messages| {
            messages.iter().any(|m| m["id"] == 3) && messages.iter().any(|m| m["id"] == 1)
        });
        wait_until("two progress reports", &|messages| {
            messages.iter().filter(|m| m["method"].is_string()).count() >= 2
        });
        for id in [2, 1] {
            send(json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": {"requestId": id, "reason": "not needed"}
            }));
        }
        wait_until("the call after the cancelled ones", &|messages| {
            messages.iter().any(|m| m["id"] == "last")
        });
        drop(writer);
        serving.join().unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(25));

        let (progress, replies): (Vec<Value>, Vec<Value>) = output
            .messages()
            .into_iter()
            .partition(|message| message["method"].is_string());
        let ids: Vec<&Value> = replies.iter().map(|reply| &reply["id"]).collect();
        assert_eq!(ids, [&json!(3), &json!(1), &json!("last")], "{replies:?}");
        assert_eq!(replies[1]["error"]["code"], -32600, "a reused request ID");
        assert_eq!(replies[2]["result"]["content"][0]["text"], "waited 0 ms");
        let reported: Vec<u64> = progress
            .iter()
            .map(|report| {
                assert_eq!(report["method"], "notifications/progress");
                assert_eq!(report["params"]["progressToken"], "p");
                assert_eq!(report["params"]["total"], 30_000);
                report["params"]["progress"].as_u64().unwrap()
            })
            .collect();
        assert!(reported.is_sorted_by(|a, b| a < b), "{reported:?}");
    }

    #[test]
    fn calls_read_before_the_end_of_input_still_run() {
        let input = ["a", "b"]
            .map(|id| call_message(json!(id), "wait", json!({"milliseconds": 1})).to_string())
            .join("\n");
        let output = Written::default();
        Server::default()
            .serve(std::io::Cursor::new(input), Output::new(output.clone()))
            .unwrap();
        let messages = output.messages();
        let ids: Vec<&Value> = messages.iter().map(|message| &message["id"]).collect();
        assert_eq!(ids, [&json!("a"), &json!("b")]);
    }

    #[test]
    fn note_messages_need_a_level_of_notice_or_lower() {
        let mut server = Server::default();
        let mut set = |level: Value| {
            let reply = server
                .handle(&json!({
                    "jsonrpc": "2.0", "id": 1, "method": "logging/setLevel",
                    "params": {"level": level}
                }))
                .unwrap();
            (
                reply["error"]["code"].clone(),
                lock(&server.shared.notes).enabled,
            )
        };
        assert_eq!(set(json!("warning")), (Value::Null, false));
        assert_eq!(set(json!("notice")), (Value::Null, true));
        assert_eq!(set(json!("loud")), (json!(-32602), true));
        assert_eq!(set(json!("emergency")), (Value::Null, false));
        assert_eq!(set(json!("debug")), (Value::Null, true));
        assert_eq!(set(json!(3)), (json!(-32602), true));
    }

    #[test]
    fn errors_carry_their_code_and_message_as_structured_content() {
        let mut server = Server::default();
        for (tool, args, code) in [
            ("screenshot", json!({}), "NoDesktop"),
            ("stop_desktop", json!({}), "NoDesktop"),
            ("wait", json!({}), "InvalidArgument"),
            ("press", json!({}), "UnknownTool"),
        ] {
            let result = server.tool(tool, &args);
            assert_eq!(
                result["structuredContent"],
                json!({"Code": code, "Message": result["content"][0]["text"]}),
                "{tool}"
            );
        }
    }

    #[test]
    fn pointer_arguments_are_checked() {
        let mut server = Server::default();
        for (tool, args, message) in [
            (
                "scroll",
                json!({"x": 1, "y": 1}),
                "dx or dy must be other than 0",
            ),
            (
                "scroll",
                json!({"x": 1, "y": 1, "dy": 21}),
                "dy must be an integer from -20 to 20",
            ),
            (
                "scroll",
                json!({"x": 1, "y": 1, "dx": 1.5}),
                "dx must be an integer from -20 to 20",
            ),
            (
                "click",
                json!({"x": 1, "y": 1, "count": 0}),
                "count must be at least 1",
            ),
            (
                "click",
                json!({"x": 1, "y": 1, "count": 4}),
                "count must be at most 3",
            ),
            (
                "click",
                json!({"x": 1, "y": 1, "intent": "buy"}),
                "unknown action intent",
            ),
            (
                "drag",
                json!({"x": 1, "y": 1, "to_x": 1}),
                "to_y must be a non-negative integer",
            ),
            ("move", json!({"x": 1}), "y must be a non-negative integer"),
            (
                "launch",
                json!({"argv": ["true"], "isolation": "full"}),
                "unknown isolation \"full\"; use shared or private",
            ),
        ] {
            let result = server.tool(tool, &args);
            assert_eq!(result["content"][0]["text"], message, "{tool} {args}");
            assert_eq!(result["structuredContent"]["Code"], "InvalidArgument");
        }
        for (tool, key) in [("type", "text"), ("key", "keys")] {
            for control in ["\r", "\0", "\u{7f}", "\u{85}"] {
                let result = server.tool(tool, &json!({ key: control }));
                let text = result["content"][0]["text"].as_str().unwrap();
                assert!(text.contains("which no key types"), "{tool}: {text}");
            }
        }
    }

    #[test]
    fn a_region_lies_inside_the_desktop() {
        let size = (640, 480);
        let parse = |value: Value| region(&json!({"region": value}), size);
        assert_eq!(region(&json!({}), size), Ok(None));
        assert_eq!(parse(Value::Null), Ok(None));
        assert_eq!(
            parse(json!({"x": 600, "y": 0, "width": 40, "height": 480})),
            Ok(Region::new(size, 600, 0, 40, 480))
        );
        for bad in [
            json!([0, 0, 1, 1]),
            json!({"x": 0, "y": 0, "width": 1}),
            json!({"x": 0, "y": 0, "width": 0, "height": 1}),
            json!({"x": 600, "y": 0, "width": 41, "height": 1}),
            json!({"x": 0, "y": 0, "width": 1, "height": 1, "z": 1}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn lists_the_tools() {
        let mut server = Server::default();
        let response = server
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .unwrap();
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "start_desktop",
                "get_desktop_status",
                "stop_desktop",
                "launch",
                "wait",
                "wait_for_stable_screen",
                "screenshot",
                "move",
                "click",
                "drag",
                "scroll",
                "type",
                "key"
            ]
        );
    }

    #[test]
    fn xwayland_defaults_to_enabled() {
        for arguments in [
            json!({}),
            json!({"xwayland": null}),
            json!({"xwayland": true}),
        ] {
            assert_eq!(boolean(&arguments, "xwayland", true), Ok(true));
        }
        assert_eq!(
            boolean(&json!({"xwayland": false}), "xwayland", true),
            Ok(false)
        );
    }

    #[test]
    fn start_desktop_rejects_non_boolean_xwayland_values() {
        let mut server = Server::default();
        for value in [json!("false"), json!(0), json!([]), json!({})] {
            let result = server.tool("start_desktop", &json!({"xwayland": value}));
            assert_eq!(result["isError"], true);
            assert_eq!(result["content"][0]["text"], "xwayland must be a boolean");
        }
    }

    #[test]
    fn input_tools_need_a_desktop() {
        let mut server = Server::default();
        let response = server
            .handle(&json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "click", "arguments": {"x": 1, "y": 1}}
            }))
            .unwrap();
        assert_eq!(response["result"]["isError"], true);
    }

    #[test]
    fn desktop_status_explains_when_no_desktop_is_running() {
        let result = Server::default().tool("get_desktop_status", &json!({}));
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            "no desktop is running; call start_desktop first"
        );
    }

    #[test]
    fn wait_is_capped() {
        let mut server = Server::default();
        let mut call = |ms: u64| {
            server
                .handle(&json!({
                    "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": {"name": "wait", "arguments": {"milliseconds": ms}}
                }))
                .unwrap()["result"]
                .clone()
        };
        assert_eq!(call(1)["content"][0]["text"], "waited 1 ms");
        let over = call(MAX_WAIT_MS + 1);
        assert_eq!(over["isError"], true, "{over}");
    }

    #[test]
    fn negotiates_the_protocol_version() {
        let mut server = Server::default();
        let version = |server: &mut Server, requested: &str| {
            server
                .handle(&json!({
                    "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": {"protocolVersion": requested}
                }))
                .unwrap()["result"]["protocolVersion"]
                .clone()
        };
        assert_eq!(version(&mut server, "2025-11-25"), "2025-11-25");
        assert_eq!(version(&mut server, "2025-06-18"), "2025-06-18");
        assert_eq!(version(&mut server, "2099-01-01"), "2025-11-25");
    }

    #[test]
    fn stdio_recovers_from_invalid_messages_without_dispatching_them() {
        let mut server = Server::default();
        let input = concat!(
            "{\n",
            "[]\n",
            r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping","params":[]}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"wait","arguments":[]}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":99,"result":{}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":100,"error":{"code":-32600,"message":"ignored"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":5,"method":"demo"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":"ping","method":"ping"}"#,
            "\n",
        );
        let output = Written::default();
        server
            .serve(input.as_bytes(), Output::new(output.clone()))
            .unwrap();
        let responses = output.messages();
        let codes = responses
            .iter()
            .filter_map(|response| response["error"]["code"].as_i64())
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                -32700, -32600, -32600, -32600, -32602, -32602, -32602, -32601
            ]
        );
        assert_eq!(responses.len(), 9);
        assert_eq!(responses[0]["id"], Value::Null);
        assert_eq!(responses[3]["id"], Value::Null);
        assert_eq!(responses[4]["id"], 2);
        assert_eq!(responses[6]["id"], 4);
        assert_eq!(
            responses[8],
            json!({"jsonrpc":"2.0","id":"ping","result":{}})
        );
    }

    #[test]
    fn notifications_get_no_response() {
        let mut server = Server::default();
        assert!(
            server
                .handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .is_none()
        );
        assert!(
            server
                .handle(&json!({"jsonrpc": "2.0", "id": 1, "result": {}}))
                .is_none()
        );
        assert!(
            server
                .handle(&json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -1, "message": "e"}}))
                .is_none()
        );
    }

    #[test]
    fn every_tool_rejects_unknown_arguments() {
        let mut server = Server::default();
        for (tool, mut args) in [
            ("start_desktop", json!({})),
            ("get_desktop_status", json!({})),
            ("stop_desktop", json!({})),
            ("launch", json!({"argv": ["true"]})),
            ("wait", json!({"milliseconds": 0})),
            ("wait_for_stable_screen", json!({})),
            ("screenshot", json!({})),
            ("move", json!({"x": 0, "y": 0})),
            ("click", json!({"x": 0, "y": 0})),
            ("drag", json!({"x": 0, "y": 0, "to_x": 1, "to_y": 1})),
            ("scroll", json!({"x": 0, "y": 0, "dy": 1})),
            ("type", json!({"text": "hi"})),
            ("key", json!({"keys": "Return"})),
        ] {
            args["unexpected_key"] = json!("value");
            let result = server.tool(tool, &args);
            assert_eq!(result["isError"], true, "{tool}: {result}");
            assert_eq!(
                result["content"][0]["text"], "unknown argument \"unexpected_key\"",
                "{tool}"
            );
        }
    }

    #[test]
    fn input_tools_reject_non_string_optional_parameters() {
        let mut server = Server::default();
        for value in [json!(0), json!(true), json!(["send"]), json!({})] {
            let click_btn = server.tool("click", &json!({"x": 0, "y": 0, "button": value}));
            assert_eq!(click_btn["isError"], true);
            assert_eq!(click_btn["content"][0]["text"], "button must be a string");

            let click_intent = server.tool("click", &json!({"x": 0, "y": 0, "intent": value}));
            assert_eq!(click_intent["isError"], true);
            assert_eq!(
                click_intent["content"][0]["text"],
                "intent must be a string"
            );

            let click_domain = server.tool("click", &json!({"x": 0, "y": 0, "domain": value}));
            assert_eq!(click_domain["isError"], true);
            assert_eq!(
                click_domain["content"][0]["text"],
                "domain must be a string"
            );

            let type_intent = server.tool("type", &json!({"text": "hi", "intent": value}));
            assert_eq!(type_intent["isError"], true);
            assert_eq!(type_intent["content"][0]["text"], "intent must be a string");

            let type_domain = server.tool("type", &json!({"text": "hi", "domain": value}));
            assert_eq!(type_domain["isError"], true);
            assert_eq!(type_domain["content"][0]["text"], "domain must be a string");
        }
        assert_eq!(optional_str(&json!({}), "intent"), Ok(None));
        assert_eq!(optional_str(&json!({"intent": null}), "intent"), Ok(None));
    }

    #[test]
    fn dimensions_and_input_lengths_are_bounded() {
        let mut server = Server::default();
        for args in [
            json!({"width": 0}),
            json!({"height": 0}),
            json!({"width": MAX_WIDTH + 1}),
            json!({"height": MAX_HEIGHT + 1}),
            json!({"width": u64::from(u32::MAX) + 1}),
            json!({"width": -1}),
            json!({"height": "720"}),
        ] {
            let result = server.tool("start_desktop", &args);
            assert_eq!(result["isError"], true, "{args}: {result}");
        }
        assert_eq!(
            dimension(
                &json!({"width": MAX_WIDTH}),
                "width",
                DEFAULT_WIDTH,
                MAX_WIDTH
            ),
            Ok(MAX_WIDTH)
        );
        assert_eq!(
            dimension(
                &json!({"height": MAX_HEIGHT}),
                "height",
                DEFAULT_HEIGHT,
                MAX_HEIGHT
            ),
            Ok(MAX_HEIGHT)
        );

        let too_long_text = "a".repeat(MAX_TYPE_CHARS + 1);
        let result = server.tool("type", &json!({"text": too_long_text}));
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            format!("text must be at most {MAX_TYPE_CHARS} characters")
        );

        let too_long_key = "a".repeat(MAX_KEY_LEN + 1);
        let result = server.tool("key", &json!({"keys": too_long_key}));
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            format!("keys must be at most {MAX_KEY_LEN} characters")
        );
    }

    #[test]
    fn tool_descriptions_and_click_bounds_diagnostics_are_accurate() {
        let mut server = Server::default();
        let response = server
            .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .unwrap();
        let list = response["result"]["tools"].as_array().unwrap();
        let tool = |name: &str| list.iter().find(|t| t["name"] == name).unwrap();

        let launch_desc = tool("launch")["description"].as_str().unwrap();
        assert!(launch_desc.contains("Log"), "{launch_desc}");

        let stable_desc = tool("wait_for_stable_screen")["description"]
            .as_str()
            .unwrap();
        assert!(
            stable_desc.contains("timeout_ms must exceed quiet_ms"),
            "{stable_desc}"
        );

        let type_intent_desc = tool("type")["inputSchema"]["properties"]["intent"]["description"]
            .as_str()
            .unwrap();
        assert!(
            !type_intent_desc.contains("clicking links"),
            "{type_intent_desc}"
        );

        assert_eq!(check_inside("click", (639, 479), (640, 480)), Ok(()));
        assert_eq!(
            check_inside("click", (640, 480), (640, 480)),
            Err(ToolError::invalid(
                "click (640, 480) is outside the 640x480 desktop"
            ))
        );
    }

    fn frame(changed: usize) -> Frame {
        let mut ppm = b"P6\n4 4\n255\n".to_vec();
        ppm.extend((0..16).flat_map(|pixel| [u8::from(pixel < changed); 3]));
        Frame::from_ppm(&ppm).unwrap()
    }

    #[test]
    fn wait_for_stable_screen_succeeds_at_the_deadline_boundary() {
        // With quiet_ms=200, timeout_ms=260, and ~25ms per screenshot, the final check finishes
        // slightly past deadline after remaining unchanged for >= 200ms.
        let settled = wait_for_stable_with(200, 260, 0, &mut Call::default(), || {
            std::thread::sleep(Duration::from_millis(25));
            Ok(frame(0))
        });
        assert!(settled.is_ok(), "{settled:?}");

        let mut samples = 0;
        let changing = wait_for_stable_with(200, 260, 0, &mut Call::default(), || {
            samples += 1;
            std::thread::sleep(Duration::from_millis(25));
            Ok(frame(samples % 2))
        });
        assert_eq!(
            changing,
            Err(ToolError::new(
                Code::TimedOut,
                "screen did not settle within 260 ms"
            ))
        );
    }

    #[test]
    fn a_stable_screen_may_blink_but_not_drift() {
        let run = |max_changed, frames: fn(usize) -> usize| {
            let mut samples = 0;
            wait_for_stable_with(250, 900, max_changed, &mut Call::default(), || {
                samples += 1;
                Ok(frame(frames(samples)))
            })
        };
        assert!(run(2, |sample| (sample % 2) * 2).is_ok());
        assert!(run(1, |sample| (sample % 2) * 2).is_err());
        // Each sample is within the limit of the one before, but not of the first.
        assert!(run(1, |sample| sample).is_err());
    }
}
