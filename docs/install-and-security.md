# Installation, Security, and Troubleshooting

## Security

**The agent desktop shares the MCP server user's operating-system permissions.** Wayland seats keep the agent's pointer and keyboard focus separate from yours. `launch` accepts any executable and arguments, including a shell. Programs can access files, sockets and services available to that user, and can make network requests.

`launch` passes only selected environment variables for executable lookup, user and application configuration, locale, terminals, fonts, and the D-Bus and accessibility sessions, plus the desktop's own Wayland settings. API keys and `SSH_AUTH_SOCK` are omitted from the inherited environment. The launched process still has access to credentials available through files, sockets or services under the same account.

With `isolation: "private"`, `launch` gives the program an empty home directory that lasts as long as the desktop (`home` in its runtime directory, mode `0700`) and leaves out the `XDG_*_HOME` directories and the D-Bus and accessibility sessions, so by default the program finds none of your profiles, logins or running services. It is not a sandbox: the program still runs as the same operating-system user and can open your files by their absolute paths. AT-SPI2 does not see such a program, so its controls are not detected for approval.

- **Pause and takeover** help prevent conflicting input when you intervene. Pause makes the MCP server refuse new `launch`, `move`, `click`, `drag`, `scroll`, `type` and `key` requests, and stops a `type`, a `drag` or a repeated click that is under way. Existing programs keep running, and programs with the same user permissions can modify the pause file in the desktop's runtime directory.
- **Approval** helps catch mistakes in `click`, `drag`, `type` and `key`. Detection relies on the agent's declared intent and the accessibility information sellaite can retrieve. Browser redirects, application shortcuts other than the ones listed under [Approving sensitive input](#approving-sensitive-input), commands run with `launch`, and actions taken through other tools fall outside these checks. By default, input whose target sellaite could not look up is allowed; `--approval-probe-failure` changes that.
- **Screenshots during Take over.** `screenshot` and `wait_for_stable_screen` return an error while you control the desktop, so the agent does not capture what you enter then. Whatever is still on the screen after **Give back** is visible to the agent, so close or clear it first. Programs of the same operating-system user can still capture the desktop through its Wayland socket.
- **Dashboard authentication** protects the HTTP and WebSocket endpoints from callers without the dashboard credential. Host and Origin checks limit cross-origin browser access. For remote access, the trusted Tailscale Serve proxy supplies the login checked against the allowlist. Keep the backend on loopback and the startup URL private. With `--no-token`, the Host, Origin and login checks alone protect the dashboard, so every local process and every tailnet device signed in with an allowed login can use it. Same-account programs can access the desktop runtime files and sockets directly.
- **The dashboard cookie on loopback.** Browsers do not separate cookies by port, and a cookie of an `http://127.0.0.1` page cannot be `Secure`. The browser therefore sends the dashboard's cookie, which holds the access token, to every other server on `127.0.0.1` that you open in the same browser profile. Open the dashboard only in a profile where you trust the other loopback servers you visit, use a separate profile, or use the HTTPS origin of Tailscale Serve, whose cookie is `Secure` and bound to that host. Restarting the dashboard without `--token-file` replaces the token.

Use a dedicated unprivileged Linux user or a container for an agent you don't fully trust. Give it a separate home and browser profile, and keep your personal files, credentials and host sockets outside its reach. Apply any network restrictions you need at the operating-system or container boundary.

Report vulnerabilities through the private channel in [SECURITY.md](../SECURITY.md).

## Install on Linux

### With Nix

On Linux with Nix and flakes enabled, install sellaite from GitHub:

```sh
nix profile install github:conao3/rust-sellaite
```

The Nix package supplies the runtime dependencies. Install any applications
you want the agent to open, such as foot, on the same host.
For example, make foot available for a Claude Code session with
`nix shell nixpkgs#foot --command claude`.

To try sellaite without installing it, use `nix run github:conao3/rust-sellaite -- mcp serve-mcp` as the MCP server command.

### With Cargo

Install Cargo, Rust 1.89 or later and a system linker, then install the runtime
dependencies for your distribution. Run sellaite as an ordinary user. The
headless sway session needs neither a display server nor a GPU.

On Ubuntu 26.04 LTS, enable the `universe` repository for the desktop packages:

```sh
sudo apt update
sudo apt install build-essential cargo ca-certificates git sway grim wayvnc coreutils \
  python3 libatspi2.0-0t64 at-spi2-core dbus novnc foot fonts-dejavu-core
```

On Debian 13, enable [`trixie-backports`](https://backports.debian.org/Instructions/)
for Cargo and Rust.
The stable Rust package is older than sellaite requires:

```sh
sudo apt update
sudo apt install build-essential ca-certificates git sway grim wayvnc coreutils \
  python3 libatspi2.0-0t64 at-spi2-core dbus novnc foot fonts-dejavu-core
sudo apt install -t trixie-backports cargo rustc
```

On Fedora:

```sh
sudo dnf install gcc rust cargo ca-certificates sway grim wayvnc coreutils \
  python3 at-spi2-core dbus-daemon novnc foot dejavu-sans-mono-fonts
```

On openSUSE Tumbleweed:

```sh
sudo zypper install gcc rust cargo ca-certificates sway grim wayvnc coreutils \
  python3 libatspi0 at-spi2-core dbus-1-daemon novnc foot dejavu-fonts
```

On Arch Linux:

```sh
sudo pacman -Syu --needed gcc rust ca-certificates curl git sway grim wayvnc coreutils \
  python at-spi2-core dbus foot ttf-dejavu
```

Install a published release from crates.io:

```sh
cargo install --locked sellaite
```

To install the current development version from GitHub:

```sh
cargo install --locked --git https://github.com/conao3/rust-sellaite
```

From a source checkout, run `cargo install --locked --path .`. Add Cargo's
binary directory (usually `$HOME/.cargo/bin`) to your `PATH`.

| Runtime dependency | Purpose |
| --- | --- |
| `sway` and `swaymsg` (both in `sway` on Ubuntu and Arch) | Run the headless desktop and inspect window focus during `launch`. |
| `grim` 1.4.0 or later | Capture screenshots. |
| `wayvnc` | Serve the desktop over Unix sockets: one on the user's seat for watching, one on the agent seat for the dashboard's Take over. |
| `timeout` (`coreutils`), `python3` (`python3` on Ubuntu, `python` on Arch), and `libatspi.so.0` (`libatspi2.0-0t64` on Ubuntu, `at-spi2-core` on Arch) | Resolve AT-SPI2 targets for sensitive input and approvals. |
| noVNC | Render the desktop in the dashboard. |
| `foot`, a font and D-Bus | Provide a terminal for the quick start and a session bus for accessibility-enabled apps. |
| Xwayland (`xwayland` on Ubuntu, Debian and openSUSE, `xorg-xwayland` on Arch, `xorg-x11-server-Xwayland` on Fedora) | Run X11-only applications such as `xterm` in the desktop. sway starts Xwayland when the first X11 client connects, and `launch` gives programs the desktop's own `DISPLAY`. Wayland applications don't need it. X11 windows open and take the agent seat's focus, and `type` and `key` send them printable ASCII (shifted symbols included), Return, Tab, BackSpace, Escape, the named keys of `key` and chords such as `ctrl+u`. Other characters return an error while an X11 window has the agent's focus. |

The headless install check covers sway 1.11 and wayvnc 0.9.1 on Ubuntu
26.04 LTS, and sway 1.12 and wayvnc 0.10.2 on Arch. Older versions and the
minimum supported versions are untested.

The Arch smoke container removes `cap_sys_nice` from its copy of `sway`.
Docker's default capability set omits it, and headless sway can run without
the scheduling privilege. The smoke test runs in an ordinary Docker container
as an unprivileged user.

To enable AT-SPI2 checks, set `SELLAITE_ATSPI_LIBRARY=libatspi.so.0` in the MCP
server's environment and run it inside a D-Bus user session. You can also set
an absolute library path. `ApprovalTargets` in the results of `start_desktop`
and `get_desktop_status` says whether the lookup works: `Available`,
`Unavailable` (the library, python3 or the accessibility bus is missing) or
`Disabled` (`SELLAITE_ATSPI_LIBRARY` is empty or unset).

The dashboard reads noVNC from `/usr/share/novnc` by default. The Ubuntu,
Debian, Fedora and Tumbleweed `novnc` packages install it there. On Arch,
extract an [upstream noVNC
release](https://github.com/novnc/noVNC/releases) and pass the directory
containing `core/rfb.js` with `--novnc-dir` or `SELLAITE_NOVNC_DIR`:

```sh
mkdir -p "$HOME/.local/share/novnc"
curl -fsSL https://codeload.github.com/novnc/noVNC/tar.gz/refs/tags/v1.7.0 \
  | tar -xz --strip-components=1 -C "$HOME/.local/share/novnc"
export SELLAITE_NOVNC_DIR="$HOME/.local/share/novnc"
```

### Troubleshooting

- **Wayland fails to create a socket.** On Linux, a pathname Unix socket has
  108 bytes for the path and its terminating NUL. sellaite places its desktop
  sockets under `/tmp/sel.<Id>` to stay within that limit. To keep them
  elsewhere, set `SELLAITE_RUNTIME_ROOT` to an absolute path of at most 60 bytes
  that names your own directory with mode `0700` (`mkdir -m 700`), for the MCP
  servers, the dashboard and the CLI alike; each command sees only the desktops
  of its root. Another value exits 252. If you start sway
  yourself, use a short, private `XDG_RUNTIME_DIR`, for example one created
  with `mktemp -d /tmp/wayland.XXXXXX`.
- **An X11 window never appears.** wlroots 0.20.2, which sway 1.12 on some
  distributions uses, can leave an X11 window unmapped when Xwayland commits
  the window's first frame before wlroots pairs the window with its surface.
  The window is mapped on the X side but invisible to sway. wlroots fixed it
  upstream in
  [08a9f9f1](https://gitlab.freedesktop.org/wlroots/wlroots/-/commit/08a9f9f14fc8fd173d1768588699d2e152b6cde6),
  included in wlroots 0.20.3, and the Nix package of sellaite uses standard
  `sway-unwrapped` built with wlroots 0.20.3. On a sway built against an older
  wlroots without that fix, `launch` recovers the window: while it waits for a
  window, it checks the desktop's Xwayland every 250 ms, and a top-level
  window of the launched program (or of a process it started) that has been
  viewable for 500 ms without a sway view is unmapped and mapped again, which
  gives it a new surface. sellaite writes `sellaite: remapped X11 window ...`
  to its standard error when it does this. In 950 runs of the xterm test with
  an unpatched sway, `launch` returned `mapped no window` 4 times without the
  recovery and 0 times with it.
- **Something fails without a clear reason.** Put `--debug` before the command,
  for example `sellaite --debug mcp serve-mcp`. It writes diagnostics to standard
  error: the runtime root, each tool call with its outcome and duration, failed
  target lookups, approvals, and the method, path and status of dashboard
  requests. Tokens, tool arguments and typed text are left out.
- **Codex waits for tool approval.** In an interactive Codex session, use
  `/mcp` to check that sellaite is active, then review and approve the tool
  call when prompted. For an unattended run that needs pre-approval, set
  `approval_mode = "approve"` under
  `[mcp_servers.sellaite.tools.<tool_name>]` for each tool you intend to permit.
  Codex tool approvals and sellaite's dashboard approvals are separate.
  See the [Codex MCP configuration](https://learn.chatgpt.com/docs/extend/mcp?surface=cli#configtoml-examples).
- **A note arrives after another action.** sellaite attaches notes to a
  tool result. If the client submits several calls together, calls already
  submitted can run before the model reads the note. Ask the agent to call
  tools one at a time and read each result before acting. For an urgent
  change, use **Stop the agent**, send the note, and have the agent read it
  through a `wait` or `screenshot` result before you resume.
