mod common;
mod first_seat;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use serde_json::{Value, json};

use common::{Mcp, error_of, new_root, runtime_root, sellaite, wait_for};
use first_seat::{Event, FirstSeatClient};

struct Dashboard {
    child: Child,
    host: String,
    cookie: String,
}

impl Dashboard {
    fn spawn() -> Self {
        Self::spawn_in(runtime_root())
    }

    fn spawn_in(root: &Path) -> Self {
        let mut child = sellaite()
            .env("SELLAITE_RUNTIME_ROOT", root)
            .args(["dashboard", "serve", "--address", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the dashboard");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let url: Value = serde_json::from_str(&line).expect("the dashboard URL");
        let (host, token) = url["Url"]
            .as_str()
            .unwrap()
            .trim_start_matches("http://")
            .split_once("/?token=")
            .unwrap();
        let port = host.rsplit_once(':').unwrap().1;
        Self {
            child,
            host: host.to_owned(),
            cookie: format!("sellaite-{port}={token}"),
        }
    }

    fn send(&self, head: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(&self.host).unwrap();
        let (request_line, rest) = head.split_once("\r\n").unwrap();
        write!(
            stream,
            "{request_line}\r\nCookie: {}\r\n{rest}",
            self.cookie
        )
        .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("an HTTP response");
        let status = std::str::from_utf8(&response[9..12])
            .unwrap()
            .parse()
            .unwrap();
        (status, response[split + 4..].to_vec())
    }

    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        self.send(&format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.host
        ))
    }

    fn graphql(&self, origin: &str, query: &str, variables: Value) -> (u16, Value) {
        let body = json!({"query": query, "variables": variables}).to_string();
        let (status, response) = self.send(&format!(
            "POST /api/graphql HTTP/1.1\r\nHost: {}\r\nOrigin: {origin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.host,
            body.len()
        ));
        let result = if status == 200 {
            serde_json::from_slice(&response).unwrap()
        } else {
            Value::Null
        };
        (status, result)
    }

    fn control(&self, action: &str, id: &str, origin: &str) -> (u16, Value) {
        self.graphql(
            origin,
            &format!("mutation($id: String!) {{ {action}(id: $id) {{ ... on Desktop {{ id }} ... on OperationError {{ code message }} }} }}"),
            json!({"id": id}),
        )
    }

    fn note(&self, id: &str, origin: &str, text: &str) -> (u16, Value) {
        self.graphql(
            origin,
            "mutation($id: String!, $text: String!) { createNote(id: $id, text: $text) { ... on Desktop { PendingNotes: pendingNotes } ... on OperationError { code message } } }",
            json!({"id": id, "text": text}),
        )
    }

    fn decide(&self, id: &str, request: &str, origin: &str, decision: &Value) -> (u16, Value) {
        self.graphql(
            origin,
            "mutation($id: String!, $request: String!, $decision: ApprovalDecision!) { decideApproval(id: $id, requestId: $request, decision: $decision) { ... on ApprovalDecided { requestId } ... on OperationError { code message } } }",
            json!({"id": id, "request": request, "decision": {
                "action": decision["Action"].as_str().unwrap().to_uppercase(),
                "x": decision["X"], "y": decision["Y"], "text": decision["Text"],
            }}),
        )
    }

    fn origin(&self) -> String {
        format!("http://{}", self.host)
    }

    fn desktop(&self, id: &str) -> Option<Value> {
        let (status, list) = self.graphql(&self.origin(), "{ desktops { Id: id Paused: paused PausedReason: pausedReason ResumePending: resumePending UserSeatIdle: userSeatIdle TakingOver: takingOver PendingNotes: pendingNotes OldestNoteSeconds: oldestNoteSeconds PendingApproval: pendingApproval { Id: id Tool: tool Reason: reason X: x Y: y ToX: toX ToY: toY Keys: keys Target: target { Application: application Window: window Role: role Name: name } Bounds: bounds { X: x Y: y Width: width Height: height } } } }", json!({}));
        assert_eq!(status, 200);
        list["data"]["desktops"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["Id"] == id)
            .cloned()
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn dashboard_vnc(dashboard: &Dashboard, id: &str, connection: &str) -> BufReader<TcpStream> {
    let key = base64::engine::general_purpose::STANDARD.encode(b"the sample nonce");
    let mut ws = TcpStream::connect(&dashboard.host).unwrap();
    write!(
        ws,
        "GET /api/desktops/{id}/vnc?connection={connection} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nCookie: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        dashboard.host,
        dashboard.origin(),
        dashboard.cookie
    )
    .unwrap();
    ws.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut reader = BufReader::new(ws);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    assert!(status.starts_with("HTTP/1.1 101"), "{status}");
    let mut accepted = false;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        accepted |= line.trim().split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("Sec-WebSocket-Accept")
                && value.trim() == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        });
        if line.trim().is_empty() {
            break;
        }
    }
    assert!(accepted);
    let mut frame = [0u8; 14];
    reader.read_exact(&mut frame).unwrap();
    assert_eq!(frame[0], 0x82);
    assert_eq!(frame[1], 12);
    assert_eq!(&frame[2..], b"RFB 003.008\n");
    send_vnc(reader.get_mut(), b"RFB 003.008\n");
    send_vnc(reader.get_mut(), &[1]);
    send_vnc(reader.get_mut(), &[1]);
    reader
}

fn send_vnc(stream: &mut TcpStream, data: &[u8]) {
    let key = [1, 2, 3, 4];
    let mut frame = vec![0x82, 0x80 | u8::try_from(data.len()).unwrap()];
    frame.extend(key);
    frame.extend(data.iter().enumerate().map(|(i, byte)| byte ^ key[i % 4]));
    stream.write_all(&frame).unwrap();
}

fn takeover(dashboard: &Dashboard, id: &str, action: &str, connection: &str) -> Value {
    let body = json!({"query": format!("mutation($id: String!) {{ {action}(id: $id) {{ ... on Desktop {{ id ownsTakeover }} ... on OperationError {{ code message }} }} }}"), "variables": {"id": id}}).to_string();
    let (status, response) = dashboard.send(&format!(
        "POST /api/graphql HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nX-Sellaite-Connection: {connection}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        dashboard.host, dashboard.origin(), body.len()
    ));
    assert_eq!(status, 200);
    serde_json::from_slice(&response).unwrap()
}

fn vnc_client(socket: &Path) -> UnixStream {
    let mut vnc = UnixStream::connect(socket).expect("connect to wayvnc");
    let mut version = [0u8; 12];
    vnc.read_exact(&mut version).unwrap();
    assert_eq!(&version, b"RFB 003.008\n");
    vnc.write_all(b"RFB 003.008\n").unwrap();
    let mut count = [0u8; 1];
    vnc.read_exact(&mut count).unwrap();
    let mut types = vec![0u8; usize::from(count[0])];
    vnc.read_exact(&mut types).unwrap();
    assert!(types.contains(&1), "wayvnc offers no security type None");
    vnc.write_all(&[1]).unwrap();
    let mut result = [0u8; 4];
    vnc.read_exact(&mut result).unwrap();
    assert_eq!(result, [0, 0, 0, 0]);
    vnc.write_all(&[1]).unwrap();
    let mut init = [0u8; 24];
    vnc.read_exact(&mut init).unwrap();
    let name_len = u32::from_be_bytes(init[20..24].try_into().unwrap());
    let mut name = vec![0u8; name_len as usize];
    vnc.read_exact(&mut name).unwrap();
    vnc
}

fn user_seat(swaysock: &str) -> Value {
    let seats = Command::new("swaymsg")
        .args(["-r", "-s", swaysock, "-t", "get_seats"])
        .output()
        .expect("run swaymsg");
    let seats: Value = serde_json::from_slice(&seats.stdout).unwrap();
    seats
        .as_array()
        .unwrap()
        .iter()
        .find(|seat| seat["name"] == "user")
        .unwrap()
        .clone()
}

fn pause_inode(runtime_dir: &Path) -> Option<u64> {
    std::fs::metadata(runtime_dir.join("paused"))
        .ok()
        .map(|metadata| metadata.ino())
}

fn pointer_event(vnc: &mut UnixStream, x: u16, y: u16) {
    let mut message = vec![5u8, 0];
    message.extend_from_slice(&x.to_be_bytes());
    message.extend_from_slice(&y.to_be_bytes());
    vnc.write_all(&message).unwrap();
}

struct TempPathGuard(PathBuf);

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fake_runtime_dir(name: &str, state: Option<Value>, age: Duration) -> TempPathGuard {
    let dir = runtime_root().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sway.config"), "").unwrap();
    if let Some(state) = state {
        std::fs::write(dir.join("sellaite.json"), state.to_string()).unwrap();
    }
    std::fs::File::open(&dir)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
    TempPathGuard(dir)
}

fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

fn is_error(result: &Value) -> bool {
    result["isError"] == true
}

#[test]
fn the_user_seat_pauses_the_agent_and_the_dashboard_resumes_it() {
    let tag = format!("{:06}", std::process::id() % 1_000_000);
    let hour = Duration::from_secs(3600);
    let dead = fake_runtime_dir(
        &format!("sel.d{}", &tag[1..]),
        Some(json!({"Pid": dead_pid(), "Width": 1, "Height": 1, "WaylandDisplay": "wayland-1"})),
        Duration::ZERO,
    );
    let legacy = fake_runtime_dir(&format!("sel.l{}", &tag[1..]), None, hour);
    let starting = fake_runtime_dir(&format!("sel.s{}", &tag[1..]), None, Duration::ZERO);
    let live = fake_runtime_dir(
        &format!("sel.a{}", &tag[1..]),
        Some(json!({"Pid": std::process::id(), "Width": 1, "Height": 1, "WaylandDisplay": null})),
        hour,
    );

    let mut mcp = Mcp::spawn();
    assert!(!dead.0.exists(), "the runtime dir of a dead run was kept");
    assert!(
        !legacy.0.exists(),
        "an old runtime dir with no live sway was kept"
    );
    assert!(
        starting.0.exists(),
        "a runtime dir that is still starting was removed"
    );
    assert!(live.0.exists(), "the runtime dir of a live run was removed");
    drop(starting);
    drop(live);

    let info = mcp.call("start_desktop", json!({"width": 800, "height": 600}))["structuredContent"]
        .clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let vnc_socket = PathBuf::from(info["VncSocket"].as_str().unwrap());
    let runtime_dir = vnc_socket.parent().unwrap().to_path_buf();
    let status = mcp.call("get_desktop_status", json!({}));
    assert_eq!(
        status["structuredContent"],
        json!({
            "Id": id, "Width": 800, "Height": 600, "PauseReason": null,
            "ApprovalTargets": info["ApprovalTargets"],
            "Services": {
                "SwayRunning": true,
                "ViewerRunning": true,
                "ControllerRunning": true,
                "IdleWatcherRunning": true,
            }
        })
    );
    let dashboard = Dashboard::spawn();

    let (status, page) = dashboard.get("/");
    assert_eq!(status, 200);
    assert!(
        String::from_utf8(page)
            .unwrap()
            .contains("/novnc/core/rfb.js")
    );
    assert_eq!(dashboard.get("/novnc/core/rfb.js").0, 200);
    assert_eq!(dashboard.get("/novnc/../sellaite.json").0, 404);
    let forged = dashboard.send(&format!(
        "GET /health HTTP/1.1\r\nHost: evil.example:{}\r\nConnection: close\r\n\r\n",
        dashboard.host.rsplit(':').next().unwrap()
    ));
    assert_eq!(forged.0, 403, "a request with a foreign Host was served");

    wait_for("the user seat to go idle", || {
        dashboard.desktop(&id).filter(|d| d["UserSeatIdle"] == true)
    });
    mcp.call("click", json!({"x": 400, "y": 300}));
    mcp.call("type", json!({"text": "agent"}));
    mcp.call("key", json!({"keys": "ctrl+l"}));
    std::thread::sleep(Duration::from_millis(1500));
    let desktop = dashboard.desktop(&id).unwrap();
    assert_eq!(
        desktop["Paused"], false,
        "agent input paused the agent: {desktop}"
    );
    assert_eq!(
        desktop["UserSeatIdle"], true,
        "agent input woke the user seat"
    );

    let mut vnc = vnc_client(&vnc_socket);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        dashboard.desktop(&id).unwrap()["Paused"],
        false,
        "a VNC client that sent nothing paused the agent"
    );
    pointer_event(&mut vnc, 100, 100);
    let desktop = wait_for("the user's VNC input to pause the agent", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == true)
    });
    assert!(
        desktop["PausedReason"].as_str().unwrap().contains("(user)"),
        "{desktop}"
    );
    let status = mcp.call("get_desktop_status", json!({}));
    assert_eq!(
        status["structuredContent"]["PauseReason"],
        desktop["PausedReason"],
    );
    for (tool, arguments) in [
        ("move", json!({"x": 1, "y": 1})),
        ("click", json!({"x": 1, "y": 1})),
        ("drag", json!({"x": 1, "y": 1, "to_x": 9, "to_y": 9})),
        ("scroll", json!({"x": 1, "y": 1, "dy": 1})),
        ("launch", json!({"argv": ["true"]})),
        ("type", json!({"text": "x"})),
        ("key", json!({"keys": "Return"})),
    ] {
        let result = mcp.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert!(is_error(&result), "{tool} ran while paused: {result}");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("the user paused the agent"),
            "{result}"
        );
    }
    let shot = mcp.call("screenshot", json!({}));
    assert_eq!(shot["content"][0]["type"], "image");

    assert_eq!(
        dashboard
            .control("resumeDesktop", &id, "http://evil.example")
            .0,
        403
    );
    assert_eq!(dashboard.desktop(&id).unwrap()["Paused"], true);
    let mut x = 110;
    let mut attempt = 0;
    'queued: loop {
        attempt += 1;
        assert!(
            attempt <= ATTEMPTS,
            "a resume requested while the user seat was active never stayed queued"
        );
        wait_for("the user seat to idle", || {
            dashboard.desktop(&id).filter(|d| d["UserSeatIdle"] == true)
        });
        let before = pause_inode(&runtime_dir);
        x += 1;
        pointer_event(&mut vnc, x, 100);
        wait_for("the user seat to pause the agent", || {
            pause_inode(&runtime_dir).filter(|inode| Some(*inode) != before)
        });
        let mut last_input = Instant::now();
        assert_eq!(
            dashboard
                .control("resumeDesktop", &id, &dashboard.origin())
                .1["data"]["resumeDesktop"]["id"],
            id
        );
        let queued = Instant::now();
        loop {
            let click = queued.elapsed() > QUEUED_FOR;
            let previous_input = last_input;
            x = 100 + (x + 1) % 600;
            pointer_event(&mut vnc, x, 100);
            last_input = Instant::now();
            let result = click.then(|| {
                mcp.request(
                    "tools/call",
                    json!({"name": "click", "arguments": {"x": 1, "y": 1}}),
                )
            });
            let desktop = dashboard.desktop(&id).unwrap();
            if desktop["ResumePending"] != true {
                eprintln!(
                    "attempt {attempt}: the queued resume ran {} ms after the previous pointer event",
                    previous_input.elapsed().as_millis()
                );
                continue 'queued;
            }
            if let Some(result) = result {
                assert!(
                    is_error(&result),
                    "click ran while the user was active: {result}"
                );
                break 'queued;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let desktop = wait_for("the queued resume after the user seat goes idle", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == false)
    });
    assert_eq!(desktop["UserSeatIdle"], true, "{desktop}");
    assert_eq!(desktop["ResumePending"], false, "{desktop}");
    mcp.call("click", json!({"x": 400, "y": 300}));

    pointer_event(&mut vnc, 150, 100);
    wait_for("the first input after idle to pause again", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == true)
    });
    let result = mcp.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 1, "y": 1}}),
    );
    assert!(
        is_error(&result),
        "click ran after the next user input: {result}"
    );

    assert_eq!(
        dashboard
            .control("pauseDesktop", &id, &dashboard.origin())
            .1["data"]["pauseDesktop"]["id"],
        id
    );
    let result = mcp.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 1, "y": 1}}),
    );
    assert!(is_error(&result), "click ran after Stop: {result}");
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("dashboard"),
        "{result}"
    );
    assert_eq!(
        dashboard
            .control("resumeDesktop", &id, &dashboard.origin())
            .1["data"]["resumeDesktop"]["id"],
        id
    );
    wait_for("the agent to resume", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == false)
    });
    mcp.call("type", json!({"text": "again"}));
    drop(vnc);

    let mut connection_a = "a".repeat(32);
    let connection_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let mut tab_a = dashboard_vnc(&dashboard, &id, &connection_a);
    let mut tab_b = dashboard_vnc(&dashboard, &id, connection_b);

    let taken = takeover(&dashboard, &id, "takeOverDesktop", &connection_a);
    assert_eq!(
        taken["data"]["takeOverDesktop"]["ownsTakeover"], true,
        "{taken}"
    );
    for action in ["takeOverDesktop", "giveBackDesktop"] {
        let refused = takeover(&dashboard, &id, action, connection_b);
        assert_eq!(
            refused["data"][action]["code"], "TAKEOVER_CONFLICT",
            "{refused}"
        );
    }
    for (tool, arguments) in [
        ("screenshot", json!({})),
        ("wait_for_stable_screen", json!({})),
    ] {
        let (code, message) = mcp.error(tool, arguments);
        assert_eq!(code, "TakenOver", "{tool}: {message}");
    }
    assert_eq!(
        dashboard
            .control("resumeDesktop", &id, &dashboard.origin())
            .1["data"]["resumeDesktop"]["code"],
        "TAKEOVER_CONFLICT"
    );
    let refused = sellaite()
        .args(["desktop", "resume-desktop", "--desktop-id", &id])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(255), "{refused:?}");
    assert_eq!(
        dashboard.desktop(&id).unwrap()["TakingOver"],
        true,
        "the CLI ended the Take over"
    );
    let idle = || dashboard.desktop(&id).unwrap()["UserSeatIdle"] == true;
    wait_for("idle user seat", || idle().then_some(()));
    send_vnc(tab_b.get_mut(), &[5, 0, 0, 25, 0, 25]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(idle(), "the spectator's pointer reached a seat");
    let mut attempt = 0;
    loop {
        attempt += 1;
        assert!(
            attempt <= ATTEMPTS,
            "a Give back while the owner's input was recent never queued the resume"
        );
        if attempt > 1 {
            connection_a = format!("{attempt:a>32}");
            tab_a = dashboard_vnc(&dashboard, &id, &connection_a);
            let taken = takeover(&dashboard, &id, "takeOverDesktop", &connection_a);
            assert_eq!(
                taken["data"]["takeOverDesktop"]["ownsTakeover"], true,
                "{taken}"
            );
        }
        wait_for("idle user seat", || idle().then_some(()));
        let before = pause_inode(&runtime_dir);
        send_vnc(tab_a.get_mut(), &[5, 0, 0, 50 + attempt, 0, 50]);
        wait_for("the owner's pointer to reach the agent seat", || {
            pause_inode(&runtime_dir).filter(|inode| Some(*inode) != before)
        });
        let last_input = Instant::now();

        let returned = takeover(&dashboard, &id, "giveBackDesktop", &connection_a);
        assert_eq!(
            returned["data"]["giveBackDesktop"]["ownsTakeover"], false,
            "{returned}"
        );
        let desktop = dashboard.desktop(&id).unwrap();
        assert_eq!(desktop["TakingOver"], false, "{desktop}");
        if desktop["ResumePending"] == true {
            break;
        }
        eprintln!(
            "attempt {attempt}: Give back resumed at once, {} ms after the agent seat was seen active",
            last_input.elapsed().as_millis()
        );
    }
    wait_for("idle user seat after Give back", || idle().then_some(()));
    send_vnc(tab_b.get_mut(), &[5, 0, 0, 75, 0, 75]);
    std::thread::sleep(Duration::from_millis(100));
    assert!(idle(), "a pointer reached a seat after Give back");
    drop(tab_a);
    let result = mcp.request("tools/call", json!({"name": "screenshot", "arguments": {}}));
    assert!(
        notes_in(&result)
            .iter()
            .any(|note| note.contains("Take a screenshot"))
    );

    let taken = takeover(&dashboard, &id, "takeOverDesktop", connection_b);
    assert_eq!(
        taken["data"]["takeOverDesktop"]["ownsTakeover"], true,
        "{taken}"
    );
    drop(tab_b);
    wait_for("disconnect releases takeover", || {
        (dashboard.desktop(&id).unwrap()["TakingOver"] == false).then_some(())
    });
    let result = mcp.request("tools/call", json!({"name": "screenshot", "arguments": {}}));
    assert!(
        notes_in(&result)
            .iter()
            .any(|note| note.contains("Take a screenshot"))
    );

    mcp.call("stop_desktop", json!({}));
    assert!(
        dashboard.desktop(&id).is_none(),
        "a stopped desktop is listed"
    );
}

#[test]
fn a_client_that_binds_only_the_first_seat_gets_the_agent_and_the_take_over_input() {
    let mut mcp = Mcp::spawn();
    let info = mcp.call("start_desktop", json!({"width": 800, "height": 600}))["structuredContent"]
        .clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let runtime_dir = PathBuf::from(info["XdgRuntimeDir"].as_str().unwrap());
    let swaysock = info["Swaysock"].as_str().unwrap().to_string();
    let client =
        FirstSeatClient::connect(&runtime_dir.join(info["WaylandDisplay"].as_str().unwrap()));
    assert_eq!(client.seat().as_deref(), Some("seat0"));
    wait_for("the client's window to fill the output", || {
        let tree = Command::new("swaymsg")
            .args(["-r", "-s", &swaysock, "-t", "get_tree"])
            .output()
            .expect("run swaymsg");
        let tree: Value = serde_json::from_slice(&tree.stdout).ok()?;
        let width = view_width(&tree, first_seat::APP_ID)?;
        (width > 400).then_some(())
    });

    wait_for("the agent's click to reach the client", || {
        if client.buttons() > 0 {
            return Some(());
        }
        mcp.call("click", json!({"x": 400, "y": 300}));
        std::thread::sleep(Duration::from_millis(200));
        None
    });
    let clicks = client.buttons();
    mcp.call("type", json!({"text": "ab"}));
    wait_for("the agent's keys to reach the client", || {
        (client.keys() == 2).then_some(())
    });

    let dashboard = Dashboard::spawn();
    let owner = "c".repeat(32);
    let spectator = "d".repeat(32);
    let mut tab_owner = dashboard_vnc(&dashboard, &id, &owner);
    let mut tab_spectator = dashboard_vnc(&dashboard, &id, &spectator);
    send_vnc(tab_owner.get_mut(), &[2, 0, 0, 1, 0xff, 0xff, 0xfe, 0xc4]);
    let taken = takeover(&dashboard, &id, "takeOverDesktop", &owner);
    assert_eq!(
        taken["data"]["takeOverDesktop"]["ownsTakeover"], true,
        "{taken}"
    );
    send_vnc(tab_spectator.get_mut(), &[5, 1, 1, 144, 1, 44]);
    send_vnc(tab_spectator.get_mut(), &[5, 0, 1, 144, 1, 44]);
    for extended_mask in [1, 2] {
        send_vnc(
            tab_owner.get_mut(),
            &[5, 0x80, 1, 144, 1, 44, extended_mask],
        );
        send_vnc(tab_owner.get_mut(), &[5, 0, 1, 144, 1, 44]);
    }
    send_vnc(tab_owner.get_mut(), &[5, 1, 1, 144, 1, 44]);
    send_vnc(tab_owner.get_mut(), &[5, 0, 1, 144, 1, 44]);
    wait_for("the owner's click to reach the client", || {
        (client.buttons() == clicks + 3).then_some(())
    });
    send_vnc(tab_owner.get_mut(), &[4, 1, 0, 0, 0, 0, 0, 0x61]);
    send_vnc(tab_owner.get_mut(), &[4, 0, 0, 0, 0, 0, 0, 0x61]);
    wait_for("the owner's key to reach the client", || {
        (client.keys() == 3).then_some(())
    });

    send_vnc(tab_owner.get_mut(), &[5, 0x04, 1, 144, 1, 44]);
    send_vnc(tab_owner.get_mut(), &[5, 0, 1, 144, 1, 44]);
    wait_for("the owner's right-click after Back and Forward", || {
        client
            .events()
            .contains(&Event::Button(0x111))
            .then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    let owner_buttons = client
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Button(button) => Some(button),
            _ => None,
        })
        .skip(clicks)
        .collect::<Vec<_>>();
    assert_eq!(
        owner_buttons,
        [0x116, 0x115, 0x110, 0x111],
        "the client should receive the owner's Back, Forward, Left and Right buttons"
    );

    let returned = takeover(&dashboard, &id, "giveBackDesktop", &owner);
    assert_eq!(
        returned["data"]["giveBackDesktop"]["ownsTakeover"], false,
        "{returned}"
    );
    wait_for("the agent to resume after Give back", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == false)
    });
    mcp.call("click", json!({"x": 400, "y": 300}));
    wait_for(
        "the agent's click after Give back to reach the client",
        || (client.buttons() == clicks + owner_buttons.len() + 1).then_some(()),
    );
    drop(tab_owner);
    drop(tab_spectator);
    drop(client);
    mcp.call("stop_desktop", json!({}));
}

fn view_width(node: &Value, app_id: &str) -> Option<u64> {
    if node["app_id"] == app_id {
        return node["rect"]["width"].as_u64();
    }
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|key| node[key].as_array())
        .flatten()
        .find_map(|child| view_width(child, app_id))
}

const ATTEMPTS: u8 = 20;

const QUEUED_FOR: Duration = Duration::from_millis(1500);

const NOTE_MARKER: &str = "[sellaite] Note from the user";

fn notes_in(result: &Value) -> Vec<String> {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .filter(|text| text.starts_with(NOTE_MARKER))
        .map(|text| text.split_once('\n').unwrap().1.to_string())
        .collect()
}

fn create_note(id: &str, text: &str) -> (i32, Value) {
    let output = sellaite()
        .args(["desktop", "create-note", "--desktop-id", id, "--text", text])
        .output()
        .unwrap();
    let json = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (output.status.code().unwrap(), json)
}

#[test]
fn a_note_reaches_the_next_tool_call_of_its_desktop_once() {
    let mut first = Mcp::spawn();
    let mut second = Mcp::spawn();
    let start = |mcp: &mut Mcp| {
        mcp.call("start_desktop", json!({"width": 640, "height": 480}))["structuredContent"]["Id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (id, other) = (start(&mut first), start(&mut second));
    let initialize = first.request("initialize", json!({"protocolVersion": "2025-11-25"}));
    assert!(
        initialize["instructions"]
            .as_str()
            .unwrap()
            .contains(NOTE_MARKER)
    );
    let dashboard = Dashboard::spawn();

    let (code, desktop) = create_note(&id, "from the CLI");
    assert_eq!(code, 0);
    assert_eq!(desktop["PendingNotes"], 1, "{desktop}");
    let note_dir = tempfile::tempdir().unwrap();
    let file = note_dir.path().join("note.txt");
    std::fs::write(&file, "from a file\n").unwrap();
    assert_eq!(create_note(&id, &format!("file://{}", file.display())).0, 0);
    drop(note_dir);
    let (status, result) = dashboard.note(&id, &dashboard.origin(), "from the dashboard");
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["data"]["createNote"]["PendingNotes"], 3, "{result}");
    let (status, _) = dashboard.note(&id, "http://evil.example", "forged");
    assert_eq!(status, 403, "a note from a foreign Origin was accepted");
    let (_, result) = dashboard.note(&id, &dashboard.origin(), "  ");
    assert_eq!(
        result["data"]["createNote"]["code"], "INVALID_ARGUMENT",
        "an empty note was accepted: {result}"
    );
    let (_, result) = dashboard.note("Zz9999", &dashboard.origin(), "to nobody");
    assert_eq!(
        result["data"]["createNote"]["code"], "NO_SUCH_DESKTOP",
        "{result}"
    );
    let waiting = dashboard.desktop(&id).unwrap();
    assert!(waiting["OldestNoteSeconds"].as_u64().is_some(), "{waiting}");
    assert_eq!(create_note(&id, "").0, 252);
    assert_eq!(create_note("Zz9999", "to nobody").0, 254);
    assert_eq!(dashboard.desktop(&id).unwrap()["PendingNotes"], 3);
    assert_eq!(dashboard.desktop(&other).unwrap()["PendingNotes"], 0);

    let elsewhere = second.call("wait", json!({"milliseconds": 0}));
    assert!(
        notes_in(&elsewhere).is_empty(),
        "another desktop's agent got the note: {elsewhere}"
    );
    let result = first.call("wait", json!({"milliseconds": 0}));
    assert_eq!(result["content"][0]["text"], "waited 0 ms");
    assert_eq!(
        notes_in(&result),
        ["from the CLI", "from a file", "from the dashboard"],
        "{result}"
    );
    assert_eq!(dashboard.desktop(&id).unwrap()["PendingNotes"], 0);
    let again = first.call("wait", json!({"milliseconds": 0}));
    assert!(notes_in(&again).is_empty(), "a note arrived twice: {again}");

    assert_eq!(
        dashboard
            .control("pauseDesktop", &id, &dashboard.origin())
            .1["data"]["pauseDesktop"]["id"],
        id
    );
    assert_eq!(create_note(&id, "while paused").0, 0);
    let refused = first.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 1, "y": 1}}),
    );
    assert!(is_error(&refused), "{refused}");
    assert_eq!(notes_in(&refused), ["while paused"], "{refused}");
    assert_eq!(
        dashboard
            .control("resumeDesktop", &id, &dashboard.origin())
            .1["data"]["resumeDesktop"]["id"],
        id
    );

    assert_eq!(create_note(&id, "before a screenshot").0, 0);
    let shot = first.call("screenshot", json!({}));
    assert_eq!(shot["content"][0]["type"], "image");
    assert_eq!(notes_in(&shot), ["before a screenshot"]);

    wait_for("the agent to resume", || {
        dashboard.desktop(&id).filter(|d| d["Paused"] == false)
    });
    assert_eq!(create_note(&id, "while launching").0, 0);
    let launched = first.call("launch", json!({"argv": ["true"]}));
    assert_eq!(notes_in(&launched), ["while launching"]);
    assert!(
        launched.get("structuredContent").is_none(),
        "a client that shows structuredContent would hide the note: {launched}"
    );
    assert!(
        first
            .call("launch", json!({"argv": ["true"]}))
            .get("structuredContent")
            .is_some()
    );

    assert_eq!(create_note(&id, "at the end").0, 0);
    let stopped = first.call("stop_desktop", json!({}));
    assert_eq!(notes_in(&stopped), ["at the end"], "{stopped}");
    second.call("stop_desktop", json!({}));
}

fn create_note_from_stdin(id: &str, stdin: Stdio) -> Child {
    sellaite()
        .args(["desktop", "create-note", "--desktop-id", id])
        .args(["--text", "file:///dev/stdin"])
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn pending_notes(child: Child) -> Value {
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["PendingNotes"].clone()
}

#[test]
fn create_note_reads_file_dev_stdin_from_a_pipe_and_a_socket() {
    let mut mcp = Mcp::spawn();
    let id =
        mcp.call("start_desktop", json!({"width": 640, "height": 480}))["structuredContent"]["Id"]
            .as_str()
            .unwrap()
            .to_string();

    let mut piped = create_note_from_stdin(&id, Stdio::piped());
    piped
        .stdin
        .take()
        .unwrap()
        .write_all(b"from a pipe\n")
        .unwrap();
    assert_eq!(pending_notes(piped), 1);

    let (mut writer, reader) = UnixStream::pair().unwrap();
    writer.write_all(b"from a socket\n").unwrap();
    drop(writer);
    let socket = create_note_from_stdin(&id, Stdio::from(std::os::fd::OwnedFd::from(reader)));
    assert_eq!(pending_notes(socket), 2);

    let result = mcp.call("wait", json!({"milliseconds": 0}));
    assert_eq!(
        notes_in(&result),
        ["from a pipe", "from a socket"],
        "{result}"
    );
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn risky_input_waits_for_the_matching_dashboard_decision() {
    let fixture = tempfile::tempdir().unwrap();
    let probe = fixture.path().join("timeout");
    std::fs::write(&probe, "#!/bin/sh\ncat \"$APPROVAL_TEST_TARGET\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!(
        "{}:{}",
        fixture.path().display(),
        std::env::var("PATH").unwrap()
    );
    let target = fixture.path().join("target.json");
    let element = json!({
        "Role": "text", "Name": "Sample",
        "Bounds": {"X": 40, "Y": 40, "Width": 100, "Height": 100},
    });
    std::fs::write(&target, element.to_string()).unwrap();
    let mut mcp = Mcp::spawn_with_env([
        ("PATH", path.as_str()),
        ("APPROVAL_TEST_TARGET", target.to_str().unwrap()),
        ("SELLAITE_ATSPI_LIBRARY", "fixture"),
    ]);
    let desktop = mcp.call("start_desktop", json!({}));
    let id = desktop["structuredContent"]["Id"].as_str().unwrap();
    let swaysock = desktop["structuredContent"]["Swaysock"].as_str().unwrap();
    let vnc_socket = PathBuf::from(desktop["structuredContent"]["VncSocket"].as_str().unwrap());
    assert_eq!(
        user_seat(swaysock)["capabilities"].as_u64().unwrap() & 1,
        1,
        "the user seat has no pointer before a VNC client connects"
    );
    let mut viewer = None;
    let dashboard = Dashboard::spawn();
    let origin = dashboard.origin();
    let unresolved = mcp.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 42, "y": 50, "intent": "send"}}),
    );
    assert!(is_error(&unresolved), "{unresolved}");
    assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    mcp.call(
        "launch",
        json!({
            "argv": ["foot", "--title=Approval fixture", "sh", "-c", "printf '\\033[?25l'; exec sleep 60"],
            "wait_for_window": true,
        }),
    );
    mcp.call("wait_for_stable_screen", json!({}));
    let allowed = mcp.call(
        "click",
        json!({
            "x": 42, "y": 50, "intent": "navigate", "domain": "ALLOWED.example.invalid"
        }),
    );
    assert_eq!(allowed["content"][0]["text"], "clicked at (42, 50)");
    for (intent, decision, expected) in [
        ("send", json!({"Action": "approve"}), "clicked at (42, 50)"),
        (
            "purchase",
            json!({"Action": "edit", "X": 80, "Y": 90}),
            "clicked at (80, 90)",
        ),
        (
            "navigate",
            json!({"Action": "reject"}),
            "the user rejected the action",
        ),
    ] {
        let request = mcp.send_request(
            "tools/call",
            json!({
                "name": "click", "arguments": {"x": 42, "y": 50, "intent": intent}
            }),
        );
        let pending = wait_for("approval", || {
            let approval = dashboard.desktop(id)?["PendingApproval"].clone();
            approval.is_object().then_some(approval)
        });
        assert_eq!(pending["Tool"], "click");
        assert_eq!(pending["Target"]["Application"], "foot");
        assert_eq!(pending["Target"]["Window"], "Approval fixture");
        assert_eq!(pending["Target"]["Name"], "Sample");
        assert_eq!(pending["Bounds"], element["Bounds"]);
        if viewer.is_none() {
            let devices = |seat: Value| seat["devices"].as_array().unwrap().len();
            let before = devices(user_seat(swaysock));
            viewer = Some(vnc_client(&vnc_socket));
            wait_for("the viewer's devices on the user seat", || {
                (devices(user_seat(swaysock)) >= before + 2).then_some(())
            });
        }
        let request_id = pending["Id"].as_str().unwrap();
        assert_eq!(
            dashboard
                .decide(id, request_id, "https://foreign.invalid", &decision)
                .0,
            403
        );
        let (_, stale) = dashboard.decide(id, "0", &origin, &decision);
        assert_eq!(
            stale["data"]["decideApproval"]["code"], "APPROVAL_NOT_PENDING",
            "{stale}"
        );
        let (_, result) = dashboard.decide(id, request_id, &origin, &decision);
        assert!(
            result["data"]["decideApproval"]["requestId"].is_string(),
            "{result}"
        );
        let result = mcp.read_result(request);
        assert_eq!(result["content"][0]["text"], expected);
        assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    }
    let request = mcp.send_request(
        "tools/call",
        json!({
            "name": "type", "arguments": {"text": "private placeholder", "intent": "password"}
        }),
    );
    let pending = wait_for("password approval", || {
        let approval = dashboard.desktop(id)?["PendingApproval"].clone();
        approval.is_object().then_some(approval)
    });
    assert!(!pending.to_string().contains("private placeholder"));
    let (_, result) = dashboard.decide(
        id,
        pending["Id"].as_str().unwrap(),
        &origin,
        &json!({"Action": "edit", "Text": "edited"}),
    );
    assert!(
        result["data"]["decideApproval"]["requestId"].is_string(),
        "{result}"
    );
    assert_eq!(
        mcp.read_result(request)["content"][0]["text"],
        "typed 6 characters"
    );

    for (tool, arguments, field, new_value) in [
        (
            "click",
            json!({"x": 42, "y": 50, "intent": "send"}),
            "Name",
            json!("Different"),
        ),
        (
            "type",
            json!({"text": "fixture", "intent": "password"}),
            "Bounds",
            json!({"X": 41, "Y": 40, "Width": 100, "Height": 100}),
        ),
    ] {
        std::fs::write(&target, element.to_string()).unwrap();
        let request = mcp.send_request("tools/call", json!({"name": tool, "arguments": arguments}));
        let pending = wait_for("approval for the original target", || {
            let approval = dashboard.desktop(id)?["PendingApproval"].clone();
            approval.is_object().then_some(approval)
        });
        let mut changed = element.clone();
        changed[field] = new_value;
        std::fs::write(&target, changed.to_string()).unwrap();
        let (_, result) = dashboard.decide(
            id,
            pending["Id"].as_str().unwrap(),
            &origin,
            &json!({"Action": "approve"}),
        );
        assert!(
            result["data"]["decideApproval"]["requestId"].is_string(),
            "{result}"
        );
        let discarded = mcp.read_result(request);
        assert!(is_error(&discarded), "{discarded}");
        assert_eq!(
            discarded["content"][0]["text"],
            "input target changed during approval; take a new screenshot"
        );
        assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    }

    // Pressing Stop while an approval is pending cancels it immediately and cleans up pending files.
    std::fs::write(&target, element.to_string()).unwrap();
    let request = mcp.send_request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 42, "y": 50, "intent": "send"}}),
    );
    let pending = wait_for("approval before Stop", || {
        let approval = dashboard.desktop(id)?["PendingApproval"].clone();
        approval.is_object().then_some(approval)
    });
    let cancelled_id = pending["Id"].as_str().unwrap().to_owned();
    assert_eq!(
        dashboard.control("pauseDesktop", id, &origin).1["data"]["pauseDesktop"]["id"],
        id
    );
    let cancelled = mcp.read_result(request);
    assert!(is_error(&cancelled), "{cancelled}");
    assert_eq!(
        cancelled["content"][0]["text"],
        "approval cancelled: the user pressed Stop in the dashboard"
    );
    assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    let (_, late) = dashboard.decide(id, &cancelled_id, &origin, &json!({"Action": "approve"}));
    assert_eq!(
        late["data"]["decideApproval"]["code"], "APPROVAL_NOT_PENDING",
        "{late}"
    );
    assert_eq!(
        dashboard.control("resumeDesktop", id, &origin).1["data"]["resumeDesktop"]["id"],
        id
    );
    wait_for("the desktop to resume after approval cancellation", || {
        dashboard.desktop(id).filter(|d| d["Paused"] == false)
    });

    mcp.call("stop_desktop", json!({}));
}

#[test]
fn a_send_button_in_an_x11_window_waits_for_approval() {
    let xwayland = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("Xwayland").is_file()));
    if !xwayland {
        writeln!(
            std::io::stderr(),
            "skipped: Xwayland is not on PATH (add xwayland to the devShell)"
        )
        .unwrap();
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let probe = fixture.path().join("timeout");
    std::fs::write(&probe, "#!/bin/sh\ncat \"$APPROVAL_TEST_TARGET\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!(
        "{}:{}",
        fixture.path().display(),
        std::env::var("PATH").unwrap()
    );
    let target = fixture.path().join("target.json");
    let element = json!({
        "Role": "push button", "Name": "Send",
        "Bounds": {"X": 40, "Y": 40, "Width": 100, "Height": 100},
    });
    std::fs::write(&target, element.to_string()).unwrap();
    let mut mcp = Mcp::spawn_with_env([
        ("PATH", path.as_str()),
        ("APPROVAL_TEST_TARGET", target.to_str().unwrap()),
        ("SELLAITE_ATSPI_LIBRARY", "fixture"),
    ]);
    let desktop = mcp.call("start_desktop", json!({}));
    let id = desktop["structuredContent"]["Id"].as_str().unwrap();
    let dashboard = Dashboard::spawn();
    let origin = dashboard.origin();
    let launched = mcp.call(
        "launch",
        json!({
            "argv": ["xterm", "-T", "X11 approval fixture", "-e", "sh", "-c", "printf '\\033[?25l'; exec sleep 60"],
            "wait_for_window": true,
        }),
    );
    let window = &launched["structuredContent"]["Window"];
    assert!(window["AppId"].is_null(), "{launched}");
    assert_eq!(window["Class"], "XTerm", "{launched}");
    mcp.call("wait_for_stable_screen", json!({"quiet_ms": 1500}));
    for (arguments, decision, expected) in [
        (
            json!({"x": 42, "y": 50}),
            json!({"Action": "reject"}),
            "the user rejected the action",
        ),
        (
            json!({"x": 42, "y": 50, "intent": "send"}),
            json!({"Action": "approve"}),
            "clicked at (42, 50)",
        ),
    ] {
        let request = mcp.send_request(
            "tools/call",
            json!({"name": "click", "arguments": arguments}),
        );
        let pending = wait_for("approval of the X11 Send button", || {
            let approval = dashboard.desktop(id)?["PendingApproval"].clone();
            approval.is_object().then_some(approval)
        });
        assert_eq!(pending["Tool"], "click");
        assert_eq!(pending["Target"]["Application"], "XTerm");
        assert_eq!(pending["Target"]["Window"], "X11 approval fixture");
        assert_eq!(pending["Target"]["Name"], "Send");
        assert_eq!(pending["Bounds"], element["Bounds"]);
        let (_, result) = dashboard.decide(id, pending["Id"].as_str().unwrap(), &origin, &decision);
        assert!(
            result["data"]["decideApproval"]["requestId"].is_string(),
            "{result}"
        );
        let result = mcp.read_result(request);
        assert_eq!(result["content"][0]["text"], expected, "{result}");
        assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    }
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn pausing_during_type_stops_remaining_characters() {
    let mut mcp = Mcp::spawn();
    let info = mcp.call("start_desktop", json!({"width": 640, "height": 480}))["structuredContent"]
        .clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let runtime_dir = PathBuf::from(info["XdgRuntimeDir"].as_str().unwrap());
    let swaysock = info["Swaysock"].as_str().unwrap().to_string();

    let out_of_bounds = mcp.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 640, "y": 480}}),
    );
    assert!(is_error(&out_of_bounds), "{out_of_bounds}");
    assert_eq!(
        out_of_bounds["content"][0]["text"],
        "click (640, 480) is outside the 640x480 desktop"
    );

    let client =
        FirstSeatClient::connect(&runtime_dir.join(info["WaylandDisplay"].as_str().unwrap()));
    wait_for("the client's window to map", || {
        let tree = Command::new("swaymsg")
            .args(["-r", "-s", &swaysock, "-t", "get_tree"])
            .output()
            .expect("run swaymsg");
        let tree: Value = serde_json::from_slice(&tree.stdout).ok()?;
        let width = view_width(&tree, first_seat::APP_ID)?;
        (width > 400).then_some(())
    });
    wait_for("the agent's click to reach the client", || {
        if client.buttons() > 0 {
            return Some(());
        }
        mcp.call("click", json!({"x": 320, "y": 240}));
        std::thread::sleep(Duration::from_millis(100));
        None
    });

    let dashboard = Dashboard::spawn();
    let total = 15_000usize;
    let request = mcp.send_request(
        "tools/call",
        json!({"name": "type", "arguments": {"text": "a".repeat(total)}}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while client.keys() < 5 {
        assert!(Instant::now() < deadline, "type never started sending keys");
        std::thread::sleep(Duration::from_millis(5));
    }
    let (status, paused) = dashboard.control("pauseDesktop", &id, &dashboard.origin());
    assert_eq!(status, 200);
    assert_eq!(paused["data"]["pauseDesktop"]["id"], id);

    let result = mcp.read_result(request);
    assert!(is_error(&result), "type finished despite pause: {result}");
    let message = result["content"][0]["text"].as_str().unwrap();
    assert!(
        message.contains(
            "the user paused the agent (the user pressed Stop in the dashboard) after typing "
        ),
        "{message}"
    );
    std::thread::sleep(Duration::from_millis(100));
    let received = client.keys();
    assert!(
        received > 0 && received < total,
        "expected partial typing, got {received}/{total}"
    );
    drop(client);
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn takeover_excludes_other_dashboards_and_recovers_after_crash_or_sigterm() {
    let fixture = tempfile::tempdir().unwrap();
    let probe = fixture.path().join("timeout");
    std::fs::write(&probe, "#!/bin/sh\nexit 127\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!(
        "{}:{}",
        fixture.path().display(),
        std::env::var("PATH").unwrap()
    );
    // A dashboard of another test that starts in the same root would clear the
    // orphaned takeover before this test sees it.
    let root = new_root();
    let mut mcp = Mcp::spawn_with_env([
        ("PATH", path.as_str()),
        ("SELLAITE_ATSPI_LIBRARY", ""),
        ("SELLAITE_RUNTIME_ROOT", root.path().to_str().unwrap()),
    ]);
    let info = mcp.call("start_desktop", json!({"width": 640, "height": 480}))["structuredContent"]
        .clone();
    let id = info["Id"].as_str().unwrap().to_string();
    let runtime_dir = PathBuf::from(info["XdgRuntimeDir"].as_str().unwrap());
    mcp.call(
        "launch",
        json!({"argv": ["foot", "--app-id", "empty-atspi", "sleep", "60"], "wait_for_window": true}),
    );
    // With SELLAITE_ATSPI_LIBRARY="", AT-SPI probing must be skipped completely.
    mcp.call("click", json!({"x": 100, "y": 100}));

    let dash_a = Dashboard::spawn_in(root.path());
    let dash_b = Dashboard::spawn_in(root.path());
    wait_for("user seat idle", || {
        dash_a.desktop(&id).filter(|d| d["UserSeatIdle"] == true)
    });

    let conn_a = "1".repeat(32);
    let conn_b = "2".repeat(32);
    let _ws_a = dashboard_vnc(&dash_a, &id, &conn_a);
    let _ws_b = dashboard_vnc(&dash_b, &id, &conn_b);

    let taken = takeover(&dash_a, &id, "takeOverDesktop", &conn_a);
    assert_eq!(
        taken["data"]["takeOverDesktop"]["ownsTakeover"], true,
        "{taken}"
    );
    let blocked = takeover(&dash_b, &id, "takeOverDesktop", &conn_b);
    assert_eq!(
        blocked["data"]["takeOverDesktop"]["code"], "TAKEOVER_CONFLICT",
        "second dashboard took over: {blocked}"
    );

    // Simulate abrupt dashboard crash (SIGKILL) while owning takeover.
    drop(dash_a);
    drop(_ws_a);
    assert!(
        runtime_dir.join("takeover").exists(),
        "takeover file should remain orphaned right after SIGKILL"
    );

    // Restarting a new dashboard clears the orphaned takeover into a safe paused state.
    let mut dash_c = Dashboard::spawn_in(root.path());
    let recovered = dash_c.desktop(&id).unwrap();
    assert_eq!(recovered["TakingOver"], false, "{recovered}");
    assert_eq!(recovered["Paused"], true, "{recovered}");
    assert_eq!(
        recovered["PausedReason"], "the dashboard restarted during takeover",
        "{recovered}"
    );
    assert_eq!(
        dash_c.control("resumeDesktop", &id, &dash_c.origin()).1["data"]["resumeDesktop"]["id"],
        id
    );
    wait_for("desktop resumed after orphaned takeover recovery", || {
        dash_c.desktop(&id).filter(|d| d["Paused"] == false)
    });

    // Graceful SIGTERM shutdown releases owned takeovers cleanly.
    let conn_c = "3".repeat(32);
    let _ws_c = dashboard_vnc(&dash_c, &id, &conn_c);
    let taken_c = takeover(&dash_c, &id, "takeOverDesktop", &conn_c);
    assert_eq!(
        taken_c["data"]["takeOverDesktop"]["ownsTakeover"], true,
        "{taken_c}"
    );
    unsafe {
        libc::kill(dash_c.child.id() as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if dash_c.child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "dashboard did not exit on SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_for("graceful shutdown released takeover", || {
        (dash_b.desktop(&id).unwrap()["TakingOver"] == false).then_some(())
    });
    let shot = mcp.call("screenshot", json!({}));
    assert!(
        notes_in(&shot)
            .iter()
            .any(|note| note.contains("Take a screenshot")),
        "{shot}"
    );
    mcp.call("stop_desktop", json!({}));
}

#[test]
fn approval_times_out_and_cleans_up_pending_state() {
    let fixture = tempfile::tempdir().unwrap();
    let probe = fixture.path().join("timeout");
    std::fs::write(&probe, "#!/bin/sh\ncat \"$APPROVAL_TEST_TARGET\"\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!(
        "{}:{}",
        fixture.path().display(),
        std::env::var("PATH").unwrap()
    );
    let target = fixture.path().join("target.json");
    let element = json!({
        "Role": "push button", "Name": "Send",
        "Bounds": {"X": 40, "Y": 40, "Width": 100, "Height": 100},
    });
    std::fs::write(&target, element.to_string()).unwrap();

    let mut mcp = Mcp::spawn_with_env([
        ("PATH", path.as_str()),
        ("APPROVAL_TEST_TARGET", target.to_str().unwrap()),
        ("SELLAITE_ATSPI_LIBRARY", "fixture"),
        ("SELLAITE_APPROVAL_TIMEOUT_MS", "500"),
    ]);
    let desktop = mcp.call("start_desktop", json!({}));
    let id = desktop["structuredContent"]["Id"].as_str().unwrap();
    let runtime_dir = PathBuf::from(
        desktop["structuredContent"]["XdgRuntimeDir"]
            .as_str()
            .unwrap(),
    );
    let dashboard = Dashboard::spawn();
    mcp.call(
        "launch",
        json!({
            "argv": ["foot", "--title=Timeout fixture", "sh", "-c", "printf '\\033[?25l'; exec sleep 60"],
            "wait_for_window": true,
        }),
    );
    mcp.call("wait_for_stable_screen", json!({}));

    let timed_out = mcp.request(
        "tools/call",
        json!({"name": "click", "arguments": {"x": 42, "y": 50, "intent": "send"}}),
    );
    assert_eq!(
        error_of(&timed_out),
        ("ApprovalTimedOut".into(), "approval timed out".into())
    );
    assert!(dashboard.desktop(id).unwrap()["PendingApproval"].is_null());
    assert!(!runtime_dir.join("approval.json").exists());
    let leftover_dirs = std::fs::read_dir(&runtime_dir)
        .unwrap()
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("approval-"))
        });
    assert!(
        !leftover_dirs,
        "approval decision directory remained after timeout"
    );

    mcp.call("stop_desktop", json!({}));
}

/// An approval fixture: a desktop with one foot window, and a stand-in for the
/// AT-SPI2 lookup that prints the element for the point in `points`, or the
/// default one, and exits with the status in `status` when there is one.
struct Approvals {
    fixture: tempfile::TempDir,
    mcp: Mcp,
    dashboard: Dashboard,
    id: String,
    swaysock: String,
}

impl Approvals {
    fn start(env: &[(&str, &str)]) -> Self {
        let fixture = tempfile::tempdir().unwrap();
        let probe = fixture.path().join("timeout");
        // $4 is the probe's source, $5 the desktop Id or --check, $6 the point.
        std::fs::write(
            &probe,
            r#"#!/bin/sh
[ "$5" = --check ] && exit 0
cd "$APPROVAL_FIXTURE" || exit 1
[ -f status ] && exit "$(cat status)"
[ -n "$6" ] && [ -f "$6.json" ] && exec cat "$6.json"
exec cat target.json
"#,
        )
        .unwrap();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = format!(
            "{}:{}",
            fixture.path().display(),
            std::env::var("PATH").unwrap()
        );
        std::fs::write(fixture.path().join("target.json"), "null").unwrap();
        let mut environment = vec![
            ("PATH", path.as_str()),
            ("APPROVAL_FIXTURE", fixture.path().to_str().unwrap()),
            ("SELLAITE_ATSPI_LIBRARY", "fixture"),
        ];
        environment.extend(env);
        let mut mcp = Mcp::spawn_with_env(environment);
        let info = mcp.call("start_desktop", json!({"width": 640, "height": 480}));
        let info = &info["structuredContent"];
        assert_eq!(info["ApprovalTargets"], "Available", "{info}");
        let id = info["Id"].as_str().unwrap().to_string();
        let swaysock = info["Swaysock"].as_str().unwrap().to_string();
        // Each line that arrives on the fifo moves the cursor and prints there.
        let draw = fixture.path().join("draw");
        assert!(
            Command::new("mkfifo")
                .arg(&draw)
                .status()
                .unwrap()
                .success()
        );
        mcp.call(
            "launch",
            json!({
                "argv": [
                    "foot", "--title=Approval fixture", "sh", "-c",
                    format!("printf '\\033[?25l'; stty -echo; exec cat <> '{}'", draw.display())
                ],
                "wait_for_window": true,
            }),
        );
        mcp.call("wait_for_stable_screen", json!({}));
        Self {
            fixture,
            mcp,
            dashboard: Dashboard::spawn(),
            id,
            swaysock,
        }
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.fixture.path().join(name), content).unwrap();
    }

    fn element(&self, name: &str, element: &Value) {
        self.write(name, &element.to_string());
    }

    /// Prints a mark in the terminal at the start of each of the rows.
    fn draw_at_rows(&self, rows: impl IntoIterator<Item = u32>) {
        let marks: String = rows
            .into_iter()
            .map(|row| format!("\x1b[{row};1HCHANGED\n"))
            .collect();
        self.write("draw", &marks);
        std::thread::sleep(Duration::from_millis(500));
    }

    fn ask(&mut self, tool: &str, arguments: Value) -> (u64, Value) {
        let request = self.mcp.send_request(
            "tools/call",
            json!({"name": tool, "arguments": arguments.clone()}),
        );
        let pending = wait_for(&format!("the approval of {tool} {arguments}"), || {
            let approval = self.dashboard.desktop(&self.id)?["PendingApproval"].clone();
            approval.is_object().then_some(approval)
        });
        assert_eq!(pending["Tool"], tool);
        (request, pending)
    }

    fn decide(&self, pending: &Value, decision: &Value) -> Value {
        let id = pending["Id"].as_str().unwrap();
        let origin = self.dashboard.origin();
        let (_, result) = self.dashboard.decide(&self.id, id, &origin, decision);
        result["data"]["decideApproval"].clone()
    }

    /// The first text of the tool's result after the decision.
    fn outcome(&mut self, tool: &str, arguments: Value, action: &str) -> String {
        let (request, pending) = self.ask(tool, arguments);
        let decided = self.decide(&pending, &json!({"Action": action}));
        assert_eq!(decided["requestId"], pending["Id"], "{decided}");
        let result = self.mcp.read_result(request);
        result["content"][0]["text"].as_str().unwrap().to_string()
    }
}

fn button_at(name: &str, x: u32, y: u32) -> Value {
    json!({
        "Role": "push button", "Name": name,
        "Bounds": {"X": x, "Y": y, "Width": 100, "Height": 40},
    })
}

#[test]
fn keys_and_drags_wait_for_approval_at_the_element_they_act_on() {
    let mut test = Approvals::start(&[]);

    // Return and space press the focused button; a letter does not.
    test.element("target.json", &button_at("Send", 40, 40));
    for keys in ["Return", "space", "ctrl+Return"] {
        let (request, pending) = test.ask("key", json!({"keys": keys}));
        assert_eq!(pending["Keys"], keys, "{pending}");
        assert_eq!(pending["Target"]["Name"], "Send");
        for edit in [
            json!({"Action": "edit", "X": 1, "Y": 1}),
            json!({"Action": "edit", "Text": "a"}),
        ] {
            assert_eq!(test.decide(&pending, &edit)["code"], "INVALID_ARGUMENT");
        }
        test.decide(&pending, &json!({"Action": "reject"}));
        let (code, _) = error_of(&test.mcp.read_result(request));
        assert_eq!(code, "ApprovalRejected", "{keys}");
    }
    for keys in ["a", "Down", "ctrl+l"] {
        test.mcp.call("key", json!({"keys": keys}));
    }

    // In a text field, ctrl+Return submits and Return is a line break.
    let mut field = button_at("Message", 40, 40);
    field["Role"] = json!("text");
    test.element("target.json", &field);
    test.mcp.call("key", json!({"keys": "Return"}));
    let submitted = test.outcome("key", json!({"keys": "ctrl+Return"}), "approve");
    assert_eq!(submitted, "pressed ctrl+Return");

    // A key for a password field is not shown.
    field["Role"] = json!("password text");
    test.element("target.json", &field);
    let (request, pending) = test.ask("key", json!({"keys": "x"}));
    assert!(pending["Keys"].is_null(), "{pending}");
    test.decide(&pending, &json!({"Action": "approve"}));
    assert_eq!(
        test.mcp.read_result(request)["content"][0]["text"],
        "pressed x"
    );

    // A declared intent of a key needs an approval too.
    test.element("target.json", &button_at("OK", 40, 40));
    test.mcp.call("key", json!({"keys": "Return"}));
    let sent = test.outcome(
        "key",
        json!({"keys": "Return", "intent": "send"}),
        "approve",
    );
    assert_eq!(sent, "pressed Return");

    // A drag acts on the element under the point of the release.
    let drag = json!({"x": 50, "y": 50, "to_x": 350, "to_y": 250});
    test.mcp.call("drag", drag.clone());
    test.element("350,250.json", &button_at("Submit order", 300, 230));
    let (request, pending) = test.ask("drag", drag.clone());
    assert_eq!(pending["Target"]["Name"], "Submit order", "{pending}");
    assert_eq!(
        [
            &pending["X"],
            &pending["Y"],
            &pending["ToX"],
            &pending["ToY"]
        ],
        [50, 50, 350, 250]
    );
    test.decide(&pending, &json!({"Action": "approve"}));
    assert_eq!(
        test.mcp.read_result(request)["content"][0]["text"],
        "dragged from (50, 50) to (350, 250)"
    );
    // The element under the press point must stay the same as well.
    let (request, pending) = test.ask("drag", drag);
    test.element("target.json", &button_at("Other", 40, 40));
    test.decide(&pending, &json!({"Action": "approve"}));
    let (code, message) = error_of(&test.mcp.read_result(request));
    assert_eq!(code, "TargetChanged", "{message}");

    test.mcp.call("stop_desktop", json!({}));
}

#[test]
fn an_approval_survives_changes_away_from_its_target() {
    let mut test = Approvals::start(&[]);
    test.element("target.json", &button_at("Send", 40, 40));
    let click = json!({"x": 50, "y": 50});

    let (request, pending) = test.ask("click", click.clone());
    test.draw_at_rows([20]);
    test.decide(&pending, &json!({"Action": "approve"}));
    assert_eq!(
        test.mcp.read_result(request)["content"][0]["text"],
        "clicked at (50, 50)"
    );

    let (request, pending) = test.ask("click", click.clone());
    test.draw_at_rows(1..8);
    test.decide(&pending, &json!({"Action": "approve"}));
    let (code, message) = error_of(&test.mcp.read_result(request));
    assert_eq!(code, "TargetChanged", "{message}");
    assert!(message.contains("around the target"), "{message}");

    // The client's cancellation withdraws the request without an answer.
    let (request, pending) = test.ask("click", click);
    test.mcp
        .notify("notifications/cancelled", json!({"requestId": request}));
    wait_for("the cancelled approval to go away", || {
        test.dashboard.desktop(&test.id)?["PendingApproval"]
            .is_null()
            .then_some(())
    });
    let late = test.decide(&pending, &json!({"Action": "approve"}));
    assert_eq!(late["code"], "APPROVAL_NOT_PENDING", "{late}");
    assert_eq!(
        test.mcp.call("wait", json!({"milliseconds": 0}))["content"][0]["text"],
        "waited 0 ms"
    );

    test.mcp.call("stop_desktop", json!({}));
}

#[test]
fn a_failed_target_lookup_follows_the_configured_policy() {
    let click = json!({"x": 50, "y": 50});
    let send = json!({"x": 50, "y": 50, "intent": "send"});

    let mut test = Approvals::start(&[]);
    for status in ["1", "124"] {
        test.write("status", status);
        test.mcp.call("click", click.clone());
        let (code, _) = test.mcp.error("click", send.clone());
        assert_eq!(code, "TargetUnavailable", "status {status}");
    }
    test.write("status", "78");
    let (_, message) = test.mcp.error("click", click.clone());
    assert!(message.contains("cannot load libatspi"), "{message}");
    test.mcp.call("stop_desktop", json!({}));

    let mut test = Approvals::start(&[("SELLAITE_APPROVAL_PROBE_FAILURE", "error")]);
    test.mcp.call("click", click.clone());
    test.write("status", "124");
    let (code, message) = test.mcp.error("click", click.clone());
    assert_eq!(code, "ProbeFailed", "{message}");
    assert!(message.contains("timed out"), "{message}");
    // Input that activates nothing needs no lookup.
    test.mcp.call("key", json!({"keys": "Down"}));
    test.mcp.call("move", json!({"x": 9, "y": 9}));
    test.mcp.call("stop_desktop", json!({}));

    let mut test = Approvals::start(&[("SELLAITE_APPROVAL_PROBE_FAILURE", "approve")]);
    test.write("status", "1");
    let (request, pending) = test.ask("click", click.clone());
    assert_eq!(pending["Target"]["Application"], "foot", "{pending}");
    assert_eq!(pending["Target"]["Name"], "", "{pending}");
    assert!(pending["Bounds"].is_null(), "{pending}");
    test.decide(&pending, &json!({"Action": "approve"}));
    assert_eq!(
        test.mcp.read_result(request)["content"][0]["text"],
        "clicked at (50, 50)"
    );
    assert_eq!(
        test.outcome("click", send, "approve"),
        "clicked at (50, 50)"
    );
    // The window stands for the unknown element, so a resized window is a change.
    let (request, pending) = test.ask("click", click);
    let resized = Command::new("swaymsg")
        .args(["-s", &test.swaysock, "floating enable, resize set 300 200"])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(resized.success());
    test.decide(&pending, &json!({"Action": "approve"}));
    let (code, message) = error_of(&test.mcp.read_result(request));
    assert_eq!(code, "TargetChanged", "{message}");
    test.mcp.call("stop_desktop", json!({}));
}
