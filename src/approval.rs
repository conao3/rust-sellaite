use std::fs::{self, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::desktop::{AGENT_SEAT, Desktop};
use crate::launch::{seat_focus, swaymsg};

const PENDING: &str = "approval.json";
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Element {
    role: String,
    name: String,
    bounds: Option<Value>,
}

#[derive(PartialEq)]
struct Target {
    window: Window,
    element: Element,
}

#[derive(Deserialize, PartialEq)]
struct Window {
    id: u64,
    pid: u32,
    app_id: Option<String>,
    window_properties: Option<WindowProperties>,
    name: Option<String>,
    rect: Value,
}

#[derive(Deserialize, PartialEq)]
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

fn ensure_not_paused(paused: Option<String>) -> Result<(), String> {
    match paused {
        Some(reason) => Err(format!("approval cancelled: {reason}")),
        None => Ok(()),
    }
}

pub fn pending(dir: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(dir.join(PENDING)).ok()?).ok()
}

pub fn decide(dir: &Path, id: &str, decision: &Decision) -> Result<(), String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid approval Id".into());
    }
    let request = pending(dir)
        .filter(|request| request["Id"].as_str() == Some(id))
        .ok_or("approval request is no longer pending")?;
    match decision {
        Decision::Approve | Decision::Reject => {}
        Decision::EditType { text }
            if request["Tool"] == "type"
                && text.chars().count() <= crate::desktop::MAX_TYPE_CHARS => {}
        Decision::EditClick { x, y } if request["Tool"] == "click" => {
            let state = crate::runtime::read_state(dir).ok_or("desktop unavailable")?;
            if *x >= state.width || *y >= state.height {
                return Err("edited coordinates are outside the desktop".into());
            }
        }
        _ => return Err("invalid approval decision".into()),
    }
    let encoded = serde_json::to_vec(decision).map_err(|e| e.to_string())?;
    let decision_dir = dir.join(format!("approval-{id}"));
    let lock = decision_dir.join("lock");
    // Keep the reservation in place until the MCP server removes the directory.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .map_err(|e| e.to_string())?;
    let result = crate::runtime::write_atomically(&decision_dir.join("decision"), &encoded);
    if result.is_err() {
        let _ = fs::remove_file(lock);
    }
    result
}

pub fn check(
    desktop: &Desktop,
    tool: &str,
    args: &Value,
    point: Option<(u32, u32)>,
) -> Result<Option<Decision>, String> {
    let intent = crate::mcp::optional_str(args, "intent")?.unwrap_or("ordinary");
    let domain = crate::mcp::optional_str(args, "domain")?.unwrap_or("");
    let target = accessibility(desktop, point)?;
    let (role, name) = target
        .as_ref()
        .map(|target| (target.element.role.as_str(), target.element.name.as_str()))
        .unwrap_or_default();
    let reason = match intent {
        "send" | "submit" | "purchase" | "password" => intent,
        "navigate" if !allowed_domain(domain) => "navigation outside the allow list",
        "ordinary" | "navigate" if role == "password text" && tool == "type" => "password field",
        "ordinary" | "navigate" if tool == "click" && risky_button(role, name) => {
            "sensitive button"
        }
        "ordinary" | "navigate" => return Ok(None),
        _ => return Err("unknown action intent".into()),
    };
    let target = target.filter(|target| target.element.bounds.is_some()).ok_or(
        "approval requires a unique accessible target in a visible window; take a new screenshot",
    )?;
    let info = desktop.info();
    let dir = &info.runtime_dir;
    let id = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    );
    let request = json!({
        "Id": id, "Tool": tool, "Reason": reason,
        "Domain": if intent == "navigate" { Some(domain) } else { None },
        "Target": {
            "Application": target.window.application(),
            "Window": target.window.title(),
            "Role": target.element.role,
            "Name": target.element.name,
        },
        "Bounds": target.element.bounds,
        "X": point.map(|(x, _)| x), "Y": point.map(|(_, y)| y),
    });
    let screen = desktop.screenshot()?;
    let path = dir.join(PENDING);
    let decision_dir = dir.join(format!("approval-{id}"));
    let response = decision_dir.join("decision");
    fs::create_dir(&decision_dir).map_err(|e| e.to_string())?;
    if let Err(error) = crate::runtime::write_atomically(&path, request.to_string().as_bytes()) {
        let _ = fs::remove_dir_all(&decision_dir);
        return Err(error);
    }
    let timeout = approval_timeout(
        std::env::var("SELLAITE_TEST_APPROVAL_TIMEOUT_MS")
            .ok()
            .as_deref(),
    );
    let started = Instant::now();
    let result = loop {
        if let Err(cancelled) = ensure_not_paused(desktop.paused()) {
            break Err(cancelled);
        }
        if started.elapsed() >= timeout {
            break Err("approval timed out".into());
        }
        if let Ok(bytes) = fs::read(&response) {
            break serde_json::from_slice::<Decision>(&bytes).map_err(|e| e.to_string());
        }
        std::thread::sleep(
            Duration::from_millis(100).min(timeout.saturating_sub(started.elapsed())),
        );
    };
    let _ = fs::remove_file(path);
    let _ = fs::remove_dir_all(decision_dir);
    let decision = result?;
    if decision == Decision::Reject {
        return Err("the user rejected the action".into());
    }
    ensure_not_paused(desktop.paused())?;
    if desktop.screenshot()? != screen {
        return Err("desktop changed during approval; take a new screenshot".into());
    }
    let approved_point = match (point, &decision) {
        (Some(_), Decision::EditClick { x, y }) => Some((*x, *y)),
        _ => point,
    };
    if accessibility(desktop, approved_point)? != Some(target) {
        return Err("input target changed during approval; take a new screenshot".into());
    }
    ensure_not_paused(desktop.paused())?;
    Ok(Some(decision))
}

fn approval_timeout(override_ms: Option<&str>) -> Duration {
    override_ms
        .and_then(|value| value.parse::<u64>().ok())
        .map_or(TIMEOUT, Duration::from_millis)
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

fn accessibility(desktop: &Desktop, point: Option<(u32, u32)>) -> Result<Option<Target>, String> {
    let Some(library) = atspi_library(std::env::var_os("SELLAITE_ATSPI_LIBRARY")) else {
        return Ok(None);
    };
    let info = desktop.info();
    let Some(window) = visible_window(&info.swaysock, point)? else {
        return Ok(None);
    };
    let coords = point.map(|(x, y)| format!("{x},{y}")).unwrap_or_default();
    let output = std::process::Command::new("timeout")
        .args([
            "0.75s",
            "python3",
            "-c",
            include_str!("approval_target.py"),
            &info.id,
            &coords,
            &window.pid.to_string(),
            window.title(),
            &window.rect.to_string(),
        ])
        .output()
        .map_err(|e| format!("cannot run timeout (package: coreutils): {e}"))?;
    match output.status.code() {
        Some(0) => {
            let element: Option<Element> =
                serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
            if element.is_some() && visible_window(&info.swaysock, point)?.as_ref() != Some(&window)
            {
                return Ok(None);
            }
            Ok(element.map(|element| Target { window, element }))
        }
        Some(126 | 127) => Err(format!(
            "cannot run python3 (Ubuntu package: python3, Arch package: python): {}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        )),
        Some(78) => Err(format!(
            "cannot load libatspi from SELLAITE_ATSPI_LIBRARY={}; install libatspi2.0-0t64 (Ubuntu) or at-spi2-core (Arch): {}",
            library.to_string_lossy(),
            String::from_utf8_lossy(&output.stderr).trim_end()
        )),
        _ => Ok(None),
    }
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
                Err("invalid approval Id".into())
            );
        }
    }

    #[test]
    fn post_decision_pause_reports_approval_cancelled_with_reason() {
        assert_eq!(ensure_not_paused(None), Ok(()));
        assert_eq!(
            ensure_not_paused(Some("the user pressed Stop in the dashboard".into())),
            Err("approval cancelled: the user pressed Stop in the dashboard".into())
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
    fn approval_timeout_defaults_to_sixty_seconds_and_honors_test_override() {
        assert_eq!(approval_timeout(None), Duration::from_secs(60));
        assert_eq!(approval_timeout(Some("")), Duration::from_secs(60));
        assert_eq!(approval_timeout(Some("invalid")), Duration::from_secs(60));
        assert_eq!(approval_timeout(Some("-1")), Duration::from_secs(60));
        assert_eq!(approval_timeout(Some("250")), Duration::from_millis(250));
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
