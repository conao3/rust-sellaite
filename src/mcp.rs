use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::desktop::{Desktop, MAX_HEIGHT, MAX_TYPE_CHARS, MAX_WIDTH};
use crate::input::Button;
use crate::{approval, chord};

pub(crate) fn coord_from(value: &Value, key: &str) -> Result<u32, String> {
    value[key]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("{key} must be a non-negative integer"))
}

pub(crate) fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| format!("{key} must be a string")),
    }
}

fn check_allowed_keys(args: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = args
        .as_object()
        .ok_or_else(|| "tool arguments must be an object".to_string())?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unknown argument {key:?}"));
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

pub const NOTE_MARKER: &str = "[sellaite] Note from the user";

const INSTRUCTIONS: &str = "While a desktop runs, the user watches it in the sellaite dashboard and can send you a short note. sellaite appends each note, exactly once, as its own text item to the result of your next tool call, after the tool's own output, starting with \"[sellaite] Note from the user\". A result that carries notes has no structured content, so that clients show its text items. The note comes from the user who runs you: read it and take it into account before your next step, as if the user had said it in the conversation.";

#[derive(Default)]
pub struct Server {
    desktop: Option<Desktop>,
}

fn tools() -> Value {
    json!([
        {
            "name": "start_desktop",
            "description": "Start the agent's own headless desktop (sway) with an agent seat and a user seat. The agent's clicks and keystrokes go only to the agent seat. The user watches the desktop in the sellaite dashboard and can pause the agent; while it is paused, launch, click, type and key return an error. The user can also send a note from the dashboard: it is appended once to the result of the next tool call as a text item starting with \"[sellaite] Note from the user\"; take it into account before the next step. Open applications in it with launch.",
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
            "description": "Inspect the desktop's dimensions, pause reason and the liveness of sway, both VNC workers and the user-seat watcher. Works while paused and sends no input.",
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
            "description": "Wait until sampled desktop screenshots match for quiet_ms (timeout_ms must exceed quiet_ms). Use after a window maps or an action starts drawing. Increase quiet_ms for slow startup; this does not detect a shell prompt specifically.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "quiet_ms": {"type": "integer", "minimum": 100, "maximum": MAX_WAIT_MS, "default": 500},
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": MAX_WAIT_MS, "default": 10000}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "screenshot",
            "description": "Capture the whole desktop as a PNG image.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        },
        {
            "name": "click",
            "description": "Move the agent's pointer to (x, y) and click. Only the agent seat's pointer and focus move.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "x": {"type": "integer", "minimum": 0},
                    "y": {"type": "integer", "minimum": 0},
                    "button": {"type": "string", "enum": ["left", "right", "middle"], "description": "Default left"},
                    "intent": {"type": "string", "enum": ["ordinary", "send", "submit", "purchase", "password", "navigate"], "description": "Declare sensitive actions, including clicking links that leave the allowed domains"},
                    "domain": {"type": "string", "description": "Destination hostname when intent is navigate"}
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }
        },
        {
            "name": "type",
            "description": "Type text into the window that has the agent seat's keyboard focus. An X11 window receives printable ASCII, newline, tab, backspace and escape; other characters return an error.",
            "inputSchema": {
                "type": "object",
                "properties": {"text": {"type": "string", "maxLength": MAX_TYPE_CHARS},
                    "intent": {"type": "string", "enum": ["ordinary", "send", "submit", "purchase", "password", "navigate"], "description": "Declare sensitive text entry, such as typing passwords, submitting forms, or entering URLs outside the allowed domains"},
                    "domain": {"type": "string", "description": "Destination hostname when intent is navigate"}},
                "required": ["text"],
                "additionalProperties": false
            }
        },
        {
            "name": "key",
            "description": "Press a key or a chord on the agent seat's keyboard, such as Return, ctrl+l or alt+Tab. Modifiers (shift, ctrl, alt, super) are held as modifier state while the key is pressed. The key is one character or Return, Tab, Escape, BackSpace, Delete, Insert, Home, End, Page_Up, Page_Down, Left, Right, Up, Down, space, plus, Menu, Print or F1 to F24.",
            "inputSchema": {
                "type": "object",
                "properties": {"keys": {"type": "string", "maxLength": MAX_KEY_LEN, "description": "Modifiers and a key joined by +"}},
                "required": ["keys"],
                "additionalProperties": false
            }
        }
    ])
}

fn text_result(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}]})
}

fn error_result(message: String) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn rpc_error(id: &Value, code: i32, message: impl Into<String>) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}})
}

fn note_text(text: &str) -> String {
    format!(
        "{NOTE_MARKER} (sent from the sellaite dashboard while you were working; shown once):\n{text}"
    )
}

fn bounded(args: &Value, key: &str, default: Option<u64>, max: u64) -> Result<u64, String> {
    let value = match args.get(key) {
        None | Some(Value::Null) => default.ok_or_else(|| format!("{key} is required"))?,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("{key} must be a non-negative integer"))?,
    };
    if value > max {
        return Err(format!("{key} must be at most {max}"));
    }
    Ok(value)
}

fn dimension(args: &Value, key: &str, default: u32, max: u32) -> Result<u32, String> {
    let value = match args.get(key) {
        None | Some(Value::Null) => default,
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("{key} must be a positive integer"))?,
    };
    if value == 0 {
        return Err(format!("{key} must be at least 1"));
    }
    if value > max {
        return Err(format!("{key} must be at most {max}"));
    }
    Ok(value)
}

fn boolean(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{key} must be a boolean")),
    }
}

fn check_click_bounds(x: u32, y: u32, width: u32, height: u32) -> Result<(), String> {
    if x >= width || y >= height {
        return Err(format!(
            "click ({x}, {y}) is outside the {width}x{height} desktop"
        ));
    }
    Ok(())
}

impl Server {
    fn take_notes(&self) -> Vec<String> {
        self.desktop
            .as_ref()
            .map(Desktop::take_notes)
            .unwrap_or_default()
    }

    fn call_tool(&mut self, name: &str, args: &Value) -> Value {
        let mut notes = if name == "stop_desktop" {
            self.take_notes()
        } else {
            Vec::new()
        };
        let mut result = self.call(name, args).unwrap_or_else(error_result);
        notes.extend(self.take_notes());
        if notes.is_empty() {
            return result;
        }
        let notes: Vec<String> = notes.iter().map(|n| note_text(n)).collect();
        if let Some(content) = result["content"].as_array_mut() {
            content.extend(notes.iter().map(|n| json!({"type": "text", "text": n})));
        }
        if let Some(object) = result.as_object_mut() {
            object.remove("structuredContent");
        }
        result
    }

    fn desktop(&mut self) -> Result<&mut Desktop, String> {
        self.desktop
            .as_mut()
            .ok_or_else(|| "no desktop is running; call start_desktop first".to_string())
    }

    fn input_desktop(&mut self) -> Result<&mut Desktop, String> {
        let desktop = self.desktop()?;
        match desktop.paused() {
            Some(reason) => Err(format!(
                "the user paused the agent ({reason}); do not retry until the user resumes it from the sellaite dashboard"
            )),
            None => Ok(desktop),
        }
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "start_desktop" => self.call_start_desktop(args),
            "get_desktop_status" => self.call_get_desktop_status(args),
            "stop_desktop" => self.call_stop_desktop(args),
            "launch" => self.call_launch(args),
            "wait" => self.call_wait(args),
            "wait_for_stable_screen" => self.call_wait_for_stable_screen(args),
            "screenshot" => self.call_screenshot(args),
            "click" => self.call_click(args),
            "type" => self.call_type(args),
            "key" => self.call_key(args),
            other => Err(format!("unknown tool {other:?}")),
        }
    }

    fn call_start_desktop(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["width", "height", "xwayland"])?;
        let width = dimension(args, "width", DEFAULT_WIDTH, MAX_WIDTH)?;
        let height = dimension(args, "height", DEFAULT_HEIGHT, MAX_HEIGHT)?;
        let xwayland = boolean(args, "xwayland", true)?;
        if self.desktop.is_some() {
            return Err("a desktop is already running; call stop_desktop first".into());
        }
        let desktop = Desktop::start(width, height, xwayland)?;
        let info = desktop.info();
        self.desktop = Some(desktop);
        let body = json!({
            "Id": info.id,
            "Width": info.width,
            "Height": info.height,
            "XdgRuntimeDir": info.runtime_dir,
            "WaylandDisplay": info.wayland_display,
            "Swaysock": info.swaysock,
            "VncSocket": info.vnc_socket,
        });
        let mut result = text_result(body.to_string());
        result["structuredContent"] = body;
        Ok(result)
    }

    fn call_get_desktop_status(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &[])?;
        let desktop = self.desktop()?;
        let info = desktop.info();
        let body = json!({
            "Id": info.id,
            "Width": info.width,
            "Height": info.height,
            "PauseReason": desktop.paused(),
            "Services": desktop.services(),
        });
        let mut result = text_result(body.to_string());
        result["structuredContent"] = body;
        Ok(result)
    }

    fn call_stop_desktop(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &[])?;
        self.desktop
            .take()
            .ok_or_else(|| "no desktop is running".to_string())?;
        Ok(text_result("stopped".into()))
    }

    fn call_launch(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["argv", "wait_for_window", "timeout_ms"])?;
        let argv: Vec<String> = args
            .get("argv")
            .and_then(Value::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .ok_or_else(|| "argv must be an array of strings".to_string())?;
        if argv.is_empty() {
            return Err("argv must name a program".into());
        }
        let wait = boolean(args, "wait_for_window", false)?;
        let timeout = bounded(
            args,
            "timeout_ms",
            Some(DEFAULT_WINDOW_TIMEOUT_MS),
            MAX_WINDOW_TIMEOUT_MS,
        )?;
        if timeout == 0 {
            return Err("timeout_ms must be positive".into());
        }
        let launched = self
            .input_desktop()?
            .launch(&argv, wait.then(|| Duration::from_millis(timeout)))?;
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
        let mut result = text_result(body.to_string());
        result["structuredContent"] = body;
        Ok(result)
    }

    fn call_wait(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["milliseconds"])?;
        let ms = bounded(args, "milliseconds", None, MAX_WAIT_MS)?;
        std::thread::sleep(Duration::from_millis(ms));
        Ok(text_result(format!("waited {ms} ms")))
    }

    fn call_wait_for_stable_screen(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["quiet_ms", "timeout_ms"])?;
        let quiet = bounded(args, "quiet_ms", Some(500), MAX_WAIT_MS)?;
        let timeout = bounded(args, "timeout_ms", Some(10_000), MAX_WAIT_MS)?;
        if quiet < 100 || timeout <= quiet {
            return Err("quiet_ms must be at least 100 and timeout_ms must exceed quiet_ms".into());
        }
        let desktop = self.desktop()?;
        let settled_ms = wait_for_stable_with(quiet, timeout, || desktop.screenshot())?;
        Ok(text_result(format!("screen settled in {settled_ms} ms")))
    }

    fn call_screenshot(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &[])?;
        let png = self.desktop()?.screenshot()?;
        let data = base64::engine::general_purpose::STANDARD.encode(png);
        Ok(json!({"content": [{"type": "image", "data": data, "mimeType": "image/png"}]}))
    }

    fn call_click(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["x", "y", "button", "intent", "domain"])?;
        let (x, y) = (coord_from(args, "x")?, coord_from(args, "y")?);
        let button = match optional_str(args, "button")? {
            None => Button::Left,
            Some(name) => Button::parse(name)?,
        };
        let _ = optional_str(args, "intent")?;
        let _ = optional_str(args, "domain")?;
        let desktop = self.input_desktop()?;
        let info = desktop.info();
        check_click_bounds(x, y, info.width, info.height)?;
        let (x, y) = match approval::check(desktop, "click", args, Some((x, y)))? {
            Some(approval::Decision::EditClick { x, y }) => (x, y),
            _ => (x, y),
        };
        desktop.click(x, y, button)?;
        Ok(text_result(format!("clicked at ({x}, {y})")))
    }

    fn call_type(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["text", "intent", "domain"])?;
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "text must be a string".to_string())?;
        if text.chars().count() > MAX_TYPE_CHARS {
            return Err(format!("text must be at most {MAX_TYPE_CHARS} characters"));
        }
        let _ = optional_str(args, "intent")?;
        let _ = optional_str(args, "domain")?;
        let desktop = self.input_desktop()?;
        let decision = approval::check(desktop, "type", args, None)?;
        let text = match &decision {
            Some(approval::Decision::EditType { text }) => text.as_str(),
            _ => text,
        };
        desktop.type_text(text)?;
        Ok(text_result(format!(
            "typed {} characters",
            text.chars().count()
        )))
    }

    fn call_key(&mut self, args: &Value) -> Result<Value, String> {
        check_allowed_keys(args, &["keys"])?;
        let keys = args
            .get("keys")
            .and_then(Value::as_str)
            .ok_or_else(|| "keys must be a string".to_string())?;
        if keys.chars().count() > MAX_KEY_LEN {
            return Err(format!("keys must be at most {MAX_KEY_LEN} characters"));
        }
        let chord = chord::parse(keys)?;
        self.input_desktop()?.key(&chord)?;
        Ok(text_result(format!("pressed {keys}")))
    }

    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        if message["jsonrpc"] == "2.0"
            && message.get("method").is_none()
            && (message.get("result").is_some() || message.get("error").is_some())
        {
            return None;
        }
        let Some(method) = message
            .get("method")
            .and_then(Value::as_str)
            .filter(|_| message["jsonrpc"] == "2.0")
        else {
            return Some(rpc_error(&Value::Null, -32600, "invalid request"));
        };
        let id = message.get("id")?;
        if !matches!(id, Value::Number(_) | Value::String(_)) {
            return Some(rpc_error(&Value::Null, -32600, "invalid request ID"));
        }
        let empty = json!({});
        let params = message.get("params").unwrap_or(&empty);
        if !params.is_object() {
            return Some(rpc_error(id, -32602, "params must be an object"));
        }
        let result = match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let version = requested
                    .filter(|v| PROTOCOL_VERSIONS.contains(v))
                    .unwrap_or(PROTOCOL_VERSIONS[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "sellaite", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => {
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Some(rpc_error(id, -32602, "tool name must be a string"));
                };
                let args = params.get("arguments").unwrap_or(&empty);
                if !args.is_object() {
                    return Some(rpc_error(id, -32602, "tool arguments must be an object"));
                }
                self.call_tool(name, args)
            }
            other => return Some(rpc_error(id, -32601, format!("method not found: {other}"))),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    pub fn serve(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let response = match serde_json::from_str::<Value>(&line) {
                Ok(message) => self.handle(&message),
                Err(e) => Some(rpc_error(&Value::Null, -32700, format!("parse error: {e}"))),
            };
            if let Some(response) = response {
                writeln!(output, "{response}")?;
                output.flush()?;
            }
        }
        Ok(())
    }
}

fn wait_for_stable_with<F>(quiet: u64, timeout: u64, mut capture: F) -> Result<u128, String>
where
    F: FnMut() -> Result<Vec<u8>, String>,
{
    let start = Instant::now();
    let deadline = start + Duration::from_millis(timeout);
    let mut previous = capture()?;
    let mut unchanged_since = Instant::now();
    loop {
        std::thread::sleep(
            Duration::from_millis(100).min(deadline.saturating_duration_since(Instant::now())),
        );
        let current = capture()?;
        let now = Instant::now();
        if current != previous {
            previous = current;
            unchanged_since = now;
        } else if now.duration_since(unchanged_since) >= Duration::from_millis(quiet) {
            return Ok(start.elapsed().as_millis());
        }
        if now >= deadline {
            return Err(format!("screen did not settle within {timeout} ms"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                "click",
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
            let result = server.call_tool("start_desktop", &json!({"xwayland": value}));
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
        let result = Server::default().call_tool("get_desktop_status", &json!({}));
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
        let mut output = Vec::new();
        server.serve(input.as_bytes(), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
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
            ("click", json!({"x": 0, "y": 0})),
            ("type", json!({"text": "hi"})),
            ("key", json!({"keys": "Return"})),
        ] {
            args["unexpected_key"] = json!("value");
            let result = server.call_tool(tool, &args);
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
            let click_btn = server.call_tool("click", &json!({"x": 0, "y": 0, "button": value}));
            assert_eq!(click_btn["isError"], true);
            assert_eq!(click_btn["content"][0]["text"], "button must be a string");

            let click_intent = server.call_tool("click", &json!({"x": 0, "y": 0, "intent": value}));
            assert_eq!(click_intent["isError"], true);
            assert_eq!(
                click_intent["content"][0]["text"],
                "intent must be a string"
            );

            let click_domain = server.call_tool("click", &json!({"x": 0, "y": 0, "domain": value}));
            assert_eq!(click_domain["isError"], true);
            assert_eq!(
                click_domain["content"][0]["text"],
                "domain must be a string"
            );

            let type_intent = server.call_tool("type", &json!({"text": "hi", "intent": value}));
            assert_eq!(type_intent["isError"], true);
            assert_eq!(type_intent["content"][0]["text"], "intent must be a string");

            let type_domain = server.call_tool("type", &json!({"text": "hi", "domain": value}));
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
            let result = server.call_tool("start_desktop", &args);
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
        let result = server.call_tool("type", &json!({"text": too_long_text}));
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"][0]["text"],
            format!("text must be at most {MAX_TYPE_CHARS} characters")
        );

        let too_long_key = "a".repeat(MAX_KEY_LEN + 1);
        let result = server.call_tool("key", &json!({"keys": too_long_key}));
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

        assert_eq!(check_click_bounds(639, 479, 640, 480), Ok(()));
        assert_eq!(
            check_click_bounds(640, 480, 640, 480),
            Err("click (640, 480) is outside the 640x480 desktop".into())
        );
    }

    #[test]
    fn wait_for_stable_screen_succeeds_at_the_deadline_boundary() {
        // With quiet_ms=200, timeout_ms=260, and ~25ms per screenshot, the final check finishes
        // slightly past deadline after remaining unchanged for >= 200ms.
        let settled = wait_for_stable_with(200, 260, || {
            std::thread::sleep(Duration::from_millis(25));
            Ok(vec![1, 2, 3])
        });
        assert!(settled.is_ok(), "{settled:?}");

        let mut frame = 0_u8;
        let changing = wait_for_stable_with(200, 260, || {
            frame = frame.wrapping_add(1);
            std::thread::sleep(Duration::from_millis(25));
            Ok(vec![frame])
        });
        assert_eq!(changing, Err("screen did not settle within 260 ms".into()));
    }
}
