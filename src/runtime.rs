use std::ffi::CString;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::launch;

const PREFIX: &str = "sel.";

const STATE_FILE: &str = "sellaite.json";

const PAUSED_FILE: &str = "paused";

pub const RESUME_PENDING_REASON: &str = "waiting for your seat to be idle for 1 second";

const USER_IDLE_FILE: &str = "user-idle";

const AGENT_SEAT_ACTIVE_FILE: &str = "agent-seat-active";

pub const TAKEOVER_REASON: &str = "the user took over the desktop";

pub const ORPHANED_TAKEOVER_REASON: &str = "the dashboard restarted during takeover";

const TAKEOVER_FILE: &str = "takeover";

const NOTES_DIR: &str = "notes";

pub const MAX_NOTE_CHARS: usize = 2000;

pub const VNC_SOCKET: &str = "vnc.sock";

pub const CONTROL_VNC_SOCKET: &str = "vnc-control.sock";

const STARTING_GRACE: Duration = Duration::from_secs(60);

const REAP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Cleanup(Child);

impl Cleanup {
    pub fn start() -> Result<(Self, PathBuf), String> {
        let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        command
            .args(["mcp", "reap-desktop"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start desktop cleanup: {e}"))?;
        let stdout = child.stdout.take().unwrap();
        let cleanup = Self(child);
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .map_err(|e| format!("cannot read desktop runtime directory: {e}"))?;
        let dir = PathBuf::from(line.trim_end_matches('\n'));
        if dir.parent() != Some(temp_root().as_path()) || !id_of(&dir).is_some_and(is_id) {
            return Err("desktop cleanup did not provide a runtime directory".into());
        }
        Ok((cleanup, dir))
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

pub fn reap_desktop() -> Result<(), String> {
    let dir = make_dir()?;
    let lock = fs::File::open(&dir).and_then(|lock| {
        lock.lock()?;
        Ok(lock)
    });
    let _lock = lock
        .inspect_err(|_| {
            let _ = fs::remove_dir(&dir);
        })
        .map_err(|e| format!("cannot lock {}: {e}", dir.display()))?;
    let watch = (|| {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{}", dir.display())?;
        stdout.flush()?;
        drop(stdout);
        io::copy(&mut io::stdin().lock(), &mut io::sink())?;
        Ok::<(), io::Error>(())
    })();
    reap_dir(&dir)?;
    match watch {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct State {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub wayland_display: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
struct TakeoverOwner {
    pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    start_time: Option<u64>,
    connection: String,
}

pub fn temp_root() -> PathBuf {
    let tmp = Path::new("/tmp");
    if tmp.is_dir() {
        tmp.to_path_buf()
    } else {
        std::env::temp_dir()
    }
}

pub fn make_dir() -> Result<PathBuf, String> {
    let template = temp_root().join(format!("{PREFIX}XXXXXX"));
    let template = CString::new(template.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let raw = template.into_raw();
    let made = unsafe { libc::mkdtemp(raw) };
    let path = unsafe { CString::from_raw(raw) };
    if made.is_null() {
        return Err(format!("mkdtemp: {}", std::io::Error::last_os_error()));
    }
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path.as_bytes())))
}

pub fn id_of(dir: &Path) -> Option<&str> {
    dir.file_name()?.to_str()?.strip_prefix(PREFIX)
}

pub fn is_id(id: &str) -> bool {
    id.len() == 6 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn write_atomically(path: &Path, contents: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".tmp.")
        .tempfile_in(parent)
        .map_err(|e| format!("cannot create temporary file in {}: {e}", parent.display()))?;
    tmp.write_all(contents)
        .map_err(|e| format!("cannot write {}: {e}", tmp.path().display()))?;
    tmp.persist(path)
        .map(|_| ())
        .map_err(|e| format!("cannot write {}: {}", path.display(), e.error))
}

pub fn write_state(dir: &Path, state: &State) -> Result<(), String> {
    let json = serde_json::to_vec(state).map_err(|e| e.to_string())?;
    write_atomically(&dir.join(STATE_FILE), &json)
}

pub fn read_state(dir: &Path) -> Option<State> {
    serde_json::from_slice(&fs::read(dir.join(STATE_FILE)).ok()?).ok()
}

fn lock_pause(dir: &Path) -> Result<fs::File, String> {
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("pause.lock"))
        .map_err(|e| format!("cannot open pause lock: {e}"))?;
    lock.lock()
        .map_err(|e| format!("cannot lock pause state: {e}"))?;
    Ok(lock)
}

pub fn pause(dir: &Path, reason: &str) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    write_pause(dir, reason)
}

fn write_pause(dir: &Path, reason: &str) -> Result<(), String> {
    write_atomically(&dir.join(PAUSED_FILE), reason.as_bytes())
}

pub fn resume(dir: &Path) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    request_resume(dir)
}

fn request_resume(dir: &Path) -> Result<(), String> {
    if user_idle(dir) {
        clear_pause(dir)
    } else {
        write_pause(dir, RESUME_PENDING_REASON)
    }
}

fn clear_pause(dir: &Path) -> Result<(), String> {
    match fs::remove_file(dir.join(PAUSED_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("cannot resume: {e}")),
        _ => Ok(()),
    }
}

pub fn taking_over(dir: &Path) -> bool {
    dir.join(TAKEOVER_FILE).exists()
}

fn takeover_owner_alive(path: &Path) -> bool {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<TakeoverOwner>(&bytes).ok())
        .is_some_and(|owner| process_alive(owner.pid, owner.start_time))
}

fn clear_orphaned_takeover_locked(dir: &Path) -> Result<bool, String> {
    let path = dir.join(TAKEOVER_FILE);
    if !path.exists() || takeover_owner_alive(&path) {
        return Ok(false);
    }
    write_pause(dir, ORPHANED_TAKEOVER_REASON)?;
    match fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(format!("cannot clear orphaned takeover: {e}"));
        }
        _ => {}
    }
    Ok(true)
}

pub fn clear_orphaned_takeover(dir: &Path) -> Result<bool, String> {
    if !dir.join(TAKEOVER_FILE).exists() {
        return Ok(false);
    }
    let _lock = lock_pause(dir)?;
    clear_orphaned_takeover_locked(dir)
}

pub fn clear_orphaned_takeovers() {
    for dir in owned_dirs() {
        if is_live(&dir)
            && let Err(error) = clear_orphaned_takeover(&dir)
        {
            eprintln!("sellaite: {error}");
        }
    }
}

#[cfg(test)]
pub fn take_over(dir: &Path) -> Result<(), String> {
    take_over_by(dir, std::process::id(), "local")
}

pub fn take_over_by(dir: &Path, pid: u32, connection: &str) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    let _ = clear_orphaned_takeover_locked(dir)?;
    let takeover_path = dir.join(TAKEOVER_FILE);
    if takeover_path.exists() {
        return Err("another connection already controls this desktop".into());
    }
    let owner = TakeoverOwner {
        pid,
        start_time: launch::proc_stat(pid).map(|stat| stat.start_time),
        connection: connection.to_owned(),
    };
    let json = serde_json::to_vec(&owner).map_err(|e| e.to_string())?;
    write_atomically(&takeover_path, &json).map_err(|e| format!("cannot take over: {e}"))?;
    let seat_path = dir.join(AGENT_SEAT_ACTIVE_FILE);
    if seat_path.exists() {
        let _ = fs::write(&seat_path, b"1");
        mark_user_active(dir, TAKEOVER_REASON)?;
    }
    Ok(())
}

pub fn set_agent_seat_active(dir: &Path, active: bool) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    let path = dir.join(AGENT_SEAT_ACTIVE_FILE);
    let result = if active {
        let used_by_user = taking_over(dir);
        let write_res = fs::write(&path, if used_by_user { b"1".as_slice() } else { b"" });
        if write_res.is_ok() && used_by_user {
            mark_user_active(dir, TAKEOVER_REASON)?;
        }
        write_res
    } else {
        fs::remove_file(&path)
    };
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("cannot record the agent seat's activity: {e}"))
        }
        _ => Ok(()),
    }
}

pub fn agent_seat_used_by_user(dir: &Path) -> bool {
    fs::read(dir.join(AGENT_SEAT_ACTIVE_FILE)).is_ok_and(|bytes| bytes == b"1")
}

pub fn give_back(dir: &Path) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    let takeover_path = dir.join(TAKEOVER_FILE);
    if !takeover_path.exists() {
        return Err("cannot give back: desktop is not taken over".into());
    }
    write_pause(dir, RESUME_PENDING_REASON)?;
    fs::remove_file(&takeover_path).map_err(|e| format!("cannot give back: {e}"))?;
    add_note(
        dir,
        "The user changed the screen. Take a screenshot before acting.",
    )?;
    request_resume(dir)
}

pub fn paused(dir: &Path) -> Option<String> {
    if taking_over(dir) {
        return Some("the user has taken over the desktop".into());
    }
    fs::read_to_string(dir.join(PAUSED_FILE)).ok()
}

pub fn user_idled(dir: &Path) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    fs::write(dir.join(USER_IDLE_FILE), b"").map_err(|e| format!("cannot mark seat idle: {e}"))?;
    if paused(dir).as_deref() == Some(RESUME_PENDING_REASON) {
        clear_pause(dir)?;
    }
    Ok(())
}

pub fn user_resumed(dir: &Path, reason: &str) -> Result<(), String> {
    let _lock = lock_pause(dir)?;
    mark_user_active(dir, reason)
}

fn mark_user_active(dir: &Path, reason: &str) -> Result<(), String> {
    let result = write_pause(dir, reason);
    match fs::remove_file(dir.join(USER_IDLE_FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("cannot mark seat active: {e}"))
        }
        _ => result,
    }
}

pub fn user_idle(dir: &Path) -> bool {
    dir.join(USER_IDLE_FILE).exists()
}

pub fn check_note(text: &str) -> Result<&str, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("the note is empty".into());
    }
    let chars = text.chars().count();
    if chars > MAX_NOTE_CHARS {
        return Err(format!(
            "the note has {chars} characters; at most {MAX_NOTE_CHARS} are allowed"
        ));
    }
    Ok(text)
}

fn note_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.join(NOTES_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

pub fn add_note(dir: &Path, text: &str) -> Result<usize, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let text = check_note(text)?;
    let notes = dir.join(NOTES_DIR);
    match fs::create_dir(&notes) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(format!("cannot create {}: {e}", notes.display()));
        }
        _ => {}
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = format!(
        "{nanos:020}-{:010}-{:010}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    let tmp = notes.join(format!(".{name}.tmp"));
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, notes.join(&name)).map_err(|e| format!("cannot add the note: {e}"))?;
    Ok(pending_notes(dir))
}

pub fn pending_notes(dir: &Path) -> usize {
    note_names(dir).len()
}

pub fn take_notes(dir: &Path) -> Vec<String> {
    let notes = dir.join(NOTES_DIR);
    note_names(dir)
        .into_iter()
        .filter_map(|name| {
            let path = notes.join(&name);
            match fs::read_to_string(&path) {
                Ok(text) => {
                    fs::remove_file(&path).ok()?;
                    Some(text)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => {
                    let bad = notes.join(format!(".bad-{name}"));
                    eprintln!(
                        "sellaite: quarantining unreadable note {}: {error}",
                        path.display()
                    );
                    if let Err(rename_err) = fs::rename(&path, &bad) {
                        eprintln!(
                            "sellaite: cannot quarantine {}: {rename_err}",
                            path.display()
                        );
                    }
                    None
                }
            }
        })
        .collect()
}

pub fn live_dir(id: &str) -> Option<PathBuf> {
    if !is_id(id) {
        return None;
    }
    let dir = temp_root().join(format!("{PREFIX}{id}"));
    (is_owned_dir(&dir) && live_state(&dir).is_some()).then_some(dir)
}

fn process_alive(pid: u32, start_time: Option<u64>) -> bool {
    process_alive_for_uid(pid, start_time, unsafe { libc::getuid() })
}

fn process_alive_for_uid(pid: u32, start_time: Option<u64>, uid: u32) -> bool {
    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw_pid <= 0 || unsafe { libc::kill(raw_pid, 0) } != 0 {
        return false;
    }
    if !fs::symlink_metadata(format!("/proc/{pid}")).is_ok_and(|m| m.uid() == uid) {
        return false;
    }
    let Some(stat) = launch::proc_stat(pid) else {
        return false;
    };
    stat.state != 'Z'
        && stat.state != 'X'
        && start_time.is_none_or(|expected| stat.start_time == expected)
}

fn wayland_socket_alive(dir: &Path) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name();
            name.to_str().is_some_and(is_wayland_socket)
                && UnixStream::connect(entry.path()).is_ok()
        })
}

pub fn is_wayland_socket(name: &str) -> bool {
    name.strip_prefix("wayland-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_owned_dir(path: &Path) -> bool {
    let uid = unsafe { libc::getuid() };
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && m.uid() == uid)
}

/// Identifies the entries of a directory: adding, removing or renaming an
/// entry changes the directory's ctime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirStamp {
    dev: u64,
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
}

impl DirStamp {
    fn read(dir: &Path) -> Option<Self> {
        let metadata = fs::metadata(dir).ok()?;
        Some(Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            ctime: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        })
    }

    /// Whether every change after `now` gives the directory another stamp.
    /// A change within the filesystem's timestamp granularity may keep it.
    fn is_settled(&self, now: SystemTime) -> bool {
        let granularity = if self.ctime_nsec == 0 {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(100)
        };
        let (Ok(secs), Ok(nanos)) = (u64::try_from(self.ctime), u32::try_from(self.ctime_nsec))
        else {
            return false;
        };
        now.duration_since(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
            .is_ok_and(|age| age > granularity)
    }
}

/// The desktop directories in `root`, listed again only after an entry of
/// `root` changes, because a temporary directory can hold many other entries.
struct DirCache {
    listed: Option<(DirStamp, Vec<PathBuf>)>,
}

impl DirCache {
    const fn new() -> Self {
        Self { listed: None }
    }

    fn cached(&self, stamp: Option<DirStamp>) -> Option<&[PathBuf]> {
        let (listed, dirs) = self.listed.as_ref()?;
        (Some(*listed) == stamp).then_some(dirs.as_slice())
    }

    fn list(&mut self, root: &Path) -> Vec<PathBuf> {
        let now = SystemTime::now();
        let stamp = DirStamp::read(root);
        if let Some(dirs) = self.cached(stamp) {
            return dirs.to_vec();
        }
        let entries = fs::read_dir(root);
        let mut complete = entries.is_ok();
        let dirs: Vec<PathBuf> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                complete &= entry.is_ok();
                entry.ok()
            })
            .filter(|entry| id_of(Path::new(&entry.file_name())).is_some_and(is_id))
            .map(|entry| entry.path())
            .collect();
        self.listed = stamp
            .filter(|stamp| complete && stamp.is_settled(now))
            .map(|stamp| (stamp, dirs.clone()));
        dirs
    }
}

fn owned_dirs() -> Vec<PathBuf> {
    static CACHE: Mutex<DirCache> = Mutex::new(DirCache::new());
    let mut dirs = CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .list(&temp_root());
    dirs.retain(|dir| is_owned_dir(dir));
    dirs
}

pub fn is_live(dir: &Path) -> bool {
    match read_state(dir) {
        Some(state) => process_alive(state.pid, state.start_time),
        None => {
            let young = fs::symlink_metadata(dir)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_none_or(|age| age < STARTING_GRACE);
            young || wayland_socket_alive(dir)
        }
    }
}

pub fn remove_stale() -> Vec<PathBuf> {
    owned_dirs()
        .into_iter()
        .filter(|dir| !is_live(dir))
        .filter(|dir| {
            let Some(_lock) = lock_stale_dir(dir) else {
                return false;
            };
            dir.is_dir() && !is_live(dir) && reap_dir(dir).is_ok()
        })
        .collect()
}

fn lock_stale_dir(dir: &Path) -> Option<fs::File> {
    let lock = fs::File::open(dir).ok()?;
    let deadline = Instant::now() + REAP_TIMEOUT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Some(lock),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
}

fn reap_dir(dir: &Path) -> Result<(), String> {
    let id = id_of(dir).ok_or_else(|| format!("invalid runtime directory {}", dir.display()))?;
    let deadline = Instant::now() + REAP_TIMEOUT;
    let mut empty = false;
    loop {
        let left = launch::marked(id);
        if left.is_empty() && empty {
            break;
        }
        empty = left.is_empty();
        if !empty && Instant::now() >= deadline {
            return Err(format!(
                "marked processes remain for desktop {id}: {left:?}"
            ));
        }
        if !empty {
            launch::signal(&left, libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {e}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn live_state(dir: &Path) -> Option<State> {
    read_state(dir).filter(|state| {
        state.wayland_display.is_some() && process_alive(state.pid, state.start_time)
    })
}

pub fn live_desktops() -> Vec<(String, PathBuf, State)> {
    let mut desktops: Vec<_> = owned_dirs()
        .into_iter()
        .filter_map(|dir| {
            let state = live_state(&dir)?;
            Some((id_of(&dir)?.to_string(), dir, state))
        })
        .collect();
    desktops.sort_by(|a, b| a.0.cmp(&b.0));
    desktops
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_the_mkdtemp_suffix() {
        assert!(is_id("Ab12Cd"));
        assert!(!is_id("../etc"));
        assert!(!is_id("Ab12C"));
        assert_eq!(id_of(Path::new("/tmp/sel.Ab12Cd")), Some("Ab12Cd"));
        assert_eq!(id_of(Path::new("/tmp/other")), None);
    }

    #[test]
    fn a_directory_stamp_settles_after_the_timestamp_granularity() {
        let stamp = |ctime_nsec| DirStamp {
            dev: 1,
            ino: 2,
            ctime: 1000,
            ctime_nsec,
        };
        let at = |millis| SystemTime::UNIX_EPOCH + Duration::from_millis(millis);
        let fine = stamp(500_000_000);
        assert!(!fine.is_settled(at(1_000_400)));
        assert!(!fine.is_settled(at(1_000_500)));
        assert!(!fine.is_settled(at(1_000_600)));
        assert!(fine.is_settled(at(1_000_601)));
        let whole_seconds = stamp(0);
        assert!(!whole_seconds.is_settled(at(1_002_000)));
        assert!(whole_seconds.is_settled(at(1_002_001)));
    }

    #[test]
    fn desktop_directories_are_listed_again_only_after_an_entry_changes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let mut cache = DirCache::new();
        fs::create_dir(root.join("sel.Ab12Cd")).unwrap();
        fs::create_dir(root.join("other")).unwrap();
        assert_eq!(cache.list(root), [root.join("sel.Ab12Cd")]);

        let deadline = Instant::now() + Duration::from_secs(10);
        while cache.listed.is_none() {
            assert!(Instant::now() < deadline, "the listing is never cached");
            std::thread::sleep(Duration::from_millis(20));
            cache.list(root);
        }
        cache.listed.as_mut().unwrap().1.push("cached".into());
        fs::write(root.join("sel.Ab12Cd/paused"), "").unwrap();
        assert_eq!(
            cache.list(root),
            [root.join("sel.Ab12Cd"), PathBuf::from("cached")]
        );

        for id in ["Ef34Gh", "Ij56Kl", "Mn78Op"] {
            let dir = root.join(format!("{PREFIX}{id}"));
            fs::create_dir(&dir).unwrap();
            let listed = cache.list(root);
            assert!(listed.contains(&dir));
            assert!(!listed.contains(&PathBuf::from("cached")));
            fs::remove_dir(&dir).unwrap();
            assert_eq!(cache.list(root), [root.join("sel.Ab12Cd")]);
        }
    }

    #[test]
    fn live_desktops_follow_their_directory_and_state() {
        let dir = make_dir().unwrap();
        let id = id_of(&dir).unwrap().to_owned();
        let listed = || live_desktops().iter().any(|(i, _, _)| *i == id);
        let state = |wayland_display| State {
            pid: std::process::id(),
            start_time: None,
            width: 640,
            height: 480,
            wayland_display,
        };
        assert!(owned_dirs().contains(&dir));
        assert!(!listed());
        assert_eq!(live_dir(&id), None);

        write_state(&dir, &state(None)).unwrap();
        assert!(!listed());
        assert_eq!(live_dir(&id), None);

        write_state(&dir, &state(Some("wayland-0".into()))).unwrap();
        assert!(listed());
        assert_eq!(live_dir(&id), Some(dir.clone()));
        assert_eq!(live_dir(&format!("../tmp/sel.{id}")), None);
        assert_eq!(live_dir(&format!("{id}/")), None);
        assert_eq!(live_dir(""), None);

        fs::remove_dir_all(&dir).unwrap();
        assert!(!owned_dirs().contains(&dir));
        assert_eq!(live_dir(&id), None);
    }

    #[test]
    fn pause_and_resume_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert_eq!(paused(dir), None);
        pause(dir, "the user pressed stop").unwrap();
        resume(dir).unwrap();
        assert_eq!(paused(dir).as_deref(), Some(RESUME_PENDING_REASON));
        pause(dir, "the user pressed stop").unwrap();
        user_idled(dir).unwrap();
        assert_eq!(paused(dir).as_deref(), Some("the user pressed stop"));
        resume(dir).unwrap();
        resume(dir).unwrap();
        assert_eq!(paused(dir), None);
    }

    #[test]
    fn notes_are_taken_once_in_order() {
        let dir = make_dir().unwrap();
        assert_eq!(take_notes(&dir), Vec::<String>::new());
        assert_eq!(add_note(&dir, "  first\n").unwrap(), 1);
        assert_eq!(add_note(&dir, "second").unwrap(), 2);
        fs::write(dir.join(NOTES_DIR).join(".half-written.tmp"), "partial").unwrap();
        assert_eq!(pending_notes(&dir), 2);
        assert_eq!(take_notes(&dir), ["first", "second"]);
        assert_eq!(take_notes(&dir), Vec::<String>::new());
        assert_eq!(pending_notes(&dir), 0);
        assert!(add_note(&dir, " \n ").is_err());
        assert!(add_note(&dir, &"x".repeat(MAX_NOTE_CHARS + 1)).is_err());
        assert!(add_note(&dir, &"\u{3042}".repeat(MAX_NOTE_CHARS)).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stale_detection_rejects_foreign_uid_and_mismatched_start_time() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let uid = unsafe { libc::getuid() };
        if fs::symlink_metadata("/proc/1").is_ok_and(|m| m.uid() != uid) {
            write_state(
                dir,
                &State {
                    pid: 1,
                    start_time: None,
                    width: 640,
                    height: 480,
                    wayland_display: Some("wayland-0".into()),
                },
            )
            .unwrap();
            assert!(!is_live(dir));
        }

        let pid = std::process::id();
        let actual_start = launch::proc_stat(pid).unwrap().start_time;
        assert!(process_alive_for_uid(pid, Some(actual_start), uid));
        assert!(!process_alive_for_uid(
            pid,
            Some(actual_start),
            uid.wrapping_add(1)
        ));
        write_state(
            dir,
            &State {
                pid,
                start_time: Some(actual_start),
                width: 640,
                height: 480,
                wayland_display: Some("wayland-0".into()),
            },
        )
        .unwrap();
        assert!(is_live(dir));

        write_state(
            dir,
            &State {
                pid,
                start_time: Some(actual_start.wrapping_add(1)),
                width: 640,
                height: 480,
                wayland_display: Some("wayland-0".into()),
            },
        )
        .unwrap();
        assert!(!is_live(dir));
    }

    #[test]
    fn orphaned_takeover_downgrades_to_paused_and_live_owner_blocks_second_takeover() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        user_idled(dir).unwrap();

        let pid = std::process::id();
        let actual_start = launch::proc_stat(pid).unwrap().start_time;
        let dead_owner = serde_json::to_vec(&TakeoverOwner {
            pid,
            start_time: Some(actual_start.wrapping_add(1)),
            connection: "dead".into(),
        })
        .unwrap();
        fs::write(dir.join(TAKEOVER_FILE), dead_owner).unwrap();
        assert!(taking_over(dir));
        assert!(clear_orphaned_takeover(dir).unwrap());
        assert!(!taking_over(dir));
        assert_eq!(paused(dir).as_deref(), Some(ORPHANED_TAKEOVER_REASON));
        resume(dir).unwrap();
        assert_eq!(paused(dir), None);

        take_over_by(dir, pid, "conn-a").unwrap();
        assert!(!clear_orphaned_takeover(dir).unwrap());
        assert!(take_over_by(dir, pid, "conn-b").is_err());
        give_back(dir).unwrap();
        assert!(!taking_over(dir));
        assert!(give_back(dir).is_err());
    }

    #[test]
    fn corrupted_notes_are_quarantined() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        add_note(dir, "valid note").unwrap();
        fs::write(dir.join(NOTES_DIR).join("0000-corrupt"), [0xff, 0xfe]).unwrap();
        assert_eq!(pending_notes(dir), 2);
        assert_eq!(take_notes(dir), ["valid note"]);
        assert_eq!(pending_notes(dir), 0);
        assert!(dir.join(NOTES_DIR).join(".bad-0000-corrupt").exists());
    }
}
