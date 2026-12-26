use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::call::Call;
use crate::chord::{Chord, Key};
use crate::error::{Code, ToolError};
use crate::geometry::Region;
use crate::idle;
use crate::input::{Button, SeatInput};
use crate::keymap;
use crate::launch::{self, WindowEvents};
use crate::runtime;
use crate::screen::Frame;

pub const AGENT_SEAT: &str = "seat0";

pub const USER_SEAT: &str = "user";

pub const MAX_WIDTH: u32 = 7680;

pub const MAX_HEIGHT: u32 = 4320;

pub const MAX_TYPE_CHARS: usize = 65_536;

const START_TIMEOUT: Duration = Duration::from_secs(20);

const STOP_TIMEOUT: Duration = Duration::from_secs(5);

const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_LAUNCH_LOG_BYTES: u64 = 16 * 1024 * 1024;

const LAUNCH_LOG_GRACE: Duration = Duration::from_millis(500);

const LAUNCH_LOG: &str = "launch.log";

const PRIVATE_HOME: &str = "home";

const INHERITED: [&str; 24] = [
    "PATH",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_ADDRESS",
    "LC_COLLATE",
    "LC_CTYPE",
    "LC_IDENTIFICATION",
    "LC_MEASUREMENT",
    "LC_MESSAGES",
    "LC_MONETARY",
    "LC_NAME",
    "LC_NUMERIC",
    "LC_PAPER",
    "LC_TELEPHONE",
    "LC_TIME",
    "LOCALE_ARCHIVE",
    "TZ",
    "TERM",
    "TERMINFO",
    "TERMINFO_DIRS",
];

const INHERITED_RESOURCES: [&str; 4] = [
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
];

// Where the user's own files and D-Bus session are.
const INHERITED_SESSION: [&str; 7] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
    "AT_SPI_BUS_ADDRESS",
];

static LAUNCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub struct Desktop {
    runtime_dir: PathBuf,
    watcher: Option<idle::Watcher>,
    viewer: Option<ManagedChild>,
    controller: Option<ManagedChild>,
    sway: ManagedChild,
    wayland_display: String,
    swaysock: PathBuf,
    width: u32,
    height: u32,
    xwayland: bool,
    input: SeatInput,
    _user_devices: SeatInput,
    launched: Vec<Child>,
    launch_log_bytes: Arc<AtomicU64>,
    _cleanup: runtime::Cleanup,
}

/// Whether a launched program shares the user's home and D-Bus session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    Shared,
    Private,
}

impl Isolation {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "shared" => Ok(Self::Shared),
            "private" => Ok(Self::Private),
            other => Err(format!(
                "unknown isolation {other:?}; use shared or private"
            )),
        }
    }

    fn environment(
        self,
        home: &Path,
        get: impl Fn(&str) -> Option<OsString>,
    ) -> Vec<(&'static str, OsString)> {
        let session: &[&'static str] = match self {
            Self::Shared => &INHERITED_SESSION,
            Self::Private => &[],
        };
        let mut environment: Vec<_> = INHERITED
            .iter()
            .chain(&INHERITED_RESOURCES)
            .chain(session)
            .filter_map(|&name| Some((name, get(name)?)))
            .collect();
        if self == Self::Private {
            environment.push(("HOME", home.into()));
            // Without an address, D-Bus clients look for a session bus at
            // well-known places or start one.
            environment.push(("DBUS_SESSION_BUS_ADDRESS", "disabled:".into()));
        }
        environment
    }
}

pub struct Launched {
    pub pid: u32,
    pub window: Option<serde_json::Value>,
    pub log: PathBuf,
}

pub struct Info {
    pub id: String,
    pub runtime_dir: PathBuf,
    pub wayland_display: String,
    pub swaysock: PathBuf,
    pub vnc_socket: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Services {
    sway_running: bool,
    viewer_running: bool,
    controller_running: bool,
    idle_watcher_running: bool,
}

// The compositor and VNC workers must stop even if desktop startup fails.
struct ManagedChild(Child);

impl ManagedChild {
    fn start(command: &mut Command, what: &str) -> Result<Self, String> {
        spawn_child(command, what).map(Self)
    }

    fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        stop_child(&mut self.0);
    }
}

fn sway_config(width: u32, height: u32, xwayland: bool) -> String {
    let mut config = format!(
        "output HEADLESS-1 resolution {width}x{height} position 0 0\n\
         default_orientation horizontal\n\
         focus_follows_mouse no\n\
         seat {AGENT_SEAT} fallback false\n\
         seat {USER_SEAT} fallback true\n"
    );
    if !xwayland {
        config.push_str("xwayland disable\n");
    }
    config
}

fn find_entry(dir: &Path, matches: impl Fn(&str) -> bool) -> Option<String> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .find(|name| matches(name))
}

fn log_tail(path: &Path) -> String {
    let log = fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

fn spawn_child(command: &mut Command, what: &str) -> Result<Child, String> {
    let parent = std::process::id() as libc::pid_t;
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    command
        .spawn()
        .map_err(|e| format!("cannot start {what}: {e}"))
}

fn stop_child(child: &mut Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn runtime_state(width: u32, height: u32, wayland_display: Option<String>) -> runtime::State {
    let pid = std::process::id();
    runtime::State {
        pid,
        start_time: launch::proc_stat(pid).map(|stat| stat.start_time),
        width,
        height,
        wayland_display,
    }
}

impl Desktop {
    pub fn start(width: u32, height: u32, xwayland: bool) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("width and height must be positive".to_string());
        }
        if width > MAX_WIDTH || height > MAX_HEIGHT {
            return Err(format!(
                "width and height must be at most {MAX_WIDTH}x{MAX_HEIGHT}"
            ));
        }
        let (cleanup, runtime_dir) = runtime::Cleanup::start()?;
        runtime::write_state(&runtime_dir, &runtime_state(width, height, None))?;
        Self::start_in(runtime_dir, width, height, xwayland, cleanup)
    }

    fn start_in(
        runtime_dir: PathBuf,
        width: u32,
        height: u32,
        xwayland: bool,
        cleanup: runtime::Cleanup,
    ) -> Result<Self, String> {
        let config = runtime_dir.join("sway.config");
        fs::write(&config, sway_config(width, height, xwayland)).map_err(|e| e.to_string())?;
        let log_path = runtime_dir.join("sway.log");
        let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
        let mut command = Command::new("sway");
        command
            .arg("--config")
            .arg(&config)
            .env("XDG_RUNTIME_DIR", &runtime_dir)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_RENDERER", "pixman")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("SWAYSOCK")
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        let mut sway = ManagedChild::start(&mut command, "sway (package: sway)")?;
        let deadline = Instant::now() + START_TIMEOUT;
        let (wayland_display, swaysock) = loop {
            if let Some(status) = sway
                .0
                .try_wait()
                .map_err(|e| format!("cannot poll sway: {e}"))?
            {
                return Err(format!(
                    "sway exited with {status}:\n{}",
                    log_tail(&log_path)
                ));
            }
            let display = find_entry(&runtime_dir, runtime::is_wayland_socket);
            let sock = find_entry(&runtime_dir, |n| {
                n.starts_with("sway-ipc.") && n.ends_with(".sock")
            });
            if let (Some(display), Some(sock)) = (display, sock) {
                break (display, runtime_dir.join(sock));
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "sway did not open its sockets within {}s:\n{}",
                    START_TIMEOUT.as_secs(),
                    log_tail(&log_path)
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let input = SeatInput::connect(
            &runtime_dir.join(&wayland_display),
            AGENT_SEAT,
            width,
            height,
        )?;
        let user_devices = SeatInput::connect(
            &runtime_dir.join(&wayland_display),
            USER_SEAT,
            width,
            height,
        )?;
        let mut desktop = Self {
            runtime_dir,
            watcher: None,
            viewer: None,
            controller: None,
            sway,
            wayland_display,
            swaysock,
            width,
            height,
            xwayland,
            input,
            _user_devices: user_devices,
            launched: Vec::new(),
            launch_log_bytes: Arc::new(AtomicU64::new(0)),
            _cleanup: cleanup,
        };
        desktop.start_services()?;
        runtime::write_state(
            &desktop.runtime_dir,
            &runtime_state(width, height, Some(desktop.wayland_display.clone())),
        )?;
        Ok(desktop)
    }

    fn start_services(&mut self) -> Result<(), String> {
        self.watcher = Some(idle::watch(
            &self.runtime_dir.join(&self.wayland_display),
            USER_SEAT,
            AGENT_SEAT,
            &self.runtime_dir,
        )?);
        self.viewer =
            Some(self.start_wayvnc(USER_SEAT, runtime::VNC_SOCKET, "wayvncctl", "wayvnc.log")?);
        self.controller = Some(self.start_wayvnc(
            AGENT_SEAT,
            runtime::CONTROL_VNC_SOCKET,
            "wayvncctl-control",
            "wayvnc-control.log",
        )?);
        Ok(())
    }

    fn start_wayvnc(
        &self,
        seat: &str,
        socket: &str,
        ctl: &str,
        log: &str,
    ) -> Result<ManagedChild, String> {
        let vnc_socket = self.runtime_dir.join(socket);
        let log_path = self.runtime_dir.join(log);
        let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
        let mut command = Command::new("wayvnc");
        command
            .args(["--unix-socket", "--seat", seat])
            .arg("--socket")
            .arg(self.runtime_dir.join(ctl))
            .arg(&vnc_socket)
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env("WAYLAND_DISPLAY", &self.wayland_display)
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log);
        let mut wayvnc = ManagedChild::start(&mut command, "wayvnc (package: wayvnc)")?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(status) = wayvnc
                .0
                .try_wait()
                .map_err(|e| format!("cannot poll wayvnc on {seat}: {e}"))?
            {
                return Err(format!(
                    "wayvnc on {seat} exited with {status}:\n{}",
                    log_tail(&log_path)
                ));
            }
            if vnc_socket.exists() {
                return Ok(wayvnc);
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "wayvnc did not open {} within {}s:\n{}",
                    vnc_socket.display(),
                    START_TIMEOUT.as_secs(),
                    log_tail(&log_path)
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn info(&self) -> Info {
        Info {
            id: runtime::id_of(&self.runtime_dir)
                .unwrap_or_default()
                .to_string(),
            runtime_dir: self.runtime_dir.clone(),
            wayland_display: self.wayland_display.clone(),
            swaysock: self.swaysock.clone(),
            vnc_socket: self.runtime_dir.join(runtime::VNC_SOCKET),
            width: self.width,
            height: self.height,
        }
    }

    pub fn services(&mut self) -> Services {
        Services {
            sway_running: self.sway.running(),
            viewer_running: self.viewer.as_mut().is_some_and(ManagedChild::running),
            controller_running: self.controller.as_mut().is_some_and(ManagedChild::running),
            idle_watcher_running: self.watcher.as_ref().is_some_and(idle::Watcher::running),
        }
    }

    pub fn paused(&self) -> Option<String> {
        runtime::paused(&self.runtime_dir)
    }

    pub fn take_notes(&self) -> Vec<String> {
        runtime::take_notes(&self.runtime_dir)
    }

    pub fn taking_over(&self) -> bool {
        runtime::taking_over(&self.runtime_dir)
    }

    pub fn move_to(&mut self, point: (u32, u32)) -> Result<(), ToolError> {
        Ok(self.input.move_to(point)?)
    }

    pub fn click(
        &mut self,
        point: (u32, u32),
        button: Button,
        count: u32,
        call: &Call,
    ) -> Result<(), ToolError> {
        let dir = &self.runtime_dir;
        self.input
            .click(point, button, count, || may_continue(dir, call))
    }

    pub fn scroll(&mut self, point: (u32, u32), notches: (i32, i32)) -> Result<(), ToolError> {
        Ok(self.input.scroll(point, notches)?)
    }

    pub fn drag(
        &mut self,
        from: (u32, u32),
        to: (u32, u32),
        button: Button,
        call: &Call,
    ) -> Result<(), ToolError> {
        let dir = &self.runtime_dir;
        self.input
            .drag(from, to, button, || may_continue(dir, call))
    }

    pub fn type_text(&mut self, text: &str, call: &Call) -> Result<(), ToolError> {
        check_text(text).map_err(ToolError::invalid)?;
        self.refuse_outside_base_in_x11(text.chars())?;
        let dir = &self.runtime_dir;
        self.input.type_text(text, |typed| {
            if let Some(reason) = runtime::paused(dir) {
                return Err(ToolError::new(
                    Code::Paused,
                    format!(
                        "the user paused the agent ({reason}) after typing {typed} characters; do not retry until the user resumes it from the sellaite dashboard"
                    ),
                ));
            }
            call.check().map_err(|error| {
                ToolError::new(
                    error.code,
                    format!("{} after typing {typed} characters", error.message),
                )
            })
        })
    }

    pub fn key(&mut self, chord: &Chord) -> Result<(), ToolError> {
        if let Key::Char(c) = chord.key {
            self.refuse_outside_base_in_x11([c].into_iter())?;
        }
        Ok(self.input.key(chord)?)
    }

    fn refuse_outside_base_in_x11(
        &self,
        chars: impl Iterator<Item = char>,
    ) -> Result<(), ToolError> {
        let base = keymap::base();
        let mut outside = String::new();
        for c in chars.filter(|c| !base.contains(c)) {
            if !outside.contains(c) {
                outside.push(c);
            }
        }
        if outside.is_empty() || !launch::focuses_x11(&self.swaysock, AGENT_SEAT)? {
            return Ok(());
        }
        Err(ToolError::invalid(format!(
            "the focused window is an X11 window, which receives only printable ASCII, Return, \
             Tab, BackSpace and Escape from type and key; {outside:?} cannot be sent to it"
        )))
    }

    fn private_home(&self) -> Result<PathBuf, String> {
        let home = self.runtime_dir.join(PRIVATE_HOME);
        match fs::DirBuilder::new().mode(0o700).create(&home) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                Err(format!("cannot create {}: {e}", home.display()))
            }
            _ => Ok(home),
        }
    }

    pub fn launch(
        &mut self,
        argv: &[String],
        isolation: Isolation,
        wait: Option<Duration>,
        call: &mut Call,
    ) -> Result<Launched, ToolError> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| "argv must name a program".to_string())?;
        let home = match isolation {
            Isolation::Shared => PathBuf::new(),
            Isolation::Private => self.private_home()?,
        };
        self.launched
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let mut events = WindowEvents::subscribe(&self.swaysock)?;
        let log_path = self.runtime_dir.join(LAUNCH_LOG);
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| format!("cannot open {}: {e}", log_path.display()))?;
        let (log_reader, log_writer) =
            std::io::pipe().map_err(|e| format!("cannot create launch log pipe: {e}"))?;
        let log_stderr = log_writer
            .try_clone()
            .map_err(|e| format!("cannot duplicate launch log pipe: {e}"))?;
        let log_pump = spawn_capped_log_pump(
            log_reader,
            log,
            self.launch_log_bytes.clone(),
            MAX_LAUNCH_LOG_BYTES,
        );
        let id = runtime::id_of(&self.runtime_dir)
            .unwrap_or_default()
            .to_string();
        let launch_token = format!(
            "{id}-{}-{}",
            std::process::id(),
            LAUNCH_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let display = if self.xwayland {
            launch::xwayland_display(self.sway.0.id())
        } else {
            None
        };
        let child = {
            let mut command = Command::new(program);
            command
                .args(args)
                .env_clear()
                .envs(isolation.environment(&home, |name| std::env::var_os(name)))
                .env("XDG_RUNTIME_DIR", &self.runtime_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display)
                .env("SWAYSOCK", &self.swaysock)
                .env(launch::MARKER, id)
                .env(launch::LAUNCH_MARKER, &launch_token)
                .stdin(Stdio::null())
                .stdout(Stdio::from(log_writer))
                .stderr(Stdio::from(log_stderr));
            if let Some(display) = &display {
                command.env("DISPLAY", display);
            }
            unsafe {
                command.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            spawn_child(&mut command, program)?
        };
        let pid = child.id();
        self.launched.push(child);
        let child = self.launched.last_mut().unwrap();
        let target = launch::LaunchTarget {
            pid,
            token: launch_token,
        };
        let mut remapper =
            display.map(|display| launch::Remapper::new(display, self.swaysock.clone()));
        let window = match wait {
            Some(timeout) => {
                let deadline = Instant::now() + timeout;
                let mut exited = None;
                loop {
                    call.check()?;
                    call.report("waiting for a window", timeout);
                    if let Some(remapper) = &mut remapper {
                        remapper.poll(&target);
                    }
                    if let Some(window) = events.new_window_of(&target, deadline)? {
                        break Some(window);
                    }
                    if exited.is_none()
                        && let Ok(Some(status)) = child.try_wait()
                    {
                        exited = Some(status);
                    }
                    if let Some(status) = exited
                        && !launch::launch_running(&target)
                    {
                        wait_for_log(&log_pump, deadline, call)?;
                        return Err(exited_early(program, pid, status, &log_path));
                    }
                    if Instant::now() >= deadline {
                        if let Some(status) = exited
                            && !launch::launch_running(&target)
                        {
                            return Err(exited_early(program, pid, status, &log_path));
                        }
                        return Err(ToolError::new(
                            Code::TimedOut,
                            format!(
                                "{program} (pid {pid}) is running but mapped no window within {} ms; its output is in {}; stop_desktop stops it",
                                timeout.as_millis(),
                                log_path.display()
                            ),
                        ));
                    }
                }
            }
            None => {
                if let Some(mut remapper) = remapper {
                    std::thread::spawn(move || {
                        let deadline = Instant::now() + Duration::from_secs(60);
                        while Instant::now() < deadline && launch::launch_running(&target) {
                            remapper.poll(&target);
                            if !matches!(events.new_window_of(&target, deadline), Ok(None)) {
                                break;
                            }
                        }
                    });
                }
                None
            }
        };
        Ok(Launched {
            pid,
            window,
            log: log_path,
        })
    }

    fn stop_launched(&mut self) {
        let Some(id) = runtime::id_of(&self.runtime_dir).map(str::to_string) else {
            return;
        };
        launch::signal(&launch::marked(&id), libc::SIGTERM);
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            self.launched
                .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
            let left = launch::marked(&id);
            if left.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                launch::signal(&left, libc::SIGKILL);
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        for child in &mut self.launched {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.launched.clear();
    }

    fn grim(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        run_command_with_timeout(
            Command::new("grim")
                .args(args)
                .arg("-")
                .env("XDG_RUNTIME_DIR", &self.runtime_dir)
                .env("WAYLAND_DISPLAY", &self.wayland_display),
            "grim",
            "grim",
            SCREENSHOT_TIMEOUT,
        )
    }

    pub fn screenshot(&self) -> Result<Vec<u8>, String> {
        // Dense screens encode much faster at level 1 than at grim's default 6.
        self.grim(&["-t", "png", "-l", "1"])
    }

    /// The raw pixels of the desktop or of one region of it.
    pub fn capture(&self, region: Option<Region>) -> Result<Frame, String> {
        let bytes = match region {
            None => self.grim(&["-t", "ppm"]),
            Some(r) => {
                let geometry = format!("{},{} {}x{}", r.x, r.y, r.width, r.height);
                self.grim(&["-t", "ppm", "-g", &geometry])
            }
        }?;
        Frame::from_ppm(&bytes)
    }
}

/// Fails when the user paused the agent or the client cancelled the call.
fn may_continue(runtime_dir: &Path, call: &Call) -> Result<(), ToolError> {
    match runtime::paused(runtime_dir) {
        Some(reason) => Err(ToolError::paused(&reason)),
        None => call.check(),
    }
}

/// Whether `type` can send the text to a Wayland or an X11 window.
pub fn check_text(text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_TYPE_CHARS {
        return Err(format!("text must be at most {MAX_TYPE_CHARS} characters"));
    }
    check_control("text", text)
}

pub fn check_control(what: &str, text: &str) -> Result<(), String> {
    let untypable = keymap::untypable(text);
    if untypable.is_empty() {
        return Ok(());
    }
    let untypable: String = untypable.into_iter().collect();
    Err(format!(
        "{what} has the control characters {untypable:?}, which no key types; the only control \
         characters are \\n (Return), \\t (Tab), \\u0008 (BackSpace) and \\u001b (Escape)"
    ))
}

fn exited_early(program: &str, pid: u32, status: ExitStatus, log: &Path) -> ToolError {
    format!(
        "{program} (pid {pid}) exited with {status} before a window mapped; its output is in {}",
        log.display()
    )
    .into()
}

fn run_command_with_timeout(
    command: &mut Command,
    what: &str,
    package: &str,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn_child(command, &format!("{what} (package: {package})"))?;
    let mut stdout_pipe = child.stdout.take().unwrap();
    let mut stderr_pipe = child.stderr.take().unwrap();
    std::thread::scope(|scope| {
        let stdout_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout_pipe.read_to_end(&mut buf);
            buf
        });
        let stderr_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr_pipe.read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!("{what} timed out after {}s", timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("cannot wait for {what}: {e}"));
                }
            }
        };
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        if !status.success() {
            return Err(format!(
                "{what} failed with {status}: {}",
                String::from_utf8_lossy(&stderr)
            ));
        }
        Ok(stdout)
    })
}

fn spawn_capped_log_pump(
    mut reader: std::io::PipeReader,
    mut log: fs::File,
    total_bytes: Arc<AtomicU64>,
    max_bytes: u64,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0_u8; 8192];
        let mut noted_truncation = false;
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            let prev = total_bytes.fetch_add(n as u64, Ordering::Relaxed);
            if prev < max_bytes {
                let allowed = (max_bytes - prev).min(n as u64) as usize;
                let _ = log.write_all(&buf[..allowed]);
                if allowed < n && !noted_truncation {
                    let _ = log.write_all(
                        b"\n[sellaite: launch.log reached limit; discarding further output]\n",
                    );
                    noted_truncation = true;
                }
            } else if !noted_truncation {
                let _ = log.write_all(
                    b"\n[sellaite: launch.log reached limit; discarding further output]\n",
                );
                noted_truncation = true;
            }
        }
    })
}

/// Gives the pump time to write the output of a program that exited. A process
/// that outlives the program can keep the pipe open, so the wait is bounded.
fn wait_for_log(
    pump: &std::thread::JoinHandle<()>,
    deadline: Instant,
    call: &Call,
) -> Result<(), ToolError> {
    let deadline = deadline.min(Instant::now() + LAUNCH_LOG_GRACE);
    while !pump.is_finished() && Instant::now() < deadline {
        call.check()?;
        std::thread::sleep(Duration::from_millis(5));
    }
    call.check()
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.stop_launched();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_log_pump_caps_output_without_breaking_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("launch.log");
        let log = fs::File::create(&log_path).unwrap();
        let (reader, mut writer) = std::io::pipe().unwrap();
        let total = Arc::new(AtomicU64::new(0));
        let pump = spawn_capped_log_pump(reader, log, total, 64);

        // Write far more than 64 bytes; writer must never get BrokenPipe.
        writer.write_all(&[b'x'; 1024]).unwrap();
        drop(writer);
        pump.join().unwrap();

        let content = fs::read_to_string(&log_path).unwrap();
        assert!(content.starts_with(&"x".repeat(64)), "{content}");
        assert!(content.contains("launch.log reached limit"), "{content}");
        assert!(content.len() < 200, "unexpected size: {}", content.len());
    }

    #[test]
    fn the_wait_for_the_launch_log_is_bounded_and_cancellable() {
        let dir = tempfile::tempdir().unwrap();
        let log = fs::File::create(dir.path().join("launch.log")).unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        let pump = spawn_capped_log_pump(reader, log, Arc::default(), 64);
        let far = Instant::now() + Duration::from_secs(60);
        let started = Instant::now();

        // The open writer stands for a process that outlives the program.
        assert_eq!(wait_for_log(&pump, far, &Call::default()), Ok(()));
        assert!(started.elapsed() >= LAUNCH_LOG_GRACE);
        assert_eq!(wait_for_log(&pump, started, &Call::default()), Ok(()));
        let cancelled = Call::new(Arc::new(true.into()), None);
        let error = wait_for_log(&pump, far, &cancelled).unwrap_err();
        assert_eq!(error.code, Code::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(10));

        drop(writer);
        pump.join().unwrap();
    }

    #[test]
    fn managed_child_reaps_the_worker_on_drop() {
        let mut worker = ManagedChild::start(Command::new("sleep").arg("60"), "sleep").unwrap();
        assert!(worker.running());
        let pid = worker.0.id() as libc::pid_t;
        drop(worker);
        assert_eq!(
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    #[test]
    fn a_private_launch_leaves_out_the_users_home_and_session_bus() {
        let home = Path::new("/run/desktop/home");
        let environment = |isolation: Isolation| {
            isolation.environment(home, |name| Some(format!("user-{name}").into()))
        };
        let shared = environment(Isolation::Shared);
        for name in INHERITED_SESSION {
            assert!(shared.contains(&(name, format!("user-{name}").into())));
        }
        let private = environment(Isolation::Private);
        assert!(private.contains(&("PATH", "user-PATH".into())));
        assert!(private.contains(&("FONTCONFIG_FILE", "user-FONTCONFIG_FILE".into())));
        let session: Vec<_> = private
            .into_iter()
            .filter(|(name, _)| INHERITED_SESSION.contains(name))
            .collect();
        assert_eq!(
            session,
            [
                ("HOME", home.into()),
                ("DBUS_SESSION_BUS_ADDRESS", "disabled:".into())
            ]
        );
    }

    #[test]
    fn text_with_untypable_control_characters_is_refused() {
        assert_eq!(check_text("a\n\t\u{8}\u{1b}\u{e9}"), Ok(()));
        let error = check_text("a\r\nb\u{7f}").unwrap_err();
        assert!(error.contains(r#""\r\u{7f}""#), "{error}");
        assert!(check_text(&"a".repeat(MAX_TYPE_CHARS + 1)).is_err());
    }

    #[test]
    fn sway_config_disables_xwayland_only_when_requested() {
        let defaults = "output HEADLESS-1 resolution 640x480 position 0 0\n\
                        default_orientation horizontal\n\
                        focus_follows_mouse no\n\
                        seat seat0 fallback false\n\
                        seat user fallback true\n";
        assert_eq!(sway_config(640, 480, true), defaults);
        assert_eq!(
            sway_config(640, 480, false),
            format!("{defaults}xwayland disable\n")
        );
    }

    #[test]
    fn start_rejects_zero_and_oversized_dimensions_before_runtime_setup() {
        for (width, height) in [
            (0, 720),
            (1280, 0),
            (MAX_WIDTH + 1, 720),
            (1280, MAX_HEIGHT + 1),
            (u32::MAX, u32::MAX),
        ] {
            assert!(Desktop::start(width, height, false).is_err());
        }
    }
}
