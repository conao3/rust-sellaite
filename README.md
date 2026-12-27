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
  <a href="#quick-start">Quick Start</a> |
  <a href="#key-capabilities">Capabilities</a> |
  <a href="#install-on-linux">Install</a> |
  <a href="#security-note">Security</a> |
  <a href="#documentation">Docs</a> |
  <a href="#development">Development</a>
</p>

# sellaite

Computer-use agents that drive your main display hijack your mouse, steal keyboard focus, and make running parallel agents impossible. `sellaite` gives each agent its own headless Wayland desktop (`sway`) and input seat (`seat0`), while you watch every desktop in a browser dashboard, send notes, approve sensitive actions, or take over with a second seat (`user`) without fighting for the cursor.

![The dashboard listing 9 running agent desktops side by side, with the selected desktop running Emacs](images/multi-desktop.png)

*Nine agent desktops running side by side in the browser dashboard.*

## Quick Start

Install on Linux (Nix bundles all runtime dependencies; see [Install on Linux](#install-on-linux) for Cargo/distro packages), register the MCP server with Claude Code, and start the dashboard:

```sh
nix profile install github:conao3/rust-sellaite
claude mcp add sellaite -- sellaite mcp serve-mcp
sellaite dashboard start-dashboard
```

Open the printed `Url` in your browser, then ask Claude Code to start a desktop, launch `foot`, and take a screenshot. Use **Send note** to steer the agent, **Take over** to control the desktop directly, **Give back** to resume, and **Approve / Edit / Reject** when sensitive input triggers an approval prompt.

![The dashboard showing a running agent desktop with a terminal, next to the list of 2 desktops](images/dashboard.png)

For Codex, add `[mcp_servers.sellaite]` with `command = "sellaite"` and `args = ["mcp", "serve-mcp"]` to `~/.codex/config.toml`.

## Key Capabilities

- **Isolated headless Wayland desktops**: Each MCP server runs a headless `sway` session with two Wayland seats (`seat0` for the agent, `user` for you) plus optional Xwayland support for X11 apps.
- **Standard MCP server**: Exposes `start_desktop`, `get_desktop_status`, `stop_desktop`, `launch` (with `wait_for_window` and `isolation: "private"`), `screenshot`, `wait_for_stable_screen`, `wait`, `move`, `click`, `drag`, `scroll`, `type`, and `key` over stdio.
- **Multi-desktop browser dashboard**: View all running agent desktops over noVNC, pause/resume agents, take over `seat0` input (with screenshots blocked during takeover), deliver notes into the agent's next tool result, and optionally expose over Tailscale Serve with `--allowed-logins`.
- **Sensitive-action approvals**: Checks declared `intent` (`send`, `submit`, `purchase`, `password`, `navigate`) and AT-SPI2 accessibility targets (Send/Buy buttons, password fields) to pause for user approval, coordinate/text editing, or rejection before acting.
- **Lean 4 verified core**: Protocol and state-machine invariants are proved in Lean 4, compiled to Rust with [leanfran](https://github.com/conao3/lean-leanfran), and mutation-audited with `leanassay`.

## Install on Linux

```sh
# Nix flakes (bundles sway, grim, wayvnc, noVNC, AT-SPI2)
nix profile install github:conao3/rust-sellaite

# crates.io (requires distro runtime packages: sway, grim, wayvnc, novnc, dbus, python3, libatspi)
cargo install --locked sellaite
```

See [docs/install-and-security.md](docs/install-and-security.md) for Ubuntu, Debian, Fedora, openSUSE, and Arch package commands and noVNC / AT-SPI2 setup.

## Security Note

**The agent desktop shares the MCP server user's OS permissions**, and `launch` can run any executable available to that user. `launch` strips API keys and `SSH_AUTH_SOCK`, and `isolation: "private"` gives the process an empty temporary home without your D-Bus session, but it is not an OS sandbox. Use a dedicated unprivileged user or container for untrusted agents. Report vulnerabilities via [SECURITY.md](SECURITY.md).

## Documentation

- [Installation, Security, and Troubleshooting](docs/install-and-security.md): full security model, per-distro package lists, runtime dependencies, AT-SPI2 / noVNC setup, and troubleshooting.
- [MCP Tools, Dashboard, and API Reference](docs/mcp-and-dashboard.md): full MCP tool parameters, error codes, sensitive-input approvals, CLI desktop control, Tailscale Serve setup, GraphQL API (`schema.graphql`), and Claude Code / Codex examples.

## Development

```sh
nix develop
make check
make audit
nix build
```

## License

Apache-2.0. See [LICENSE](LICENSE).
