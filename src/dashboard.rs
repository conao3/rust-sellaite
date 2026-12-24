use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use async_graphql_axum::GraphQLResponse;
use axum::extract::{
    DefaultBodyLimit, Path as RoutePath, Query, Request, State, WebSocketUpgrade, ws::Message,
};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{TcpListener, UnixStream};
use tokio::sync::{Mutex, Notify};

use crate::diagnostics::debug;
use crate::{graphql, runtime};

const INDEX: &str = include_str!("dashboard.html");
const APP_CSS: &str = include_str!("dashboard.css");
const APP_JS: &str = include_str!("dashboard.js");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
const LOGIN_HEADER: &str = "Tailscale-User-Login";

struct Site {
    host: String,
    origin: String,
}

#[derive(Default)]
pub(crate) struct Control {
    connections: HashMap<String, (String, Arc<Notify>, bool)>,
    owners: HashMap<String, String>,
}

impl Control {
    pub(crate) fn owns(&self, id: &str, connection: &str) -> bool {
        self.owners.get(id).is_some_and(|owner| owner == connection)
    }

    pub(crate) fn take(&mut self, id: &str, dir: &Path, connection: &str) -> Result<(), String> {
        if !self
            .connections
            .get(connection)
            .is_some_and(|(desktop, _, retired)| desktop == id && !retired)
        {
            return Err("no live VNC connection for this desktop".into());
        }
        if self.owners.contains_key(id) {
            return Err("another connection already controls this desktop".into());
        }
        runtime::take_over_by(dir, std::process::id(), connection)?;
        self.owners.insert(id.to_owned(), connection.to_owned());
        Ok(())
    }

    pub(crate) fn release(&mut self, id: &str, dir: &Path, connection: &str) -> Result<(), String> {
        if !self.owns(id, connection) {
            return Err("this connection does not control the desktop".into());
        }
        runtime::give_back(dir)?;
        self.owners.remove(id);
        if let Some((_, close, retired)) = self.connections.get_mut(connection) {
            *retired = true;
            close.notify_one();
        }
        Ok(())
    }

    pub(crate) fn release_all(&mut self) {
        let owned: Vec<String> = self.owners.keys().cloned().collect();
        for id in owned {
            if let Some(dir) = runtime::live_dir(&id)
                && let Err(error) = runtime::give_back(&dir)
            {
                eprintln!("sellaite: {error}");
            }
            self.owners.remove(&id);
        }
        for (_, close, retired) in self.connections.values_mut() {
            *retired = true;
            close.notify_one();
        }
    }
}

pub(crate) type SharedControl = Arc<Mutex<Control>>;

struct Config {
    schema: graphql::DashboardSchema,
    control: SharedControl,
    novnc_dir: PathBuf,
    sites: Vec<Site>,
    allowed_logins: Option<Vec<String>>,
    token: Option<String>,
    cookie_name: String,
}

impl Config {
    fn authorize(
        &self,
        host: Option<&str>,
        origin: Option<&str>,
        login: Option<&str>,
        needs_origin: bool,
    ) -> Result<&Site, &'static str> {
        let site = self
            .sites
            .iter()
            .find(|s| Some(s.host.as_str()) == host)
            .ok_or("unexpected Host header")?;
        if let Some(logins) = &self.allowed_logins
            && !login.is_some_and(|l| logins.iter().any(|a| a == l))
        {
            return Err("the request has no allowed Tailscale identity");
        }
        if needs_origin && origin != Some(site.origin.as_str()) {
            return Err("cross-origin request");
        }
        Ok(site)
    }
}

pub fn parse_origin(text: &str) -> Result<String, String> {
    let trimmed = text.strip_suffix('/').unwrap_or(text);
    let invalid =
        || format!("{trimmed} is not an HTTPS origin (a scheme and a host with an optional port)");
    let rest = if trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"))
    {
        &trimmed[8..]
    } else {
        return Err(format!("{trimmed} does not start with https://"));
    };
    if rest.is_empty() || rest.contains(['@', '/', '?', '#']) {
        return Err(invalid());
    }
    let authority = rest
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| invalid())?;
    let host = authority.host();
    if host.is_empty() || host.trim_matches(['[', ']']).is_empty() {
        return Err(invalid());
    }
    let after_host = rest.strip_prefix(host).ok_or_else(invalid)?;
    let lower_host = host.to_ascii_lowercase();
    if after_host.is_empty() {
        return Ok(format!("https://{lower_host}"));
    }
    let port_str = after_host.strip_prefix(':').ok_or_else(invalid)?;
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let port: u16 = port_str.parse().map_err(|_| invalid())?;
    if port == 0 {
        return Err(invalid());
    }
    if port == 443 {
        Ok(format!("https://{lower_host}"))
    } else {
        Ok(format!("https://{lower_host}:{port}"))
    }
}

pub enum Token {
    PerStart,
    File(PathBuf),
    None,
}

fn matches_token(token: &str, value: &str) -> bool {
    bool::from(token.as_bytes().ct_eq(value.as_bytes()))
}

static SHUTDOWN_PIPE_WRITE: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_shutdown_signal(_: libc::c_int) {
    let fd = SHUTDOWN_PIPE_WRITE.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = [1_u8];
        unsafe {
            let _ = libc::write(fd, byte.as_ptr().cast(), 1);
        }
    }
}

struct ShutdownSignal {
    read_fd: tokio::io::unix::AsyncFd<OwnedFd>,
    _write_fd: OwnedFd,
}

impl ShutdownSignal {
    fn install() -> io::Result<Self> {
        let mut fds = [0_i32; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let read_owned = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_owned = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        SHUTDOWN_PIPE_WRITE.store(write_owned.as_raw_fd(), Ordering::SeqCst);
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle_shutdown_signal as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            for sig in [libc::SIGTERM, libc::SIGINT] {
                if libc::sigaction(sig, &action, std::ptr::null_mut()) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok(Self {
            read_fd: unsafe { tokio::io::unix::AsyncFd::register(read_owned) }?,
            _write_fd: write_owned,
        })
    }

    async fn wait(&self) {
        let mut buf = [0_u8; 16];
        loop {
            let Ok(mut guard) = self.read_fd.readable().await else {
                return;
            };
            let n =
                unsafe { libc::read(self.read_fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::WouldBlock {
                guard.clear_ready();
            } else if err.kind() != io::ErrorKind::Interrupted {
                return;
            }
        }
    }
}

impl Drop for ShutdownSignal {
    fn drop(&mut self) {
        SHUTDOWN_PIPE_WRITE.store(-1, Ordering::SeqCst);
    }
}

#[tokio::main]
pub async fn serve(
    address: SocketAddr,
    novnc_dir: &Path,
    public_origins: &[String],
    allowed_logins: Option<Vec<String>>,
    token: Token,
) -> Result<(), String> {
    let novnc_hint = "install noVNC (Ubuntu package: novnc) and point --novnc-dir or SELLAITE_NOVNC_DIR at the directory containing core/rfb.js";
    let novnc_dir = novnc_dir.canonicalize().map_err(|e| {
        format!(
            "cannot open the noVNC directory {}: {e}; {novnc_hint}",
            novnc_dir.display()
        )
    })?;
    if !novnc_dir.join("core/rfb.js").is_file() {
        return Err(format!(
            "{} has no core/rfb.js; {novnc_hint}",
            novnc_dir.display()
        ));
    }
    runtime::clear_orphaned_takeovers();
    let shutdown =
        ShutdownSignal::install().map_err(|e| format!("cannot install signal handlers: {e}"))?;
    let listener = TcpListener::bind(address)
        .await
        .map_err(|e| format!("cannot listen on {address}: {e}"))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    let port = local.port();
    let mut allowed_hosts = vec![
        format!("localhost:{port}"),
        format!("127.0.0.1:{port}"),
        format!("[::1]:{port}"),
    ];
    let local_host = local.to_string();
    if !allowed_hosts.contains(&local_host) {
        allowed_hosts.push(local_host);
    }
    let token = match token {
        Token::File(path) => Some(
            persistent_token(&path)
                .map_err(|e| format!("cannot use dashboard token file {}: {e}", path.display()))?,
        ),
        Token::PerStart => {
            Some(generate_token().map_err(|e| format!("cannot generate a dashboard token: {e}"))?)
        }
        Token::None => None,
    };
    let query = token
        .as_ref()
        .map_or(String::new(), |token| format!("?token={token}"));
    let url = format!("http://{local}/{query}");
    let mut sites: Vec<Site> = allowed_hosts
        .into_iter()
        .map(|host| Site {
            origin: format!("http://{host}"),
            host,
        })
        .collect();
    sites.extend(public_origins.iter().map(|origin| {
        Site {
            host: origin
                .split_once("://")
                .map_or(origin.as_str(), |(_, a)| a)
                .to_string(),
            origin: origin.clone(),
        }
    }));
    let public_urls: Vec<String> = public_origins
        .iter()
        .map(|o| format!("{o}/{query}"))
        .collect();
    println!("{}", json!({"Url": url, "PublicUrls": public_urls}));
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let control = SharedControl::default();
    let config = Arc::new(Config {
        schema: graphql::schema_with_control(control.clone()),
        control,
        novnc_dir,
        sites,
        allowed_logins,
        token,
        cookie_name: format!("sellaite-{port}"),
    });
    let shutdown_control = config.control.clone();
    let app = Router::new()
        .route("/", get(|| async { Html(INDEX) }))
        .route(
            "/app.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], APP_CSS) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    APP_JS,
                )
            }),
        )
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/api/graphql", post(execute_graphql))
        .route("/api/desktops/{id}/vnc", get(vnc))
        .route("/novnc/{*path}", get(serve_file))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(DefaultBodyLimit::max(128 * 1024))
        .layer(middleware::from_fn_with_state(
            config.clone(),
            authorize_request,
        ))
        .with_state(config);
    let result = axum::serve(listener, app)
        .with_graceful_shutdown({
            let control = shutdown_control.clone();
            async move {
                shutdown.wait().await;
                control.lock().await.release_all();
            }
        })
        .await
        .map_err(|e| e.to_string());
    shutdown_control.lock().await.release_all();
    result
}

fn generate_token() -> io::Result<String> {
    let mut secret = [0u8; 32];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    Ok(URL_SAFE_NO_PAD.encode(secret))
}

fn persistent_token(path: &Path) -> io::Result<String> {
    match read_token(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        result => return result,
    }
    let token = generate_token()?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // Publish the complete token without replacing a concurrent starter's token.
    let mut file = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o600))
        .tempfile_in(parent)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    writeln!(file, "{token}")?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(path) {
        Ok(_) => Ok(token),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => read_token(path),
        Err(e) => Err(e.error),
    }
}

fn read_token(path: &Path) -> io::Result<String> {
    read_token_for_uid(path, unsafe { libc::getuid() })
}

fn read_token_for_uid(path: &Path, uid: u32) -> io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != uid || metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected a regular file owned by the current user with no group or other permissions (chmod 600)",
        ));
    }
    // A 32-byte base64url token is 43 characters, with an optional newline.
    let mut text = String::new();
    file.take(45).read_to_string(&mut text)?;
    let token = text.strip_suffix('\n').unwrap_or(&text);
    if !matches!(URL_SAFE_NO_PAD.decode(token), Ok(bytes) if bytes.len() == 32) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a 32-byte base64url token",
        ));
    }
    Ok(token.to_owned())
}

async fn authorize_request(
    State(config): State<Arc<Config>>,
    request: Request,
    next: Next,
) -> Response {
    // The query can hold the token, so it stays out of the diagnostics.
    let (method, path) = (request.method().clone(), request.uri().path().to_owned());
    let mut response = dashboard_response(&config, request, next).await;
    debug(|| format!("{method} {path:?}: {}", response.status().as_u16()));
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::CONTENT_SECURITY_POLICY, CSP),
        (header::X_FRAME_OPTIONS, "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn query_value<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

/// Where the startup URL leads: to the desktop it names, without the token.
fn signed_in_page(query: &str) -> String {
    match query_value(query, "desktop").filter(|id| runtime::is_id(id)) {
        Some(id) => format!("/?desktop={id}"),
        None => "/".to_owned(),
    }
}

async fn dashboard_response(config: &Config, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let value = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let host = value("host").map(str::to_ascii_lowercase);
    let origin = value("origin").map(str::to_ascii_lowercase);
    let needs_origin = matches!(request.uri().path(), "/api/graphql")
        || request.uri().path().starts_with("/api/desktops/");
    let site = match config.authorize(
        host.as_deref(),
        origin.as_deref(),
        value(LOGIN_HEADER),
        needs_origin,
    ) {
        Ok(site) => site,
        Err(message) => return (StatusCode::FORBIDDEN, message).into_response(),
    };
    let Some(token) = &config.token else {
        return next.run(request).await;
    };
    let secure = site.origin.starts_with("https://");
    let cookie_name = if secure {
        format!("__Host-{}", config.cookie_name)
    } else {
        config.cookie_name.clone()
    };
    let query = request.uri().query().unwrap_or_default();
    if request.method() == Method::GET
        && request.uri().path() == "/"
        && query_value(query, "token").is_some_and(|value| matches_token(token, value))
    {
        let attributes = if secure { "; Secure" } else { "" };
        let cookie = format!("{cookie_name}={token}; Path=/; HttpOnly; SameSite=Lax{attributes}");
        let mut response = Redirect::to(&signed_in_page(query)).into_response();
        response
            .headers_mut()
            .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
        return response;
    }
    let authenticated = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == cookie_name && matches_token(token, value));
    if !authenticated {
        return (StatusCode::FORBIDDEN, "open the dashboard's startup URL").into_response();
    }
    next.run(request).await
}

async fn execute_graphql(
    State(config): State<Arc<Config>>,
    headers: axum::http::HeaderMap,
    Json(request): Json<async_graphql::Request>,
) -> GraphQLResponse {
    let connection = headers
        .get("x-sellaite-connection")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    config
        .schema
        .execute(request.data(graphql::Connection(connection.to_owned())))
        .await
        .into()
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("js") => "text/javascript; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

async fn serve_file(
    State(config): State<Arc<Config>>,
    RoutePath(path): RoutePath<String>,
) -> Result<impl IntoResponse, StatusCode> {
    if path
        .split('/')
        .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains('\\'))
    {
        return Err(StatusCode::NOT_FOUND);
    }
    let novnc_dir = config.novnc_dir.clone();
    let (mime, bytes) = tokio::task::spawn_blocking(move || {
        let full = novnc_dir.join(path).canonicalize().ok()?;
        if !full.starts_with(&novnc_dir) || !full.is_file() {
            return None;
        }
        let bytes = std::fs::read(&full).ok()?;
        Some((content_type(&full), bytes))
    })
    .await
    .ok()
    .flatten()
    .ok_or(StatusCode::NOT_FOUND)?;
    Ok(([(header::CONTENT_TYPE, mime)], bytes))
}

#[derive(serde::Deserialize)]
struct VncQuery {
    connection: String,
}

async fn vnc(
    State(config): State<Arc<Config>>,
    RoutePath(id): RoutePath<String>,
    Query(VncQuery { connection }): Query<VncQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    if connection.len() != 32 || !connection.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let dir = runtime::live_dir(&id).ok_or(StatusCode::NOT_FOUND)?;
    let vnc = UnixStream::connect(dir.join(runtime::VNC_SOCKET))
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    Ok(upgrade.protocols(["binary"]).max_message_size(1 << 20).on_upgrade(move |mut browser| async move {
        let close = Arc::new(Notify::new());
        {
            let mut control = config.control.lock().await;
            let std::collections::hash_map::Entry::Vacant(entry) =
                control.connections.entry(connection.clone())
            else {
                return;
            };
            entry.insert((id.clone(), close.clone(), false));
        }
        let (mut incoming, mut outgoing) = vnc.into_split();
        let mut buffer = vec![0; 64 * 1024];
        let mut pending = Vec::new();
        let mut handshake = 0;
        let mut encodings = Vec::new();
        let mut extended_mouse_buttons = false;
        let mut controller: Option<(OwnedWriteHalf, tokio::task::JoinHandle<()>)> = None;
        'proxy: loop {
            tokio::select! {
                _ = close.notified() => break,
                frame = browser.recv() => {
                    match frame {
                        Some(Ok(Message::Binary(data))) => {
                            pending.extend_from_slice(&data);
                            let mut remaining = pending.as_slice();
                            while !remaining.is_empty() {
                                let (size, input) = match client_message(remaining, handshake, extended_mouse_buttons) {
                                    Ok(Some(message)) => message,
                                    Ok(None) => break,
                                    Err(()) => break 'proxy,
                                };
                                if remaining.len() < size { break; }
                                let (retired, owns) = {
                                    let control = config.control.lock().await;
                                    let retired = control
                                        .connections
                                        .get(&connection)
                                        .is_none_or(|(_, _, retired)| *retired);
                                    (retired, !retired && control.owns(&id, &connection))
                                };
                                if retired {
                                    break 'proxy;
                                }
                                let message = &remaining[..size];
                                if handshake == 3 && message[0] == 2 {
                                    encodings = message.to_vec();
                                    let negotiated = has_extended_mouse_buttons(&encodings);
                                    if let Some((writer, _)) = controller.as_mut() {
                                        let forward = async {
                                            writer.write_all(message).await?;
                                            if negotiated && !extended_mouse_buttons {
                                                let request_one_pixel = [3, 0, 0, 0, 0, 0, 0, 1, 0, 1];
                                                writer.write_all(&request_one_pixel).await?;
                                            }
                                            Ok::<(), io::Error>(())
                                        };
                                        if !matches!(
                                            tokio::time::timeout(Duration::from_secs(2), forward).await,
                                            Ok(Ok(()))
                                        ) {
                                            break 'proxy;
                                        }
                                    }
                                    extended_mouse_buttons = negotiated;
                                }
                                let target = if !input {
                                    Some(&mut outgoing)
                                } else if owns {
                                    if controller.is_none() {
                                        match control_vnc(&dir, &encodings).await {
                                            Ok(connected) => controller = Some(connected),
                                            Err(error) => {
                                                eprintln!("sellaite: cannot open the control VNC connection: {error}");
                                                break 'proxy;
                                            }
                                        }
                                    }
                                    controller.as_mut().map(|(writer, _)| writer)
                                } else {
                                    None
                                };
                                if let Some(target) = target
                                    && !matches!(tokio::time::timeout(Duration::from_secs(2), target.write_all(message)).await, Ok(Ok(())))
                                {
                                    break 'proxy;
                                }
                                handshake = (handshake + 1).min(3);
                                remaining = &remaining[size..];
                            }
                            let consumed = pending.len() - remaining.len();
                            pending.drain(..consumed);
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
                result = incoming.read(&mut buffer) => {
                    let Ok(size) = result else { break };
                    if size == 0 || !matches!(tokio::time::timeout(Duration::from_secs(2), browser.send(Message::Binary(buffer[..size].to_vec().into()))).await, Ok(Ok(()))) {
                        break;
                    }
                }
            }
        }
        drop(outgoing);
        drop(incoming);
        if let Some((writer, drain)) = controller {
            drop(writer);
            drain.abort();
        }
        let mut control = config.control.lock().await;
        if control.owns(&id, &connection)
            && let Err(error) = control.release(&id, &dir, &connection)
        {
            eprintln!("{error}");
        }
        control.connections.remove(&connection);
    }))
}

async fn control_vnc(
    dir: &Path,
    encodings: &[u8],
) -> io::Result<(OwnedWriteHalf, tokio::task::JoinHandle<()>)> {
    let handshake = async {
        let mut vnc = UnixStream::connect(dir.join(runtime::CONTROL_VNC_SOCKET)).await?;
        let mut version = [0u8; 12];
        vnc.read_exact(&mut version).await?;
        vnc.write_all(b"RFB 003.008\n").await?;
        let mut count = [0u8; 1];
        vnc.read_exact(&mut count).await?;
        let mut types = vec![0u8; usize::from(count[0])];
        vnc.read_exact(&mut types).await?;
        if !types.contains(&1) {
            return Err(io::Error::other("wayvnc offers no security type None"));
        }
        vnc.write_all(&[1]).await?;
        let mut result = [0u8; 4];
        vnc.read_exact(&mut result).await?;
        if result != [0; 4] {
            return Err(io::Error::other("wayvnc refused the security handshake"));
        }
        vnc.write_all(&[1]).await?;
        let mut init = [0u8; 24];
        vnc.read_exact(&mut init).await?;
        let name = u32::from_be_bytes(init[20..24].try_into().unwrap());
        if name > 1 << 16 {
            return Err(io::Error::other("wayvnc sent an oversized desktop name"));
        }
        let mut name = vec![0u8; name as usize];
        vnc.read_exact(&mut name).await?;
        if !encodings.is_empty() {
            vnc.write_all(encodings).await?;
            if has_extended_mouse_buttons(encodings) {
                let request_one_pixel = [3, 0, 0, 0, 0, 0, 0, 1, 0, 1];
                vnc.write_all(&request_one_pixel).await?;
            }
        }
        Ok(vnc)
    };
    let vnc = tokio::time::timeout(Duration::from_secs(2), handshake)
        .await
        .map_err(|_| io::Error::other("the control VNC handshake timed out"))??;
    let (mut reader, writer) = vnc.into_split();
    let drain = tokio::spawn(async move {
        let mut buffer = vec![0; 16 * 1024];
        while matches!(reader.read(&mut buffer).await, Ok(size) if size > 0) {}
    });
    Ok((writer, drain))
}

fn has_extended_mouse_buttons(encodings: &[u8]) -> bool {
    let extended = (-316_i32).to_be_bytes();
    encodings
        .get(4..)
        .is_some_and(|ids| ids.as_chunks::<4>().0.contains(&extended))
}

fn client_message(
    bytes: &[u8],
    handshake: u8,
    extended_mouse_buttons: bool,
) -> Result<Option<(usize, bool)>, ()> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if handshake < 3 {
        return match handshake {
            0 if b"RFB 003.008\n".starts_with(&bytes[..bytes.len().min(12)]) => {
                Ok(Some((12, false)))
            }
            1 | 2 if bytes[0] == 1 => Ok(Some((1, false))),
            _ => Err(()),
        };
    }
    let message = match bytes[0] {
        0 => (20, false),
        2 if bytes.len() >= 4 => (
            4 + 4 * usize::from(u16::from_be_bytes([bytes[2], bytes[3]])),
            false,
        ),
        3 | 150 => (10, false),
        4 => (8, true),
        5 if bytes.len() >= 2 => (
            if extended_mouse_buttons && bytes[1] & 0x80 != 0 {
                7
            } else {
                6
            },
            true,
        ),
        6 if bytes.len() >= 8 => {
            let len = i32::from_be_bytes(bytes[4..8].try_into().unwrap()).unsigned_abs() as usize;
            if len > 1 << 20 {
                return Err(());
            }
            (8 + len, true)
        }
        248 if bytes.len() >= 9 && bytes[8] <= 64 => (9 + usize::from(bytes[8]), false),
        248 if bytes.len() >= 9 => return Err(()),
        250 => (4, true),
        251 if bytes.len() >= 8 => (8 + 16 * usize::from(bytes[6]), true),
        255 if bytes.len() >= 2 && bytes[1] == 0 => (12, true),
        255 if bytes.len() >= 2 => return Err(()),
        2 | 5 | 6 | 248 | 251 | 255 => return Ok(None),
        _ => return Err(()),
    };
    Ok(Some(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(allowed_logins: Option<Vec<String>>) -> Config {
        Config {
            schema: graphql::schema(),
            control: SharedControl::default(),
            novnc_dir: PathBuf::new(),
            sites: vec![
                Site {
                    host: "127.0.0.1:8730".into(),
                    origin: "http://127.0.0.1:8730".into(),
                },
                Site {
                    host: "box.example.ts.net:8731".into(),
                    origin: "https://box.example.ts.net:8731".into(),
                },
            ],
            allowed_logins,
            token: None,
            cookie_name: String::new(),
        }
    }

    #[test]
    fn authorizes_by_host_login_and_origin() {
        let open = config(None);
        assert!(
            open.authorize(Some("127.0.0.1:8730"), None, None, false)
                .is_ok()
        );
        assert!(
            open.authorize(Some("evil:8730"), None, None, false)
                .is_err()
        );
        assert!(open.authorize(None, None, None, false).is_err());
        let guarded = config(Some(vec!["me@example.com".into()]));
        let public = Some("box.example.ts.net:8731");
        let origin = Some("https://box.example.ts.net:8731");
        assert!(guarded.authorize(public, None, None, false).is_err());
        assert!(
            guarded
                .authorize(public, None, Some("other@example.com"), false)
                .is_err()
        );
        assert!(
            guarded
                .authorize(public, None, Some("me@example.com"), false)
                .is_ok()
        );
        assert!(
            guarded
                .authorize(public, origin, Some("me@example.com"), true)
                .is_ok()
        );
        assert!(
            guarded
                .authorize(
                    public,
                    Some("http://127.0.0.1:8730"),
                    Some("me@example.com"),
                    true
                )
                .is_err()
        );
        assert!(
            guarded
                .authorize(public, None, Some("me@example.com"), true)
                .is_err()
        );
    }

    #[test]
    fn parses_an_origin() {
        assert_eq!(
            parse_origin("https://Box.example.ts.net:8731/").unwrap(),
            "https://box.example.ts.net:8731"
        );
        assert_eq!(
            parse_origin("https://Box.example.ts.net:443/").unwrap(),
            "https://box.example.ts.net"
        );
        assert_eq!(parse_origin("HTTPS://[::1]:443").unwrap(), "https://[::1]");
        assert_eq!(
            parse_origin("https://[::1]:8443/").unwrap(),
            "https://[::1]:8443"
        );
        for bad in [
            "box.example.ts.net",
            "http://box.example.ts.net",
            "https://box.example.ts.net/dashboard",
            "https://box.example.ts.net//",
            "https://box.example.ts.net?query=1",
            "https://box.example.ts.net#frag",
            "https://user@box.example.ts.net",
            "https://box.example.ts.net:",
            "https://box.example.ts.net:0",
            "https://box.example.ts.net:65536",
            "https://[::1]:",
            "https://[]:443",
            "https://",
        ] {
            assert!(parse_origin(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn the_startup_url_opens_only_a_well_formed_desktop_id() {
        for (query, page) in [
            ("token=T", "/"),
            ("token=T&desktop=Ab12Cd", "/?desktop=Ab12Cd"),
            ("desktop=Ab12Cd&token=T", "/?desktop=Ab12Cd"),
            ("token=T&desktop=", "/"),
            ("token=T&desktop=Ab12C", "/"),
            ("token=T&desktop=//evil", "/"),
            ("token=T&desktop=%0d%0aX", "/"),
            ("token=T&desktop=bad&desktop=Ab12Cd", "/"),
        ] {
            assert_eq!(query_value(query, "token"), Some("T"), "{query}");
            assert_eq!(signed_in_page(query), page, "{query}");
        }
        assert_eq!(query_value("tokens=T&token", "token"), None);
    }

    #[test]
    fn token_file_must_belong_to_the_current_uid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        let token = persistent_token(&path).unwrap();
        let uid = unsafe { libc::getuid() };
        assert_eq!(read_token_for_uid(&path, uid).unwrap(), token);
        assert_eq!(
            read_token_for_uid(&path, uid.wrapping_add(1))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn parses_and_classifies_rfb_client_messages() {
        for handshake in 0..=4 {
            assert_eq!(client_message(&[], handshake, false), Ok(None));
            assert_eq!(client_message(&[], handshake, true), Ok(None));
        }

        // Handshake stage 0: RFB protocol version (12 bytes, non-input).
        assert_eq!(client_message(b"RFB 003.", 0, false), Ok(Some((12, false))));
        assert_eq!(
            client_message(b"RFB 003.008\n\x01", 0, false),
            Ok(Some((12, false)))
        );
        assert_eq!(client_message(b"RFB 003.007\n", 0, false), Err(()));
        assert_eq!(client_message(b"HTTP/1.1", 0, false), Err(()));

        // Handshake stages 1 and 2: security type None (1) and ClientInit shared flag (1).
        for stage in [1, 2] {
            assert_eq!(client_message(&[1], stage, false), Ok(Some((1, false))));
            assert_eq!(client_message(&[0], stage, false), Err(()));
            assert_eq!(client_message(&[2], stage, false), Err(()));
        }

        // SetPixelFormat (0): 20 bytes, non-input.
        assert_eq!(client_message(&[0], 3, false), Ok(Some((20, false))));

        // SetEncodings (2): 4 + 4 * count bytes, non-input.
        assert_eq!(client_message(&[2, 0, 0], 3, false), Ok(None));
        assert_eq!(
            client_message(&[2, 0, 0, 0], 3, false),
            Ok(Some((4, false)))
        );
        let mut encodings = vec![2, 0, 0, 2];
        encodings.extend_from_slice(&0_i32.to_be_bytes());
        encodings.extend_from_slice(&(-316_i32).to_be_bytes());
        assert!(has_extended_mouse_buttons(&encodings));
        assert!(!has_extended_mouse_buttons(&[2, 0, 0, 1, 0, 0, 0, 0]));
        assert_eq!(client_message(&encodings, 3, false), Ok(Some((12, false))));

        // FramebufferUpdateRequest (3) and EnableContinuousUpdates (150): 10 bytes, non-input.
        assert_eq!(client_message(&[3], 3, false), Ok(Some((10, false))));
        assert_eq!(client_message(&[150], 3, false), Ok(Some((10, false))));

        // KeyEvent (4): 8 bytes, input.
        assert_eq!(client_message(&[4], 3, false), Ok(Some((8, true))));

        // PointerEvent (5): 6 bytes standard, 7 bytes when extended buttons negotiated & bit 7 set.
        assert_eq!(client_message(&[5], 3, true), Ok(None));
        assert_eq!(client_message(&[5, 0x01], 3, false), Ok(Some((6, true))));
        assert_eq!(client_message(&[5, 0x80], 3, false), Ok(Some((6, true))));
        assert_eq!(client_message(&[5, 0x01], 3, true), Ok(Some((6, true))));
        assert_eq!(client_message(&[5, 0x80], 3, true), Ok(Some((7, true))));

        // ClientCutText / Extended Clipboard (6): 8 + |len| bytes, capped at 1 MiB, input.
        assert_eq!(client_message(&[6, 0, 0, 0, 0, 0, 0], 3, false), Ok(None));
        let cut_text = |len: i32| {
            let mut msg = vec![6, 0, 0, 0];
            msg.extend_from_slice(&len.to_be_bytes());
            msg
        };
        assert_eq!(client_message(&cut_text(0), 3, false), Ok(Some((8, true))));
        assert_eq!(client_message(&cut_text(5), 3, false), Ok(Some((13, true))));
        assert_eq!(
            client_message(&cut_text(-12), 3, false),
            Ok(Some((20, true)))
        );
        assert_eq!(
            client_message(&cut_text(1 << 20), 3, false),
            Ok(Some((8 + (1 << 20), true)))
        );
        assert_eq!(
            client_message(&cut_text(-(1 << 20)), 3, false),
            Ok(Some((8 + (1 << 20), true)))
        );
        assert_eq!(client_message(&cut_text((1 << 20) + 1), 3, false), Err(()));
        assert_eq!(
            client_message(&cut_text(-((1 << 20) + 1)), 3, false),
            Err(())
        );
        assert_eq!(client_message(&cut_text(i32::MIN), 3, false), Err(()));

        // ClientFence (248): 9 + len bytes (len <= 64), non-input.
        assert_eq!(client_message(&[248; 8], 3, false), Ok(None));
        let mut fence = [0_u8; 9];
        fence[0] = 248;
        assert_eq!(client_message(&fence, 3, false), Ok(Some((9, false))));
        fence[8] = 64;
        assert_eq!(client_message(&fence, 3, false), Ok(Some((73, false))));
        fence[8] = 65;
        assert_eq!(client_message(&fence, 3, false), Err(()));

        // xvp (250): 4 bytes, input.
        assert_eq!(client_message(&[250], 3, false), Ok(Some((4, true))));

        // SetDesktopSize (251): 8 + 16 * screens bytes, input.
        assert_eq!(client_message(&[251; 7], 3, false), Ok(None));
        assert_eq!(
            client_message(&[251, 0, 0, 0, 0, 0, 0, 0], 3, false),
            Ok(Some((8, true)))
        );
        assert_eq!(
            client_message(&[251, 0, 0, 0, 0, 0, 2, 0], 3, false),
            Ok(Some((40, true)))
        );

        // QEMU extended key (255, submessage 0): 12 bytes, input.
        assert_eq!(client_message(&[255], 3, false), Ok(None));
        assert_eq!(client_message(&[255, 0], 3, false), Ok(Some((12, true))));
        assert_eq!(client_message(&[255, 1], 3, false), Err(()));

        // Unknown message types are rejected.
        for unknown in [1_u8, 7, 42, 149, 200, 249, 252, 254] {
            assert_eq!(
                client_message(&[unknown, 0, 0, 0, 0, 0, 0, 0, 0], 3, false),
                Err(()),
                "tag {unknown} should fail"
            );
        }
    }

    #[test]
    fn client_message_never_panics_on_arbitrary_bytes() {
        fn next_u64(state: &mut u64) -> u64 {
            *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = *state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        let mut seed = 0x5e11_a17e_2026_1223_u64;
        let tags = [0_u8, 1, 2, 3, 4, 5, 6, 150, 248, 250, 251, 255];
        let mut buf = [0_u8; 128];
        for i in 0..4_000_usize {
            let len = (next_u64(&mut seed) as usize) % (buf.len() + 1);
            for slot in &mut buf[..len] {
                *slot = next_u64(&mut seed) as u8;
            }
            if len > 0 && i % 2 == 0 {
                buf[0] = tags[i % tags.len()];
            }
            for handshake in 0..=4 {
                for extended in [false, true] {
                    if let Ok(Some((size, _))) = client_message(&buf[..len], handshake, extended) {
                        assert!(size > 0);
                    }
                }
            }
        }
    }
}
