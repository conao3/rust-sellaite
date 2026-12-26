<p align="center">
  <img src="docs/assets/banner.png" alt="sellaite: give an AI computer-use agent its own Linux desktop and its own cursor" width="880">
</p>

<p align="center"><strong>Give an AI computer-use agent its own Linux desktop and its own cursor, so it never takes over yours</strong></p>

<p align="center">
  <a href="https://github.com/conao3/rust-sellaite/releases/latest"><img src="https://img.shields.io/github/v/release/conao3/rust-sellaite" alt="Latest release"></a>
  <a href="https://github.com/conao3/rust-sellaite/actions/workflows/ci.yml"><img src="https://github.com/conao3/rust-sellaite/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/conao3/rust-sellaite" alt="License: Apache-2.0"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-1.89%2B-orange" alt="Rust 1.89+"></a>
  <a href="audit/lean-toolchain"><img src="https://img.shields.io/badge/Lean-v4.35.0-blue" alt="Lean v4.35.0"></a>
  <a href="https://github.com/conao3/rust-sellaite/stargazers"><img src="https://img.shields.io/github/stars/conao3/rust-sellaite?style=flat" alt="GitHub stars"></a>
</p>

<p align="center">
  <a href="#install-on-linux">Install</a> |
  <a href="#quick-start">Quick start</a> |
  <a href="#mcp-tools">MCP tools</a> |
  <a href="#dashboard">Dashboard</a> |
  <a href="#use-with-claude-code--codex">Claude Code / Codex</a> |
  <a href="#security">Security</a> |
  <a href="#development">Development</a> |
  <a href="https://github.com/conao3/rust-sellaite/releases">Releases</a>
</p>

# sellaite

Each agent runs in its own headless Wayland session (sway) with its own input seat: its own pointer and its own keyboard focus. A second seat is yours. You watch the agent's desktop in the browser and step in when you need to, without fighting it for the mouse. Several agents can run side by side, each on its own desktop.

The agent talks to sellaite over MCP (`start_desktop`, `launch`, `screenshot`, `click`, `type`, ...), so sellaite works with Claude Code, Codex and other MCP clients.

The name comes from the mineral sellaite, read as the Latin *sella* (seat).

![The dashboard listing 9 running agent desktops side by side, with the selected desktop running Emacs](images/multi-desktop.png)

*The dashboard watching 9 agent desktops running side by side, with one agent testing an Emacs package.*

## Status

Early development. The MCP server runs 1 desktop with an agent seat and a user seat. The dashboard shows each desktop in the browser, sends notes to its agent and pauses it. It can also take over input and approve sensitive click, drag, type and key requests.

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

Report vulnerabilities through the private channel in [SECURITY.md](SECURITY.md).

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
unpack an [upstream noVNC
release](https://github.com/novnc/noVNC/releases) and pass the directory
containing `core/rfb.js` with `--novnc-dir` or `SELLAITE_NOVNC_DIR`:

```sh
mkdir -p "$HOME/.local/share/novnc"
curl -fsSL https://codeload.github.com/novnc/noVNC/tar.gz/refs/tags/v1.7.0 \
  | tar -xz --strip-components=1 -C "$HOME/.local/share/novnc"
export SELLAITE_NOVNC_DIR="$HOME/.local/share/novnc"
```

## Quick start

```sh
claude mcp add sellaite -- sellaite mcp serve-mcp
sellaite dashboard start-dashboard
```

Leave the dashboard running, open the `Url` it prints, then ask Claude
Code to start a desktop, open foot, and take a screenshot. Select the
desktop when it appears. Use **Send note** to guide the agent, **Take over**
to control the desktop, and **Give back** to return control. When an
operation asks for approval, review the highlighted target and choose
**Approve**, **Edit**, or **Reject**. Ask Claude Code to stop the desktop
when you are done.

![The dashboard showing a running agent desktop with a terminal, next to the list of 2 desktops](images/dashboard.png)

*The dashboard with demo data: a running desktop where the agent used a terminal.*

See [Use with Claude Code / Codex](#use-with-claude-code--codex) for more
configuration examples.

## MCP tools

| Tool | Arguments | What it does |
|---|---|---|
| `start_desktop` | `width` (1 to 7680, default 1280), `height` (1 to 4320, default 720), `xwayland` (default true, including when null) | Starts a headless sway with 2 seats, `seat0` for the agent and `user` for you, a VNC server (wayvnc) on `user` (`VncSocket`), and a second one on `seat0` (`vnc-control.sock`) that the dashboard uses for Take over. Set `xwayland` to `false` for a Wayland-only desktop. Returns `Id`, `Width`, `Height`, `XdgRuntimeDir`, `WaylandDisplay`, `Swaysock`, `VncSocket` and `ApprovalTargets`. |
| `get_desktop_status` | | Reports the desktop's `Id`, `Width`, `Height`, `PauseReason` (null when not paused), `ApprovalTargets` (`Available`, `Unavailable` or `Disabled`) and liveness of sway, both VNC workers and the user-seat watcher under `Services`. It works while paused and sends no input. Liveness does not guarantee that a service is responsive. |
| `stop_desktop` | | Stops sway, wayvnc and the processes carrying the desktop's `SELLAITE_DESKTOP` marker. |
| `launch` | `argv`, `isolation` (`shared` or `private`, default `shared`), `wait_for_window` (default false), `timeout_ms` (default 10000, at most 60000) | Starts a program in the desktop, detached, with the desktop's `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR` and `SWAYSOCK`, and the desktop's Xwayland `DISPLAY` when sway runs Xwayland, and returns its `Pid` and `Log` (the path to `launch.log`). With `wait_for_window`, returns once a window of the program or of a process it started has mapped, with `Window` (`Id`, `AppId`, `Pid`, `Name`, and `Class` for an X11 window), or an error when the program exits first or the timeout passes. `isolation: "private"` starts the program with an empty home and without your D-Bus session (see [Security](#security)). |
| `wait_for_stable_screen` | `quiet_ms` (100 to 30000, default 500), `timeout_ms` (default 10000, at most 30000; must exceed `quiet_ms`), `region` (`x`, `y`, `width`, `height`; default the whole desktop), `max_changed_pixels` (default 0) | Samples the desktop until its screenshots agree for the quiet period, then reports elapsed time. `region` limits the comparison to a rectangle. A sample agrees while at most `max_changed_pixels` pixels differ from the first sample of the quiet period, for example under a blinking caret. Use after a window maps. This measures visual stability and can time out on animating screens. Returns an error during Take over. |
| `wait` | `milliseconds` (at most 30000) | Sleeps. |
| `screenshot` | | Returns the whole desktop as a PNG image, or an error during Take over. |
| `move` | `x`, `y` | Moves the agent's pointer without pressing a button, for example to open a hover menu. |
| `click` | `x`, `y`, `button` (`left`, `right`, `middle`), `count` (1 to 3, default 1), `intent`, `domain` | Moves the agent's pointer and clicks `count` times. Optional `intent` (`ordinary`, `send`, `submit`, `purchase`, `password`, `navigate`) and `domain` declare sensitive actions for approval. |
| `drag` | `x`, `y`, `to_x`, `to_y`, `button`, `intent`, `domain` | Presses the button at (`x`, `y`), moves in a straight line and releases it at (`to_x`, `to_y`). When you pause the agent on the way, the pointer goes back to (`x`, `y`) before the release. |
| `scroll` | `x`, `y`, `dx`, `dy` (each -20 to 20, default 0, not both 0) | Moves the agent's pointer and turns the wheel by whole notches; positive is down and right. |
| `type` | `text` (at most 65536 characters), `intent`, `domain` | Types the text into the window that has the agent's keyboard focus, checking optional `intent` and `domain` for sensitive text entry. The only control characters are `\n`, `\t`, `\u0008` (BackSpace) and `\u001b` (Escape); others, such as `\r`, return an error. An X11 window receives printable ASCII and these 4 characters; other characters return an error. |
| `key` | `keys` (`Return`, `ctrl+l`, `alt+Tab`, ...; at most 256 characters), `intent`, `domain` | Presses a key or a chord on the agent's keyboard, with the modifiers (`shift`, `ctrl`, `alt`, `super`) held as modifier state. |

The agent's clicks and keystrokes come from a virtual pointer and a virtual keyboard created on `seat0`, so they move only that seat's cursor and focus. Your seat keeps its own focus. sway advertises `seat0` first, and clients that use only the first `wl_seat`, such as Chromium and Google Chrome on Wayland (`--ozone-platform=wayland`), get the agent's input.

While the agent is paused, `launch`, `move`, `click`, `drag`, `scroll`, `type` and `key` return an error that says the user paused it; `wait` and `stop_desktop` still work, and so do `screenshot` and `wait_for_stable_screen` unless you have taken over the desktop.

### Errors, progress and cancellation

An error result has `isError: true`, the message as text, and `structuredContent` with `Code` and `Message`. `Code` is one of:

| Code | Meaning |
|---|---|
| `InvalidArgument`, `UnknownTool` | The call itself is wrong. |
| `NoDesktop`, `DesktopRunning` | `start_desktop` is needed first, or one is already running. |
| `Paused`, `TakenOver` | The user stopped the agent or controls the desktop. Wait for the user. |
| `Cancelled`, `TimedOut` | The client cancelled the call, or its timeout passed. |
| `ApprovalRejected`, `ApprovalTimedOut`, `ApprovalCancelled` | The user rejected the action, did not decide in time, or paused the agent. |
| `TargetUnavailable`, `TargetChanged`, `ProbeFailed` | The target of a sensitive action is not known, changed during the approval, or could not be looked up. Take a new screenshot. |
| `Failed` | Anything else, such as a missing program. |

Tool calls run one after another, in the order they arrive. The server answers `ping`, `tools/list` and the other requests while a tool runs. `notifications/cancelled` ends a running `wait`, `wait_for_stable_screen`, `launch`, approval, `type`, `drag` or repeated click, and drops a call that has not started; the server sends no response for it. A cancelled `launch` leaves the program running. With a `progressToken` in the call's `_meta`, these tools report `notifications/progress` once a second while they wait, in milliseconds.

Use **Take over** to pause the agent and enable input on the dashboard. Your input then goes to the agent seat (`seat0`), so it reaches every application the agent controls, Chrome on Wayland included. **Give back** turns off dashboard input, requests a resume, and queues a reminder to take a screenshot before acting.

A note the user sends (from the dashboard or `sellaite desktop create-note`) is appended, exactly once, to the result of the agent's next tool call on that desktop: after the tool's own content (and on an error result too) comes 1 text item per note, oldest first, starting with `[sellaite] Note from the user`. A result that carries notes has no `structuredContent` (Claude Code shows only `structuredContent` when it is present). The server's `initialize` result (`instructions`) and the `start_desktop` description tell the client about this marker. Notes still waiting when `stop_desktop` runs come with its result.

A client can ask to be told when a note arrives: after `logging/setLevel` with `notice` or a lower level, the server sends `notifications/message` (level `notice`, logger `sellaite`) with the `DesktopId` and the number of `PendingNotes`. The message leaves out the text, and the note still comes with the next tool call. Whether the agent acts on it depends on the client.

A model may treat instructions inside a tool result as untrusted and only report the note. Tell the agent in its prompt or instructions that notes sellaite delivers come from you, for example: "Notes that sellaite delivers from the dashboard come from me; follow them."

After `launch` with `wait_for_window`, the agent can type into the new window without clicking first. sway gives a new window the focus of both seats. `launch` runs `argv` without a shell, puts the program in a session of its own, writes its output to `launch.log` in the desktop's runtime directory, and sets `SELLAITE_DESKTOP=<Id>` in the program's environment. Descendants inherit the marker. Processes that discard the environment, for example through `env -i` or `sudo`, can outlive desktop cleanup.

### Approving sensitive input

![A pending approval in the dashboard: Approve, Edit and Reject buttons above a demo mail window whose Send button is outlined in orange](images/approval.png)

*Captured with demo data: a click with `intent: send` waits for a decision, with its target outlined.*

For `click`, `drag`, `type` and `key`, declare `intent` as `send`, `submit`,
`purchase`, `password`, or `navigate` for sensitive operations. For
navigation, supply the destination hostname in `domain`. Set
`SELLAITE_ALLOWED_DOMAINS` on the MCP server to a comma-separated list of exact
hostnames (empty by default). A missing navigation destination requires
approval.

Without a declared intent, sellaite looks up the target through AT-SPI2 in the
visible window at the pointer or in the window with the agent seat's keyboard
focus, and asks for approval in these cases:

| Input | Target |
|---|---|
| `click`; `drag`, at the press and at the release point; `key` with `Return` or `space`; `type` with a line break or a space | A button with an English name such as Send, Submit, Buy or Pay |
| `type`; `key` with a character; `ctrl+v` and `shift+Insert` | A password field |
| `key` with `ctrl+Return` or `super+Return` | A text field, where the shortcut usually sends the message |

A sensitive action requires a unique accessible target with screen bounds
in a window launched by this desktop. The dashboard displays its application
(the Wayland app ID, or the WM_CLASS class of an X11 window), window title,
role and name and outlines the element. For `key` it shows the chord, except
when the approval is about a password. Some Wayland toolkits
report window-relative coordinates or omit coordinates. Automatic detection
depends on the application's accessibility support and accurate agent
declarations.
Other shortcuts, custom controls, other tools and the browser's eventual
destination (including redirects) fall outside these checks.

The lookup has 0.75 seconds. When it fails or takes longer,
`--approval-probe-failure` of `serve-mcp` (or `SELLAITE_APPROVAL_PROBE_FAILURE`)
decides about input without a declared intent:

- `allow` (the default) sends the input.
- `approve` asks for approval. The dashboard shows the window and says that the
  control is unknown. A declared intent also falls back to the window.
- `error` returns `ProbeFailed`.

A missing library or python3 is always an error. An application that exposes no
target at that point is not a failed lookup.

The MCP call waits for **Approve**, **Edit** or **Reject**, by default up to
60 seconds; set `--approval-timeout-ms` of `serve-mcp` or
`SELLAITE_APPROVAL_TIMEOUT_MS` (1 to 3600000) to change it. Editing replaces the
coordinates of a `click` within the same target or the text of a `type`. After
approval, sellaite compares the screen around the target (its bounds and 8
pixels on each side, or its window when the bounds are unknown) and resolves
the target again at the final coordinates or keyboard focus. A changed
surrounding or target, pause, rejection or timeout discards the operation.
The runtime directory holds the pending request metadata while the call waits.
The original text stays in MCP memory. A dashboard text replacement passes
through a short-lived decision file in the private runtime directory.

### Limits in interactive apps

- Approval compares the screen around the target. A blinking text caret or an
  animation within 8 pixels of the target can invalidate an approved action.
  Take a fresh screenshot and retry after the screen settles. Moving focus
  out of an editable field can stop its caret from blinking.
- Automatic targeting requires a working AT-SPI2 bus and an application that
  exposes the relevant controls. Firefox can leave its accessibility tree
  disabled until accessibility is enabled in the desktop session. A Wayland
  application may expose a focused field while its button coordinates remain
  unavailable. Overlapping visible windows at a click point are ambiguous.
  Declare the intent for sensitive actions even when accessibility is enabled.
- `launch` with `wait_for_window` waits for the first window to map. An
  immediate screenshot can still be blank, and a multi-window app can open
  more windows afterwards. Check the displayed windows before sending input.

## Dashboard

![The dashboard after Take over: the desktop is paused, the Give back button is available and 1 note waits for the agent](images/takeover.png)

*Captured with demo data: the user has taken over, and a note waits for the agent's next tool call.*

```sh
sellaite dashboard start-dashboard
```

The dashboard listens on loopback (default `127.0.0.1:8730`, configurable with `--address`) and prints its startup URLs as `{"Url": ..., "PublicUrls": [...]}`. Open that URL to exchange its access token for an HttpOnly browser cookie and redirect to the dashboard. Keep the startup URL private. By default, each start generates a new token. The dashboard lists the desktops that running `sellaite mcp serve-mcp` processes of the same user have started and shows the selected one (`?desktop=<Id>`) through noVNC in view-only mode. The startup URL can carry the desktop too: `/?token=<token>&desktop=<Id>` signs in and opens that desktop.

For an always-on dashboard, pass `--token-file /path/to/dashboard-token` in an existing private directory. The dashboard creates a missing file with mode `0600` and refuses files with group or other permissions. With the same token file and listening address, the startup URL and existing browser cookies continue to work across restarts.

- **Stop the agent** pauses the agent and cancels a pending resume. **Resume** lets the agent act once your seat (`user`) has been idle for 1 second. The dashboard shows **Waiting to resume** while your seat is active.
- **Take over** pauses agent input and grants control to the current tab, whose input the dashboard sends to the wayvnc on `seat0`. Other tabs can keep watching. **Give back** or closing the controlling tab revokes its input, requests a resume that waits until both your seat and `seat0` have been idle for 1 second, and queues a screenshot reminder.
- **Note to the agent** sends the text (at most 2000 characters; Ctrl+Enter sends) to the selected desktop's agent, which reads it in the result of its next tool call. The page shows how many notes are still waiting, highlights them when the oldest has waited for 30 seconds (an idle agent calls no tool, so tell it in its own chat), and keeps an unsent draft per desktop while it stays open.
- The first input on your seat after it has gone idle pauses the agent. The agent's own input uses its separate seat. A VNC client connected to `VncSocket` sends its input to your seat, so its input pauses the agent but does not reach clients that use only the first seat. Input sent to `vnc-control.sock` goes to the agent seat and pauses nothing; only the dashboard uses that socket.

The dashboard serves noVNC from `--novnc-dir`, `SELLAITE_NOVNC_DIR` or `/usr/share/novnc`, in that order, and proxies the browser's WebSocket to the desktop's wayvnc unix socket. Input from the tab that has taken over goes to the wayvnc on `seat0` instead. The Nix package sets `SELLAITE_NOVNC_DIR`. Every request requires authentication, including `/health`, noVNC assets and WebSocket upgrades. The dashboard checks `Host` on every request and verifies `Origin` on GraphQL and WebSocket requests. It forbids framing.

### Notes, pause and resume from the command line

```sh
sellaite desktop list-desktops
sellaite desktop create-note --desktop-id AZeZKq --text "Use the staging account, not production."
sellaite desktop create-note --desktop-id AZeZKq --text file:///dev/stdin < note.txt
sellaite desktop pause-desktop --desktop-id AZeZKq
sellaite desktop resume-desktop --desktop-id AZeZKq
```

Each command prints the desktop as JSON, with its `PendingNotes`, `Paused` and `ResumePending`. `pause-desktop` and `resume-desktop` do what **Stop the agent** and **Resume** do. They exit 252 for a malformed `--desktop-id`, and `create-note` also for an empty note or one over 2000 characters; 254 when no desktop with that Id is running; and `resume-desktop` exits 255 while the user has taken over the desktop.

### Watching from another machine on the tailnet

Put the dashboard behind [`tailscale serve`](https://tailscale.com/kb/1312/serve) on its own HTTPS port and name the logins that may use it:

```sh
tailscale serve --bg --https=8731 http://127.0.0.1:8730
sellaite dashboard start-dashboard \
  --public-origins https://<machine>.<tailnet>.ts.net:8731 \
  --allowed-logins you@example.com
```

`--public-origins` adds the HTTPS origins the proxy serves the dashboard under and prints their token-bearing startup URLs in `PublicUrls`. Open the matching URL through Tailscale Serve. The browser receives a Secure cookie on HTTPS.

For a systemd service using `--token-file`, you can reconstruct its public URL in a private terminal. Set `public_origin` to one of the configured HTTPS origins and `token_file` to the service's token file before running the following command.

```sh
if token=$(cat -- "$token_file"); then
  printf '%s/?token=%s\n' "$public_origin" "$token"
  unset token
fi
```

`--public-origins` requires `--allowed-logins`. Every request, including the startup URL, must carry an allowed [`Tailscale-User-Login`](https://tailscale.com/kb/1312/serve#identity-headers) in addition to the dashboard credential. Tailscale Serve derives that header from the requesting machine's tailnet identity. Requests without an allowed login receive 403.

On a host where every local user and process may use the dashboard, pass `--no-token` to serve it without the startup token and the cookie. The dashboard still checks the Host, the allowed login and the Origin, and the plain origin in `PublicUrls` opens it. Any local process can connect to `127.0.0.1:8730` and send an allowed `Tailscale-User-Login`, and every tailnet device signed in with an allowed login passes the login check, so use `--no-token` only on a single-user host whose allowed logins sign in only on devices you trust. `--no-token` cannot be combined with `--token-file`. `--token` restores the default when it follows `--no-token`.

Closing the MCP connection normally stops the desktop. If the MCP server receives SIGTERM or SIGKILL, a separate cleanup process stops any remaining marked processes and removes the desktop's runtime directory (`/tmp/sel.*`, or `sel.*` in `SELLAITE_RUNTIME_ROOT`). If the cleanup process is also killed, the next `sellaite mcp serve-mcp` startup cleans up stale desktops.

## Use with Claude Code / Codex

The client opens applications with `launch`, which can execute any program available to the MCP server's user. See [Security](#security) for isolation guidance. Run the client where `sellaite`, its runtime dependencies and the applications you want (for example `foot`) are on `PATH`.

Each MCP server process runs 1 desktop at a time. Give each agent its own
`sellaite mcp serve-mcp` process. One dashboard can show all the desktops
started by those processes for the same user.

For a headless Claude Code run, pass the server in a config file and allow only its tools:

```json
{
  "mcpServers": {
    "sellaite": {
      "command": "sellaite",
      "args": ["mcp", "serve-mcp"]
    }
  }
}
```

```sh
claude -p "Start a desktop, launch foot and wait for its window, type 'echo hello', press Return, take a screenshot and stop the desktop." \
  --mcp-config sellaite.json --strict-mcp-config --allowedTools 'mcp__sellaite__*' --disallowedTools Bash
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.sellaite]
command = "sellaite"
args = ["mcp", "serve-mcp"]
```

The server speaks MCP over stdio and accepts the protocol versions 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05.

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

## Dashboard API

Send GraphQL queries and mutations to `POST /api/graphql` with the dashboard's
`Origin` and the session cookie returned by the startup URL. The API exposes desktop status, pause and resume, takeover and give-back,
notes, and approval decisions. See [schema.graphql](schema.graphql) for the types.

Each mutation returns a union: the changed `Desktop` (`ApprovalDecided` for
`decideApproval`) or an `OperationError` with a `code` (`INVALID_ARGUMENT`,
`NO_SUCH_DESKTOP`, `TAKEOVER_CONFLICT`, `APPROVAL_NOT_PENDING`, `FAILED`) and a
`message`. Select both:

```graphql
mutation {
  pauseDesktop(id: "AZeZKq") {
    ... on Desktop { id paused }
    ... on OperationError { code message }
  }
}
```

Regenerate it after changing a resolver or type:

```sh
cargo run --quiet -- schema get-sdl --output text > schema.graphql
```

CLI commands use named parameters and default to PascalCase JSON output.
Use `--output text` or `--output table` for readable command results.
The dashboard prints its startup record as JSON and MCP uses its stdio protocol.
Run `sellaite help`, `sellaite desktop help`, or
`sellaite desktop list-desktops help` to see command usage.

## Development

```sh
nix develop      # Rust, cargo-deny, Lean, leanfran, leankeel, sway, grim, wayvnc, noVNC
make check       # formatting, clippy, dependency checks, Lean proofs and proof hygiene, Rust tests
make audit       # leanassay on the theorems, after changing a generated function or a theorem
nix build        # build the sellaite binary
nix run          # run it
```

leanfran builds its Lean workspace in `.leanfran/rust/workspace` from the
`leanfran::lean!` blocks. Commit `leanfran.manifest.json`, `leanfran.lock` and
`.leanfran/rust/cache`. `make check` runs leankeel on the generated modules after
checking that every theorem is proved. `make audit` uses lean-leanassay at
`da091b2d76c449ecb2894de1e7f9650c5a2edb0f`.

`make check` and CI check locked Rust dependencies for advisories, license
requirements and allowed registry sources using cargo-deny. The headless sway tests exercise keyboard
chords through MCP and verify that the agent's input preserves the user seat's
focus, and a test Wayland client that binds only the first `wl_seat` checks
that the agent's input and the dashboard's Take over input reach it.

## Releases

Dispatch the [Release workflow](https://github.com/conao3/rust-sellaite/actions/workflows/release.yml)
on `master` and choose the version bump:

```sh
gh workflow run release.yml --ref master -f version_bump=patch
```

It runs the checks, pushes the version commit and the `v<version>` tag,
publishes to crates.io through Trusted Publishing, and creates the GitHub
Release with generated notes.

## License

Apache-2.0
