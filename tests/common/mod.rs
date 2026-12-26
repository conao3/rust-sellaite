#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// A runtime root that no other desktop uses.
pub fn new_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("slt.")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .unwrap()
}

/// The runtime root of this test process, so its desktops are apart from the
/// user's and those of the other test processes.
pub fn runtime_root() -> &'static Path {
    ROOT.get_or_init(|| {
        let root = new_root().keep();
        assert_eq!(unsafe { libc::atexit(remove_runtime_root) }, 0);
        root
    })
}

extern "C" fn remove_runtime_root() {
    let Some(root) = ROOT.get() else { return };
    // The desktops of killed servers are removed by their cleanup processes.
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::remove_dir(root).is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(root);
}

pub fn sellaite() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sellaite"));
    command.env("SELLAITE_RUNTIME_ROOT", runtime_root());
    command
}

pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    pub notifications: Vec<Value>,
}

impl Mcp {
    pub fn spawn() -> Self {
        Self::spawn_with_env([])
    }

    pub fn spawn_with_env<'a>(env: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self::start(
            sellaite()
                .env("SELLAITE_ALLOWED_DOMAINS", "allowed.example.invalid")
                .envs(env),
        )
    }

    pub fn start(command: &mut Command) -> Self {
        let mut child = command
            .args(["mcp", "serve"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start sellaite");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            notifications: Vec::new(),
        };
        let init = mcp.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "sellaite-test", "version": "0"}
            }),
        );
        assert_eq!(init["serverInfo"]["name"], "sellaite");
        mcp.notify("notifications/initialized", json!({}));
        mcp
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        writeln!(self.stdin, "{message}").unwrap();
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params);
        self.read_result(id)
    }

    pub fn send_request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
        id
    }

    pub fn read_result(&mut self, id: u64) -> Value {
        let response = loop {
            let message = self.read_message();
            if message["method"].is_null() {
                break message;
            }
            self.notifications.push(message);
        };
        assert_eq!(response["id"], id);
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    }

    pub fn read_message(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("a JSON-RPC message")
    }

    /// The code and the text of the error that a tool returns.
    pub fn error(&mut self, tool: &str, arguments: Value) -> (String, String) {
        let result = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        error_of(&result)
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_ne!(result["isError"], true, "{tool} failed: {result}");
        result
    }

    pub fn signal_and_wait(&mut self, signal: libc::c_int) -> std::process::ExitStatus {
        assert_eq!(
            unsafe { libc::kill(self.child.id() as libc::pid_t, signal) },
            0
        );
        wait_for("the MCP server to exit", || self.child.try_wait().unwrap())
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn error_of(result: &Value) -> (String, String) {
    assert_eq!(result["isError"], true, "the tool succeeded: {result}");
    let text = result["content"][0]["text"].as_str().unwrap().to_string();
    assert_eq!(result["structuredContent"]["Message"], text, "{result}");
    let code = result["structuredContent"]["Code"].as_str().unwrap();
    (code.to_string(), text)
}

pub fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}
