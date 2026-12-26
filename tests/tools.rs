mod common;
mod first_seat;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use common::{Mcp, new_root, runtime_root, sellaite, wait_for};
use first_seat::{Event, FirstSeatClient};

const LEFT: u32 = 0x110;

fn desktop_command(args: &[&str]) -> Output {
    sellaite().arg("desktop").args(args).output().unwrap()
}

fn listed(root: &Path) -> Vec<Value> {
    let output = desktop_list(root);
    let list: Value = serde_json::from_slice(&output.stdout).unwrap();
    list["Desktops"].as_array().unwrap().clone()
}

fn desktop_list(root: &Path) -> Output {
    sellaite()
        .args(["desktop", "list-desktops"])
        .env("SELLAITE_RUNTIME_ROOT", root)
        .output()
        .unwrap()
}

fn client_width(swaysock: &str) -> Option<u64> {
    fn find(node: &Value) -> Option<u64> {
        if node["app_id"] == first_seat::APP_ID {
            return node["rect"]["width"].as_u64();
        }
        ["nodes", "floating_nodes"]
            .iter()
            .filter_map(|key| node[key].as_array())
            .flatten()
            .find_map(find)
    }
    let tree = Command::new("swaymsg")
        .args(["-r", "-s", swaysock, "-t", "get_tree"])
        .output()
        .expect("run swaymsg");
    find(&serde_json::from_slice(&tree.stdout).ok()?)
}

#[test]
fn pointer_tools_reach_the_client_and_stop_when_the_agent_is_paused() {
    let mut mcp = Mcp::spawn();
    let info = mcp.call("start_desktop", json!({"width": 800, "height": 600}))["structuredContent"]
        .clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let runtime_dir = PathBuf::from(info["XdgRuntimeDir"].as_str().unwrap());
    let client =
        FirstSeatClient::connect(&runtime_dir.join(info["WaylandDisplay"].as_str().unwrap()));
    wait_for("the client's window to fill the output", || {
        client_width(info["Swaysock"].as_str().unwrap()).filter(|width| *width > 400)
    });
    wait_for("the first click to reach the client", || {
        mcp.call("click", json!({"x": 400, "y": 300}));
        std::thread::sleep(Duration::from_millis(200));
        (client.buttons() > 0).then_some(())
    });
    std::thread::sleep(Duration::from_millis(200));

    let mut seen = client.events().len();
    let mut next = |count: usize| {
        let events = wait_for("the client's events", || {
            let events = client.events();
            (events.len() >= seen + count).then(|| events[seen..].to_vec())
        });
        seen += events.len();
        events
    };
    let click = [Event::Button(LEFT), Event::Released(LEFT, (0, 0))];
    mcp.call("click", json!({"x": 300, "y": 200, "count": 2}));
    assert_eq!(next(4), [click.clone(), click.clone()].concat());

    let scroll = |vertical, notches| Event::Scroll { vertical, notches };
    mcp.call("scroll", json!({"x": 300, "y": 200, "dy": 2}));
    assert_eq!(next(2), [scroll(true, 1), scroll(true, 1)]);
    mcp.call("scroll", json!({"x": 300, "y": 200, "dx": -1, "dy": -1}));
    assert_eq!(next(2), [scroll(false, -1), scroll(true, -1)]);

    mcp.call(
        "drag",
        json!({"x": 300, "y": 200, "to_x": 420, "to_y": 150}),
    );
    assert_eq!(
        next(2),
        [Event::Button(LEFT), Event::Released(LEFT, (120, -50))]
    );
    // A move presses nothing, and leaves the pointer where the next press is.
    let moved = mcp.call("move", json!({"x": 10, "y": 590}));
    assert_eq!(moved["content"][0]["text"], "moved to (10, 590)");

    for (tool, arguments, message) in [
        (
            "drag",
            json!({"x": 1, "y": 1, "to_x": 800, "to_y": 1}),
            "drag end (800, 1) is outside the 800x600 desktop",
        ),
        (
            "scroll",
            json!({"x": 1, "y": 600, "dy": 1}),
            "scroll (1, 600) is outside the 800x600 desktop",
        ),
        (
            "move",
            json!({"x": 900, "y": 1}),
            "move (900, 1) is outside the 800x600 desktop",
        ),
    ] {
        let (code, text) = mcp.error(tool, arguments);
        assert_eq!((code.as_str(), text.as_str()), ("InvalidArgument", message));
    }

    // Stop during a drag brings the pointer back before the release.
    let request = mcp.send_request(
        "tools/call",
        json!({"name": "drag", "arguments": {"x": 20, "y": 200, "to_x": 780, "to_y": 200}}),
    );
    assert_eq!(next(1), [Event::Button(LEFT)]);
    let paused = desktop_command(&["pause-desktop", "--desktop-id", &id]);
    assert!(paused.status.success(), "{paused:?}");
    let result = mcp.read_result(request);
    let (code, _) = common::error_of(&result);
    assert_eq!(code, "Paused", "{result}");
    assert_eq!(next(1), [Event::Released(LEFT, (0, 0))]);

    drop(client);
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn the_cli_pauses_and_resumes_a_desktop_in_its_own_runtime_root() {
    let mut mcp = Mcp::spawn();
    let info = mcp.call("start_desktop", json!({}))["structuredContent"].clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let runtime_dir = Path::new(info["XdgRuntimeDir"].as_str().unwrap());
    assert_eq!(runtime_dir.parent(), Some(runtime_root()));
    let here = |id: &str| listed(runtime_root()).iter().any(|d| d["Id"] == id);
    assert!(here(&id));
    let other = new_root();
    assert!(listed(other.path()).is_empty());

    let paused = desktop_command(&["pause-desktop", "--desktop-id", &id]);
    assert_eq!(paused.status.code(), Some(0), "{paused:?}");
    let state: Value = serde_json::from_slice(&paused.stdout).unwrap();
    assert_eq!(state["Paused"], true, "{state}");
    let (code, message) = mcp.error("click", json!({"x": 1, "y": 1}));
    assert_eq!(code, "Paused");
    assert!(message.contains("pause-desktop"), "{message}");
    let resumed = desktop_command(&["resume-desktop", "--desktop-id", &id]);
    assert_eq!(resumed.status.code(), Some(0), "{resumed:?}");
    wait_for("the agent to resume", || {
        mcp.call("get_desktop_status", json!({}))["structuredContent"]["PauseReason"]
            .is_null()
            .then_some(())
    });
    for command in ["pause-desktop", "resume-desktop"] {
        let missing = desktop_command(&[command, "--desktop-id", "Zz9999"]);
        assert_eq!(missing.status.code(), Some(254), "{command}");
        let invalid = desktop_command(&[command, "--desktop-id", "../x"]);
        assert_eq!(invalid.status.code(), Some(252), "{command}");
    }
    mcp.call("stop_desktop", json!({}));
    assert!(!here(&id));

    let shared = other.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    for root in [&shared, Path::new("/nonexistent"), Path::new("relative")] {
        let refused = desktop_list(root);
        assert_eq!(refused.status.code(), Some(252), "{}", root.display());
        let error = String::from_utf8(refused.stderr).unwrap();
        assert!(error.contains("SELLAITE_RUNTIME_ROOT"), "{error}");
    }
}

#[test]
fn debug_writes_diagnostics_without_arguments_to_standard_error() {
    use std::io::Write;
    use std::process::Stdio;

    let run = |flags: &[&str]| {
        let mut child = sellaite()
            .args(flags)
            .args(["mcp", "serve-mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "type", "arguments": {"text": "private placeholder"}}
        });
        writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let diagnostics = run(&["--debug"]);
    assert!(
        diagnostics.contains("tool \"type\": NoDesktop"),
        "{diagnostics}"
    );
    assert!(!diagnostics.contains("private placeholder"));
    assert_eq!(run(&["--debug", "--no-debug"]), "");
    assert_eq!(run(&[]), "");
}

#[test]
fn a_private_launch_has_its_own_home_and_no_session_bus() {
    let user_home = tempfile::tempdir().unwrap();
    let user_home = user_home.path().to_str().unwrap();
    let mut mcp = Mcp::spawn_with_env([
        ("HOME", user_home),
        ("XDG_CONFIG_HOME", user_home),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus"),
    ]);
    let info = mcp.call("start_desktop", json!({}))["structuredContent"].clone();
    let runtime_dir = Path::new(info["XdgRuntimeDir"].as_str().unwrap()).to_path_buf();
    let mut environment = |arguments: Value| -> Vec<String> {
        let launched = mcp.call("launch", arguments);
        let pid = &launched["structuredContent"]["Pid"];
        wait_for("the launched program's environment", || {
            let bytes = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
            let entries: Vec<String> = String::from_utf8_lossy(&bytes)
                .split('\0')
                .map(str::to_string)
                .collect();
            entries
                .iter()
                .any(|entry| entry.starts_with("SELLAITE_DESKTOP="))
                .then_some(entries)
        })
    };
    let has = |entries: &[String], entry: String| entries.contains(&entry);

    let shared = environment(json!({"argv": ["sleep", "60"]}));
    assert!(has(&shared, format!("HOME={user_home}")), "{shared:?}");
    assert!(has(&shared, format!("XDG_CONFIG_HOME={user_home}")));

    let private = environment(json!({"argv": ["sleep", "60"], "isolation": "private"}));
    let home = runtime_dir.join("home");
    assert!(
        has(&private, format!("HOME={}", home.display())),
        "{private:?}"
    );
    assert!(has(&private, "DBUS_SESSION_BUS_ADDRESS=disabled:".into()));
    assert!(
        !private.iter().any(|entry| entry.contains(user_home)),
        "{private:?}"
    );
    let mode = std::fs::metadata(&home).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    let window = mcp.call(
        "launch",
        json!({
            "argv": ["foot", "--app-id", "private", "sleep", "60"],
            "isolation": "private",
            "wait_for_window": true
        }),
    );
    assert_eq!(window["structuredContent"]["Window"]["AppId"], "private");
    mcp.call("stop_desktop", json!({}));
    assert!(!home.exists());
}

#[test]
fn a_stable_screen_can_be_limited_to_a_region_or_a_number_of_pixels() {
    let mut mcp = Mcp::spawn();
    mcp.call("start_desktop", json!({"width": 640, "height": 480}));
    mcp.call(
        "launch",
        json!({
            "argv": [
                "foot", "sh", "-c",
                "printf '\\033[?25l'; while :; do printf '\\033[1;1HX'; sleep 0.15; printf '\\033[1;1H '; sleep 0.15; done"
            ],
            "wait_for_window": true
        }),
    );
    std::thread::sleep(Duration::from_millis(500));
    let limits = |extra: Value| {
        let mut arguments = json!({"quiet_ms": 700, "timeout_ms": 3000});
        for (key, value) in extra.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        arguments
    };
    let (code, message) = mcp.error("wait_for_stable_screen", limits(json!({})));
    assert_eq!(code, "TimedOut", "{message}");
    let top = json!({"x": 0, "y": 0, "width": 640, "height": 60});
    let (code, _) = mcp.error("wait_for_stable_screen", limits(json!({"region": top})));
    assert_eq!(code, "TimedOut");
    let bottom = json!({"x": 0, "y": 240, "width": 640, "height": 240});
    mcp.call("wait_for_stable_screen", limits(json!({"region": bottom})));
    mcp.call(
        "wait_for_stable_screen",
        limits(json!({"max_changed_pixels": 2000})),
    );
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn a_cancelled_launch_leaves_the_notes_and_the_next_call_works() {
    let mut mcp = Mcp::spawn();
    let info = mcp.call("start_desktop", json!({}))["structuredContent"].clone();
    let id = info["Id"].as_str().unwrap();
    mcp.request("logging/setLevel", json!({"level": "info"}));

    let started = Instant::now();
    let request = mcp.send_request(
        "tools/call",
        json!({
            "name": "launch",
            "arguments": {"argv": ["sleep", "60"], "wait_for_window": true, "timeout_ms": 60_000},
            "_meta": {"progressToken": 7}
        }),
    );
    // The server answers while the launch waits.
    assert_eq!(mcp.request("ping", json!({})), json!({}));
    let note = desktop_command(&["create-note", "--desktop-id", id, "--text", "secret plan"]);
    assert!(note.status.success(), "{note:?}");
    let mut progress = 0;
    let announced = loop {
        let message = mcp.read_message();
        match message["method"].as_str() {
            Some("notifications/progress") => progress += 1,
            Some("notifications/message") => break message,
            _ => panic!("unexpected {message}"),
        }
    };
    assert_eq!(announced["params"]["data"]["DesktopId"], id, "{announced}");
    assert_eq!(announced["params"]["data"]["PendingNotes"], 1);
    assert!(!announced.to_string().contains("secret plan"));

    mcp.notify("notifications/cancelled", json!({"requestId": request}));
    let next = mcp.call("wait", json!({"milliseconds": 1500}));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(next.to_string().contains("secret plan"), "{next}");
    progress += mcp
        .notifications
        .iter()
        .filter(|message| message["method"] == "notifications/progress")
        .count();
    assert!(progress >= 1, "no progress was reported");
    assert!(
        !mcp.notifications
            .iter()
            .any(|message| message["method"] == "notifications/message"),
        "a note was announced twice: {:?}",
        mcp.notifications
    );
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn the_approval_probe_ignores_python_modules_in_the_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("json.py"),
        "open('imported', 'w').close()\n",
    )
    .unwrap();
    let mut mcp = Mcp::start(
        sellaite()
            .current_dir(dir.path())
            .env("SELLAITE_ATSPI_LIBRARY", "/nonexistent/libatspi.so.0"),
    );
    mcp.call("start_desktop", json!({}));
    mcp.call("launch", json!({"argv": ["foot"], "wait_for_window": true}));
    // The probe ran up to loading the library, which follows its imports.
    let (_, message) = mcp.error("click", json!({"x": 200, "y": 200}));
    assert!(message.contains("cannot load libatspi"), "{message}");
    assert!(!dir.path().join("imported").exists());
    mcp.call("stop_desktop", json!({}));
}
