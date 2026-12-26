use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::call::Call;
use crate::desktop::{AGENT_SEAT, Desktop, check_text};
use crate::diagnostics::debug;
use crate::error::{Code, ToolError};
use crate::geometry::{self, Region};
use crate::launch::{seat_focus, swaymsg};
use crate::policy::{
    self, Action, Element as Traits, Intent, OnFailure, Probe, Reason, Verdict, decide_policy,
};

const PENDING: &str = "approval.json";
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

// How far around the target the screen has to stay the same until the input
// is sent: the outline and shadow of an element, and a drag point whose
// element is unknown.
const ELEMENT_MARGIN: u32 = 8;
const POINT_MARGIN: u32 = 16;

/// How the MCP server asks for approvals.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub timeout: Duration,
    pub on_failure: OnFailure,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            on_failure: OnFailure::Allow,
        }
    }
}

/// Whether sellaite can look up approval targets through AT-SPI2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Targets {
    Disabled,
    Available,
    Unavailable,
}

/// The input of one tool call, as the approval policy and the dashboard see it.
pub struct Request<'a> {
    pub tool: &'static str,
    pub intent: Intent,
    pub domain: Option<&'a str>,
    pub action: Action,
    /// Where the pointer presses, or nothing for the keyboard focus.
    pub point: Option<(u32, u32)>,
    /// Where a drag releases the button.
    pub release: Option<(u32, u32)>,
    pub keys: Option<&'a str>,
}

impl Request<'_> {
    /// The points whose elements decide, the most important one first. A drag
    /// acts on the element under its release point, and may act on the one it
    /// presses.
    fn points(&self) -> Vec<Option<(u32, u32)>> {
        match self.release {
            Some(release) => vec![Some(release), self.point],
            None => vec![self.point],
        }
    }

    fn acts(&self) -> bool {
        self.action.enters_text || self.action.activates || self.action.submits
    }
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Element {
    role: String,
    name: String,
    bounds: Option<Value>,
}

impl Element {
    fn traits(&self) -> Traits {
        Traits {
            password_field: self.role == "password text",
            text_field: matches!(self.role.as_str(), "text" | "entry" | "password text"),
            sensitive_button: risky_button(&self.role, &self.name),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Target {
    window: Window,
    element: Element,
}

impl Target {
    fn window_only(window: Window) -> Self {
        Self {
            window,
            element: Element::default(),
        }
    }

    fn is_window_only(&self) -> bool {
        self.element == Element::default()
    }
}

/// What an accessibility lookup found.
enum Lookup {
    /// AT-SPI2 is off, or it names no single element there.
    Nothing,
    Found(Target),
    /// The lookup itself failed, so the element is unknown. The window is
    /// known unless it changed in the meantime.
    Failed {
        detail: String,
        window: Option<Window>,
    },
}

#[derive(Clone, Deserialize, PartialEq)]
struct Window {
    id: u64,
    pid: u32,
    app_id: Option<String>,
    window_properties: Option<WindowProperties>,
    name: Option<String>,
    rect: Value,
}

#[derive(Clone, Deserialize, PartialEq)]
struct WindowProperties {
    class: Option<String>,
}

impl Window {
    fn application(&self) -> &str {
        self.app_id
            .as_deref()
            .or_else(|| self.window_properties.as_ref()?.class.as_deref())
            .unwrap_or_default()
    }

    fn title(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Reject,
    EditClick { x: u32, y: u32 },
    EditType { text: String },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct WireDecision {
    action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    x: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    y: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

impl Serialize for Decision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Approve => WireDecision {
                action: "approve".into(),
                x: None,
                y: None,
                text: None,
            },
            Self::Reject => WireDecision {
                action: "reject".into(),
                x: None,
                y: None,
                text: None,
            },
            Self::EditClick { x, y } => WireDecision {
                action: "edit".into(),
                x: Some(*x),
                y: Some(*y),
                text: None,
            },
            Self::EditType { text } => WireDecision {
                action: "edit".into(),
                x: None,
                y: None,
                text: Some(text.clone()),
            },
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Decision {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = WireDecision::deserialize(deserializer)?;
        match (wire.action.as_str(), wire.x, wire.y, wire.text) {
            ("approve", None, None, None) => Ok(Self::Approve),
            ("reject", None, None, None) => Ok(Self::Reject),
            ("edit", Some(x), Some(y), None) => Ok(Self::EditClick { x, y }),
            ("edit", None, None, Some(text)) => Ok(Self::EditType { text }),
            _ => Err(serde::de::Error::custom("invalid approval decision")),
        }
    }
}

fn ensure_not_paused(paused: Option<String>) -> Result<(), ToolError> {
    match paused {
        Some(reason) => Err(ToolError::new(
            Code::ApprovalCancelled,
            format!("approval cancelled: {reason}"),
        )),
        None => Ok(()),
    }
}

pub fn pending(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(dir.join(PENDING)).ok()?).ok()
}

pub fn decide(dir: &Path, id: &str, decision: &Decision) -> Result<(), ToolError> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ToolError::invalid("invalid approval Id"));
    }
    let not_pending = || {
        ToolError::new(
            Code::ApprovalNotPending,
            "approval request is no longer pending",
        )
    };
    let request = pending(dir)
        .filter(|request| request["Id"].as_str() == Some(id))
        .ok_or_else(not_pending)?;
    match decision {
        Decision::Approve | Decision::Reject => {}
        Decision::EditType { text } if request["Tool"] == "type" => {
            check_text(text).map_err(ToolError::invalid)?;
        }
        Decision::EditClick { x, y } if request["Tool"] == "click" => {
            let state = crate::runtime::read_state(dir).ok_or("desktop unavailable")?;
            if !geometry::inside((state.width, state.height), (*x, *y)) {
                return Err(ToolError::invalid(
                    "edited coordinates are outside the desktop",
                ));
            }
        }
        _ => return Err(ToolError::invalid("invalid approval decision")),
    }
    let encoded = serde_json::to_vec(decision).map_err(|e| e.to_string())?;
    let decision_dir = dir.join(format!("approval-{id}"));
    let lock = decision_dir.join("lock");
    // Keep the reservation in place until the MCP server removes the directory.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .map_err(|_| not_pending())?;
    let result = crate::runtime::write_atomically(&decision_dir.join("decision"), &encoded);
    if result.is_err() {
        let _ = fs::remove_file(lock);
    }
    Ok(result?)
}

/// A point the input presses, or nothing for the keyboard focus, and its target.
type Checked = (Option<(u32, u32)>, Option<Target>);

/// The parts of the screen that must not change before the input is sent.
fn watched_regions(size: (u32, u32), targets: &[Checked]) -> Vec<Region> {
    let rect = |value: &Value, keys: [&str; 4], margin| {
        let [x, y, width, height] = keys.map(|key| value[key].as_i64());
        let length = |value: Option<i64>| u32::try_from(value?).ok();
        Region::around(size, margin, (x?, y?), (length(width)?, length(height)?))
    };
    targets
        .iter()
        .enumerate()
        .filter_map(|(index, (point, target))| {
            let bounds = target.as_ref().and_then(|t| t.element.bounds.as_ref());
            if let Some(bounds) = bounds {
                return rect(bounds, ["X", "Y", "Width", "Height"], ELEMENT_MARGIN);
            }
            match (index, target, point) {
                (0, Some(target), _) => rect(&target.window.rect, ["x", "y", "width", "height"], 0),
                (_, _, Some((x, y))) => {
                    Region::around(size, POINT_MARGIN, (i64::from(*x), i64::from(*y)), (1, 1))
                }
                _ => None,
            }
        })
        .collect()
}

pub fn check(
    desktop: &Desktop,
    options: &Options,
    call: &mut Call,
    request: &Request,
) -> Result<Option<Decision>, ToolError> {
    let domain = request.domain.unwrap_or_default();
    let domain_allowed = allowed_domain(domain);
    let verdict = |probe| {
        decide_policy(
            request.intent,
            domain_allowed,
            request.action.clone(),
            options.on_failure,
            probe,
        )
    };
    // Without a declared intent, a key that enters nothing and activates
    // nothing is allowed whatever has the focus.
    if !request.acts()
        && verdict(Probe::Found {
            element: Element::default().traits(),
        }) == Verdict::Allow
    {
        return Ok(None);
    }
    let mut reason = None;
    let mut targets = Vec::new();
    for point in request.points() {
        let lookup = accessibility(desktop, point)?;
        let probe = match &lookup {
            Lookup::Nothing => Probe::Found {
                element: Element::default().traits(),
            },
            Lookup::Found(target) => Probe::Found {
                element: target.element.traits(),
            },
            Lookup::Failed { detail, .. } => {
                debug(|| format!("approval: the accessibility lookup failed: {detail}"));
                Probe::Failed
            }
        };
        let target = match (verdict(probe), lookup) {
            (Verdict::Refuse, Lookup::Failed { detail, .. }) => {
                return Err(ToolError::new(
                    Code::ProbeFailed,
                    format!(
                        "sellaite could not check the {} target through AT-SPI2: {detail}",
                        request.tool
                    ),
                ));
            }
            (Verdict::Approve { reason: found }, lookup) => {
                let target = match lookup {
                    Lookup::Found(target) => Some(target),
                    // The user approves by the window alone.
                    Lookup::Failed {
                        window: Some(window),
                        ..
                    } if options.on_failure == OnFailure::Approve => {
                        Some(Target::window_only(window))
                    }
                    _ => None,
                };
                if reason.is_none() {
                    reason = Some(found);
                    targets.insert(0, (point, target));
                    continue;
                }
                target
            }
            (_, Lookup::Found(target)) => Some(target),
            _ => None,
        };
        targets.push((point, target));
    }
    let Some(reason) = reason else {
        return Ok(None);
    };
    debug(|| {
        format!(
            "approval: {} needs a decision: {}",
            request.tool,
            policy::describe(reason)
        )
    });
    let window_only = options.on_failure == OnFailure::Approve;
    let target = targets[0]
        .1
        .as_ref()
        .filter(|target| {
            target.element.bounds.is_some() || (window_only && target.is_window_only())
        })
        .ok_or_else(|| {
            ToolError::new(
                Code::TargetUnavailable,
                "approval requires a unique accessible target in a visible window; take a new screenshot",
            )
        })?;
    let info = desktop.info();
    let id = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    );
    let secret = matches!(reason, Reason::Password | Reason::PasswordField);
    let pending = json!({
        "Id": id, "Tool": request.tool, "Reason": policy::describe(reason),
        "Domain": (request.intent == Intent::Navigate).then_some(domain),
        "Target": {
            "Application": target.window.application(),
            "Window": target.window.title(),
            "Role": target.element.role,
            "Name": target.element.name,
        },
        "Bounds": target.element.bounds,
        "X": request.point.map(|(x, _)| x), "Y": request.point.map(|(_, y)| y),
        "ToX": request.release.map(|(x, _)| x), "ToY": request.release.map(|(_, y)| y),
        "Keys": request.keys.filter(|_| !secret),
    });
    let regions = watched_regions((info.width, info.height), &targets);
    let screen = desktop.capture(None)?;
    let decision = ask(desktop, options.timeout, call, &id, &pending)?;
    debug(|| {
        format!(
            "approval: {}",
            if decision == Decision::Reject {
                "rejected"
            } else {
                "approved"
            }
        )
    });
    if decision == Decision::Reject {
        return Err(ToolError::new(
            Code::ApprovalRejected,
            "the user rejected the action",
        ));
    }
    ensure_not_paused(desktop.paused())?;
    let now = desktop.capture(None)?;
    if !regions.iter().all(|region| screen.same_in(&now, *region)) {
        return Err(ToolError::new(
            Code::TargetChanged,
            "the screen around the target changed during approval; take a new screenshot",
        ));
    }
    for (point, target) in targets {
        let point = match (point, &decision) {
            (Some(_), Decision::EditClick { x, y }) => Some((*x, *y)),
            _ => point,
        };
        if !still_there(desktop, point, target.as_ref())? {
            return Err(ToolError::new(
                Code::TargetChanged,
                "input target changed during approval; take a new screenshot",
            ));
        }
    }
    ensure_not_paused(desktop.paused())?;
    call.check()?;
    Ok(Some(decision))
}

fn still_there(
    desktop: &Desktop,
    point: Option<(u32, u32)>,
    target: Option<&Target>,
) -> Result<bool, ToolError> {
    if let Some(target) = target.filter(|target| target.is_window_only()) {
        let window = visible_window(&desktop.info().swaysock, point)?;
        return Ok(window.as_ref() == Some(&target.window));
    }
    Ok(match accessibility(desktop, point)? {
        Lookup::Found(now) => Some(&now) == target,
        Lookup::Nothing | Lookup::Failed { .. } => target.is_none(),
    })
}

/// Publishes the request for the dashboard and waits for its decision.
fn ask(
    desktop: &Desktop,
    timeout: Duration,
    call: &mut Call,
    id: &str,
    pending: &Value,
) -> Result<Decision, ToolError> {
    let dir = desktop.info().runtime_dir;
    let path = dir.join(PENDING);
    let decision_dir = dir.join(format!("approval-{id}"));
    let response = decision_dir.join("decision");
    fs::create_dir(&decision_dir).map_err(|e| e.to_string())?;
    if let Err(error) = crate::runtime::write_atomically(&path, pending.to_string().as_bytes()) {
        let _ = fs::remove_dir_all(&decision_dir);
        return Err(error.into());
    }
    let started = Instant::now();
    let result = loop {
        if let Err(cancelled) = ensure_not_paused(desktop.paused()).and_then(|()| call.check()) {
            break Err(cancelled);
        }
        if started.elapsed() >= timeout {
            break Err(ToolError::new(Code::ApprovalTimedOut, "approval timed out"));
        }
        if let Ok(bytes) = fs::read(&response) {
            break serde_json::from_slice::<Decision>(&bytes).map_err(|e| e.to_string().into());
        }
        call.report("waiting for the user's approval", timeout);
        std::thread::sleep(
            Duration::from_millis(100).min(timeout.saturating_sub(started.elapsed())),
        );
    };
    let _ = fs::remove_file(path);
    let _ = fs::remove_dir_all(decision_dir);
    result
}

fn allowed_domain(domain: &str) -> bool {
    allowed_domain_in(
        domain,
        &std::env::var("SELLAITE_ALLOWED_DOMAINS").unwrap_or_default(),
    )
}

fn allowed_domain_in(domain: &str, allowlist: &str) -> bool {
    !domain.is_empty()
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        && allowlist
            .split(',')
            .any(|entry| entry.trim().eq_ignore_ascii_case(domain))
}

fn risky_button(role: &str, name: &str) -> bool {
    matches!(role, "push button" | "toggle button" | "button")
        && name.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "send" | "submit" | "purchase" | "buy" | "pay" | "checkout"
            )
        })
}

fn visible_windows(tree: &Value) -> impl Iterator<Item = &Value> {
    let mut todo = vec![tree];
    std::iter::from_fn(move || {
        while let Some(node) = todo.pop() {
            for key in ["nodes", "floating_nodes"] {
                todo.extend(node[key].as_array().into_iter().flatten());
            }
            if node["visible"] == true && node["pid"].is_u64() {
                return Some(node);
            }
        }
        None
    })
}

fn visible_window(swaysock: &Path, point: Option<(u32, u32)>) -> Result<Option<Window>, String> {
    let focus = match point {
        Some(_) => None,
        None => seat_focus(swaysock, AGENT_SEAT)?,
    };
    let tree = swaymsg(swaysock, &["-t", "get_tree"])?;
    let mut candidates = visible_windows(&tree).filter(|window| match point {
        Some((x, y)) => {
            let rect = &window["rect"];
            let left = rect["x"].as_i64().unwrap_or_default();
            let top = rect["y"].as_i64().unwrap_or_default();
            let (x, y) = (i64::from(x), i64::from(y));
            (left..left + rect["width"].as_i64().unwrap_or_default()).contains(&x)
                && (top..top + rect["height"].as_i64().unwrap_or_default()).contains(&y)
        }
        None => window["id"]
            .as_u64()
            .zip(focus)
            .is_some_and(|(id, focus)| id == focus),
    });
    candidates
        .next()
        .filter(|_| candidates.next().is_none())
        .map(|window| {
            Window::deserialize(window).map_err(|e| format!("cannot read the sway window: {e}"))
        })
        .transpose()
}

fn atspi_library(value: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    value.filter(|v| !v.is_empty())
}

/// Runs the AT-SPI2 probe, which gets 0.75 seconds.
fn probe(library: &OsStr, args: &[&str]) -> Result<Result<Vec<u8>, String>, ToolError> {
    let output = std::process::Command::new("timeout")
        // -I keeps modules in the working directory from replacing Python's own.
        .args([
            "0.75s",
            "python3",
            "-Ic",
            include_str!("approval_target.py"),
        ])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run timeout (package: coreutils): {e}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim_end();
    match output.status.code() {
        Some(0) => Ok(Ok(output.stdout)),
        Some(126 | 127) => Err(format!(
            "cannot run python3 (Ubuntu package: python3, Arch package: python): {stderr}"
        )
        .into()),
        Some(78) => Err(format!(
            "cannot load libatspi from SELLAITE_ATSPI_LIBRARY={}; install libatspi2.0-0t64 (Ubuntu) or at-spi2-core (Arch): {stderr}",
            library.to_string_lossy()
        )
        .into()),
        Some(124) => Ok(Err("the lookup timed out after 0.75 seconds".into())),
        _ => Ok(Err(format!("the lookup failed with {}", output.status))),
    }
}

pub fn targets() -> Targets {
    let Some(library) = atspi_library(std::env::var_os("SELLAITE_ATSPI_LIBRARY")) else {
        return Targets::Disabled;
    };
    match probe(&library, &["--check"]) {
        Ok(Ok(_)) => Targets::Available,
        Ok(Err(detail)) => {
            debug(|| format!("approval targets are unavailable: {detail}"));
            Targets::Unavailable
        }
        Err(error) => {
            debug(|| format!("approval targets are unavailable: {}", error.message));
            Targets::Unavailable
        }
    }
}

fn accessibility(desktop: &Desktop, point: Option<(u32, u32)>) -> Result<Lookup, ToolError> {
    let Some(library) = atspi_library(std::env::var_os("SELLAITE_ATSPI_LIBRARY")) else {
        return Ok(Lookup::Nothing);
    };
    let info = desktop.info();
    let Some(window) = visible_window(&info.swaysock, point)? else {
        return Ok(Lookup::Nothing);
    };
    let coords = point.map(|(x, y)| format!("{x},{y}")).unwrap_or_default();
    let found = probe(
        &library,
        &[
            &info.id,
            &coords,
            &window.pid.to_string(),
            window.title(),
            &window.rect.to_string(),
        ],
    )?;
    let failed = |detail: String, window| Ok(Lookup::Failed { detail, window });
    let stdout = match found {
        Ok(stdout) => stdout,
        Err(detail) => return failed(detail, Some(window)),
    };
    let element: Option<Element> = match serde_json::from_slice(&stdout) {
        Ok(element) => element,
        Err(e) => return failed(format!("the lookup printed no target: {e}"), Some(window)),
    };
    let Some(element) = element else {
        return Ok(Lookup::Nothing);
    };
    if visible_window(&info.swaysock, point)?.as_ref() != Some(&window) {
        return failed("the window changed during the lookup".into(), None);
    }
    Ok(Lookup::Found(Target { window, element }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_edit_publishes_the_replacement_text() {
        let dir = tempfile::tempdir().unwrap();
        let request = json!({"Id": "123", "Tool": "type"});
        fs::write(dir.path().join(PENDING), request.to_string()).unwrap();
        let decision_dir = dir.path().join("approval-123");
        fs::create_dir(&decision_dir).unwrap();
        let decision = Decision::EditType {
            text: "été\n日本".into(),
        };

        decide(dir.path(), "123", &decision).unwrap();

        let written = fs::read(decision_dir.join("decision")).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&written).unwrap(),
            json!({"Action": "edit", "Text": "été\n日本"})
        );
        assert_eq!(
            serde_json::from_slice::<Decision>(&written).unwrap(),
            decision
        );
        assert_eq!(pending(dir.path()), Some(request));
    }

    #[test]
    fn decide_rejects_non_digit_request_ids() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["", "../evil", "12a3", "123/4"] {
            fs::write(
                dir.path().join(PENDING),
                json!({"Id": bad, "Tool": "click"}).to_string(),
            )
            .unwrap();
            assert_eq!(
                decide(dir.path(), bad, &Decision::Approve),
                Err(ToolError::invalid("invalid approval Id"))
            );
        }
    }

    #[test]
    fn post_decision_pause_reports_approval_cancelled_with_reason() {
        assert_eq!(ensure_not_paused(None), Ok(()));
        assert_eq!(
            ensure_not_paused(Some("the user pressed Stop in the dashboard".into())),
            Err(ToolError::new(
                Code::ApprovalCancelled,
                "approval cancelled: the user pressed Stop in the dashboard"
            ))
        );
    }

    #[test]
    fn empty_atspi_library_env_is_treated_as_unset() {
        assert_eq!(atspi_library(None), None);
        assert_eq!(atspi_library(Some("".into())), None);
        assert_eq!(
            atspi_library(Some("libatspi.so.0".into())),
            Some("libatspi.so.0".into())
        );
    }

    #[test]
    fn only_a_click_can_be_edited_to_a_point_and_only_type_to_typable_text() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::runtime::State {
            pid: std::process::id(),
            start_time: None,
            width: 640,
            height: 480,
            wayland_display: None,
        };
        crate::runtime::write_state(dir.path(), &state).unwrap();
        let text = |text: &str| Decision::EditType { text: text.into() };
        let click = |x, y| Decision::EditClick { x, y };
        for (tool, decision) in [
            ("click", click(640, 0)),
            ("click", click(0, 480)),
            ("click", text("a")),
            ("type", text("a\r\n")),
            ("type", click(1, 1)),
            ("key", text("a")),
            ("key", click(1, 1)),
            ("drag", click(1, 1)),
        ] {
            let request = json!({"Id": "7", "Tool": tool}).to_string();
            fs::write(dir.path().join(PENDING), request).unwrap();
            let error = decide(dir.path(), "7", &decision).unwrap_err();
            assert_eq!(error.code, Code::InvalidArgument, "{tool}: {decision:?}");
        }
        let stale = decide(dir.path(), "8", &Decision::Approve).unwrap_err();
        assert_eq!(stale.code, Code::ApprovalNotPending);
    }

    #[test]
    fn roles_and_names_give_the_traits_of_an_element() {
        let traits = |role: &str, name: &str| {
            let element = Element {
                role: role.into(),
                name: name.into(),
                bounds: None,
            };
            let traits = element.traits();
            (
                traits.password_field,
                traits.text_field,
                traits.sensitive_button,
            )
        };
        assert_eq!(traits("password text", "Send"), (true, true, false));
        assert_eq!(traits("text", ""), (false, true, false));
        assert_eq!(traits("entry", ""), (false, true, false));
        assert_eq!(traits("terminal", ""), (false, false, false));
        assert_eq!(traits("push button", "Send"), (false, false, true));
    }

    #[test]
    fn only_the_surroundings_of_the_targets_are_watched() {
        let target = |bounds| Target {
            window: Window {
                id: 1,
                pid: 1,
                app_id: None,
                window_properties: None,
                name: None,
                rect: json!({"x": 100, "y": 0, "width": 900, "height": 480}),
            },
            element: Element {
                bounds,
                ..Element::default()
            },
        };
        let bounds = json!({"X": 40, "Y": 4, "Width": 100, "Height": 20});
        let size = (640, 480);
        let region = |x, y, width, height| Region::new(size, x, y, width, height).unwrap();
        assert_eq!(
            watched_regions(
                size,
                &[(Some((50, 10)), Some(target(Some(bounds.clone()))))]
            ),
            [region(32, 0, 116, 32)]
        );
        assert_eq!(
            watched_regions(size, &[(None, Some(target(None)))]),
            [region(100, 0, 540, 480)]
        );
        assert_eq!(
            watched_regions(
                size,
                &[
                    (Some((50, 10)), Some(target(Some(bounds)))),
                    (Some((600, 470)), None),
                ]
            ),
            [region(32, 0, 116, 32), region(584, 454, 33, 26)]
        );
    }

    #[test]
    fn allowed_domain_enforces_exact_ascii_hostnames() {
        assert!(!allowed_domain_in("", ""));
        assert!(!allowed_domain_in("", " , example.com , "));
        assert!(!allowed_domain_in("example.com", ""));

        let allowlist = " docs.example.com , API-2.Example-Site.org , localhost ";
        for allowed in [
            "docs.example.com",
            "DOCS.EXAMPLE.COM",
            "api-2.example-site.org",
            "LOCALHOST",
        ] {
            assert!(
                allowed_domain_in(allowed, allowlist),
                "{allowed} should be allowed"
            );
        }

        for rejected in [
            "",
            "example.com",
            "sub.docs.example.com",
            "docs.example.com.evil",
            "docs.example.com ",
            " docs.example.com",
            ".docs.example.com",
        ] {
            assert!(
                !allowed_domain_in(rejected, allowlist),
                "{rejected:?} should be rejected"
            );
        }

        // Characters outside ASCII alphanumeric, '-', and '.' are rejected even if listed.
        let malformed_allowlist = "https://example.com,example.com:443,example.com/path,user@example.com,ex_ample.com,*.example.com,例.jp";
        for malformed in malformed_allowlist.split(',') {
            assert!(
                !allowed_domain_in(malformed, malformed_allowlist),
                "{malformed:?} should be rejected"
            );
        }
    }

    #[test]
    fn risky_button_matches_button_roles_and_whole_action_words() {
        for role in ["push button", "toggle button", "button"] {
            for risky in [
                "Send",
                "SEND",
                "Send email",
                "Re-send",
                "Click_to_submit",
                "Submit!",
                "Purchase (2 items)",
                "Buy now",
                "Pay $10.00",
                "Proceed to Checkout",
            ] {
                assert!(
                    risky_button(role, risky),
                    "({role}, {risky:?}) should require approval"
                );
            }

            for safe in [
                "",
                "Cancel",
                "Save draft",
                "Sender",
                "Resend",
                "Submitting",
                "Purchased",
                "Buyer",
                "Buyout",
                "Payment",
                "Payload",
                "Repay",
                "Checkouts",
            ] {
                assert!(
                    !risky_button(role, safe),
                    "({role}, {safe:?}) should not match risky button words"
                );
            }
        }

        for non_button_role in ["", "text", "link", "check box", "menu item", "Push Button"] {
            assert!(
                !risky_button(non_button_role, "Send"),
                "role {non_button_role:?} should not match"
            );
        }
    }
}
