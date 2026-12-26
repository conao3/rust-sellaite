# sellaite

`sellaite` gives an AI computer-use agent its own headless Wayland desktop
(sway) and its own input seat, exposed over MCP, so the agent never moves the
user's cursor or focus. See `README.md` for the goal.

## Commands

- `nix develop` provides the Rust toolchain, Lean, leanfran, leankeel and
  the desktop's Wayland tools (`sway`, `grim`, `wayvnc` and `foot` on Linux).
  It sets `SELLAITE_NOVNC_DIR` to nixpkgs' noVNC.
- `make check` checks formatting, Clippy, Rust dependencies, Lean proofs,
  proof hygiene, generated files and the exported schema, then runs
  `cargo test`. CI runs `nix develop --command make check`,
  `nix develop --command make audit` and `nix build`.
- The `check` job of `ci.yml` caches the devShell tools that Nix builds from
  source (leanfran, leankeel, leankeel-adapter and cargo-leanfran, as a
  `nix-store --export` file), the cargo registry and `target`, and
  `audit/.lake`. `release.yml` uses no cache.
- `make audit` updates the Lean workspace (`leanfran --lang rust sync`) and
  runs `lake -d audit build --wfail` with lean-leanassay at
  `da091b2d76c449ecb2894de1e7f9650c5a2edb0f`. Run it after changing a
  generated function or a theorem.
- `make format` formats every file with treefmt (`nixfmt`, `rustfmt`).
- `nix run` builds and runs the `sellaite` binary. The package is Linux
  only; on `aarch64-darwin` the flake has the devShell but no package.

## Lean and Rust

- Deterministic logic is defined in Lean inside `leanfran::lean!` blocks and
  generated to Rust by `leanfran-build` (`build.rs`): the keymap layout of
  `type` (`src/keymap.rs`), the chord of `key` (`src/chord.rs`), the bounds,
  regions and drag path (`src/geometry.rs`), the pause state machine
  (`src/pause.rs`) and the approval policy (`src/policy.rs`). Commit
  `leanfran.manifest.json`, `leanfran.lock` and the generated sources in
  `.leanfran/rust/cache/`. The Lean workspace `.leanfran/rust/workspace` is
  built from the blocks and ignored by git. After changing a block, run
  `leanfran --lang rust check --require proved`, which also writes
  `leanfran.lock`; `sync` leaves the lock as it is. A build without Lean, such
  as `nix build` and `cargo install`, uses the cache.
- Rust owns process management (sway, wayvnc, and the programs of `launch`,
  which `src/launch.rs` finds by `SELLAITE_DESKTOP=<Id>` in `/proc/<pid>/environ`,
  waits for through sway IPC window events, and gives the Xwayland `DISPLAY`
  whose `/tmp/.X<n>-lock` holds sway's PID), the X11 client of
  `launch::Remapper` (x11rb), the Wayland protocol clients
  (virtual pointer and keyboard, screen capture, the ext-idle-notify-v1 watcher
  of both seats), the MCP server, the dashboard (HTTP, the WebSocket proxy to
  wayvnc), and the CLI (`clap`).
- Pause state lives in the desktop's runtime directory. The input tools and
  `launch` refuse while `paused` exists or the user has taken over.
  `runtime::transition` reads the files into a `pause::State`, applies
  `pause::step` and writes the changed files back, under a file lock that the
  dashboard, the CLI and the MCP processes share. `paused` holds
  `{"Reason", "ResumePending"}`; a file with other content counts as paused,
  with the content as the reason.
- Notes are a file queue in the same way: `runtime::add_note` writes each note
  to `notes/.<name>.tmp` and renames it to `notes/<name>` (the name starts
  with the time in nanoseconds), and `runtime::take_notes` reads the names in
  order, skips dot files, and returns a note only after removing its file. The
  MCP server is the only reader of its desktop's queue; `Server::call_tool`
  takes the notes after every tool call (and before `stop_desktop`, which
  removes the directory), appends them to the result's `content`, and drops
  `structuredContent` from that result, because Claude Code shows only
  `structuredContent` when a result has it. A cancelled call takes no notes.
  `mcp::watch_notes` announces a new note through `notifications/message`, once
  and without its text, after the client has set a log level of `notice` or
  lower.
- Every generated function that Rust calls lands in the same change with a
  theorem about a property its callers rely on, and with a `#assay` line in
  `audit/`. After building the Lean proofs, `make check` checks
  `.leanfran/rust/workspace/LeanRustGen/Embed` with leankeel using the six deny
  rules in `leankeel.toml`. It also checks that `.leanfran`, `leanfran.lock` and
  `leanfran.manifest.json` match the sources.

### `src/keymap.rs` (`pub mod model`)

`type` and `key` share one keymap layout (`keymap::source`, xkb keycodes 9
to 255, `keymap::CAPACITY` = 247 keys): the modifier keys `Shift_L`,
`Control_L`, `Alt_L` and `Super_L` with their `modifier_map` (evdev 1 to 4),
the named keys of `key` (`Delete` to `Print`, then `F1` to `F24`, evdev 5
to 40), and then one key per character of `keymap::layout piece`, which is
`slots (base ++ piece)`. `keymap::base` holds printable ASCII, `\n`, `\t`,
backspace and escape and stays a fixed prefix of every layout (the unit
test `the_layout_keeps_the_base_keys_in_place`), so only the characters
outside it are bound per piece. The key of each ASCII lowercase letter has
its capital on the second level (`key <K114> { [ U0061, U0041 ] };`), which
xkbcommon and Xwayland's xkbcomp both type `ALPHABETIC`, so `key` with
`shift+a` gives `A` and keeps Control and the other modifiers. `type`
presses keys with no modifier, so `a` stays `a`, and `A` keeps a one-level
key of its own, which `type` of `A` and `key` with `A` or `shift+A` press.
Other characters keep one level: the shifted
symbols of punctuation and digits depend on the layout, and their own
keys already type them. `SeatInput` uploads a keymap
only when its source differs from the last one, so ASCII text and every
chord except a non-ASCII character use one keymap that never changes.
X11 clients decode a key event with the keymap Xwayland holds when they
read it, so a keymap change while key events are in flight changes the
characters of those events; Wayland clients read keymaps and keys in order.
Xwayland also requires a compatibility map (`XkbCompileKeymapFromString`)
and falls back to its default US keymap without one; the modifier keys keep
interprets in the keymap that sway serializes for it. Rust calls `split`,
`slots` and `evdevKey`.

- `split cap text` cuts the text into pieces whose keymaps fit in `cap` keys
  (`keymap::chunks` passes the keys left after the reserved keys and
  `keymap::base`). Theorems: the pieces
  concatenate to the text (`flatten_split`), every piece is non-empty and
  needs at most `cap` keys (`split_fits`), and a piece ends only when its
  keymap is full and the next character is new to it (`split_chained`).
- `slots text` lists the distinct characters in order of first appearance.
  Theorems: no character appears twice (`slots_nodup`), and adding a
  character extends the slots by that character only when it is new
  (`slots_snoc`).
- `evdevKey slots c` gives the evdev code of `c`'s key. Theorems: a
  character of the text has a key exactly when it occurs in the text
  (`evdevKey_isSome`), and the key `k` of `c` is positive and slot `k - 1`
  holds `c` (`evdevKey_slot`), so distinct characters get distinct keys.
- `#assay` (`audit/Audit/Keymap.lean`) on `split`, `chunksFrom`, `slots`,
  `slotsFrom`, `evdevKey`, `position` and `positionFrom` covers 49 mutants.
  It reports 46 killed, 3 stillborn, and 0 holes, untested mutants,
  equivalent mutants or timeouts.
- Outside the audit: `keysym`, `levels`, `layout`, `named_key`, `char_key`
  and `source` in Rust, which place the keys and render the keymap as xkb text.
  The unit tests `the_layout_keeps_the_base_keys_in_place` and
  `keymap_names_unicode_control_named_and_modifier_keys` and the headless
  sway tests check them.

### `src/chord.rs` (`pub mod model`)

`key` parses `keys` such as `ctrl+l` or `alt+Tab` into a `chord::Key`: a
character (one character, or `Return`, `Tab`, `Escape`, `BackSpace`,
`space` and `plus`) presses that character's key of the shared layout, and
a named key presses its fixed key. It sends the modifier mask with
`zwp_virtual_keyboard_v1.modifiers`, presses and releases the key, and
clears the mask. Rust calls `chord`, `mask` and `Modifier.xkbName`.

- `chord text` splits the text on `+` (`pieces`) and gives the modifier
  parts and the last part as the key. Theorems: when it succeeds the parts
  joined with `+` give the text back and every part is non-empty and has no
  `+` (`chord_some`), and it fails exactly when a part is empty
  (`chord_none`). The `+` key is written `plus`.
- `mask mods` ORs the real-modifier bits (`Modifier.bit`: Shift 0, Control
  2, Mod1 3, Mod4 6). Theorems: bit `i` of the mask is set exactly when a
  modifier in the list has bit `i` (`testBit_mask`), distinct modifiers
  have distinct bits (`bit_injective`), and bit `m.bit` is the xkb real
  modifier named `m.xkbName` in the order Shift, Lock, Control, Mod1 to
  Mod5 (`bit_xkbName`). `keymap::source` writes `m.xkbName` in the
  `modifier_map` of each modifier key, so the mask and the keymap agree.
- `Chord::action` classifies the chord for the approval policy: a character
  without Control, Alt or Super, `ctrl+v` and `shift+Insert` enter text,
  `Return` and `space` activate the focused element with any modifiers, and
  `Return` with Control or Super submits a text field.
- `#assay` (`audit/Audit/Chord.lean`) on `chord`, `piecesFrom`, `pieces`,
  `mask`, `Modifier.bit` and `Modifier.xkbName` covers 59 mutants. It reports
  56 killed, 3 stillborn, and 0 holes, untested mutants, equivalent mutants or
  timeouts. The generator samples leading, trailing and repeated separators,
  which exercise the rejection of empty parts.
- Outside the audit: the modifier and key name tables in Rust (`modifier`,
  `named_key`), and the rest of `keymap::source`. The unit tests in `src/chord.rs`
  and `src/keymap.rs` and the headless sway test check them.

### `src/geometry.rs` (`pub mod model`)

Rust calls `inside`, `fits`, `around` and `between` through `inside`,
`Region::new`, `Region::around` and `path`.

- `inside` and `fits` say whether a point and a non-empty rectangle lie in the
  desktop (`inside_iff`, `fits_iff`); every point of a rectangle that fits is
  inside (`fits_inside`). `click`, `drag`, `scroll`, `move`, the edited
  coordinates of an approval and the `region` of `wait_for_stable_screen` use
  them.
- `around` widens a rectangle, whose origin can be negative, by a margin and
  cuts it to the desktop. The result fits (`around_fits`) and holds exactly the
  points of the desktop within the margin (`around_mem`).
- `between a b steps i` is step `i` of a drag along one axis. It starts at `a`
  (`between_start`), ends at `b` (`between_end`) and stays between them
  (`between_bounds`), so every step is inside the desktop (`between_inside`).
- `#assay` (`audit/Audit/Geometry.lean`) on `inside`, `fits`, `clip`, `around`
  and `between` covers 72 mutants. It reports 70 killed, 1 equivalent,
  1 stillborn, and 0 holes, untested mutants or timeouts.

### `src/pause.rs` (`pub mod model`)

`step state event` is the whole pause logic. `State` has the pause (`running`,
`paused`, `resuming`), `takeover`, `userActive`, `agentActive` and `agentUsed`
(the agent seat was active during a Take over). Events are Stop, Resume, Take
over, Give back, `orphaned` (the dashboard with the Take over died) and the
activity of both seats. Rust calls `step` and `idle`; `blocked` states when the
input tools refuse.

- A step from a blocked state unblocks the agent only when both seats are idle
  and no Take over is left (`step_unblocks`); a paused desktop stays paused
  without a Resume or a Give back (`paused_stays`).
- The user's input pauses, and so does input on the agent seat during a Take
  over (`user_input_pauses`); the agent's own input keeps the pause
  (`agent_input_keeps_pause`).
- `step_wellFormed`, `step_seats`, `step_takeover`, `step_agentUsed` and
  `step_pause` fix the other fields: an orphaned Take over ends in `paused`.
- `#assay` (`audit/Audit/Pause.lean`) on `step`, `settle`, `idle` and `blocked`
  covers 95 mutants. It reports all 95 killed.
- Outside the audit: the files of the state. The unit tests in `src/runtime.rs`
  apply every event to every state on disk and compare with `step`.

### `src/policy.rs` (`pub mod model`)

`decidePolicy intent domainAllowed action onFailure probe` returns `allow`,
`approve reason` or `refuse`. Rust gives it the declared intent, whether the
domain is allowed, what the input does (`entersText`, `activates`, `submits`)
and the lookup's result: `failed`, or the traits of the element
(`passwordField`, `textField`, `sensitiveButton`).

- A declared sensitive intent always asks, whatever the lookup says
  (`policy_declared`, `declared_none`, `declared_reason`).
- Otherwise a found element decides (`policy_found`, `detected_none`,
  `detected_reason`), and a password field gives the password reason
  (`detected_password`).
- After a failed lookup, input without a declared intent passes only under
  `allow` (`policy_allow_after_failure`, `policy_failed`).
- `#assay` (`audit/Audit/Policy.lean`) on `decidePolicy`, `declared` and
  `detected` covers 82 mutants. It reports 79 killed, 3 stillborn, and 0 holes,
  untested mutants, equivalent mutants or timeouts.
- Outside the audit: the AT-SPI2 roles and button names (`Element::traits` and
  `risky_button` in `src/approval.rs`) and `Chord::action`, which unit tests
  check.

## MCP calls and approvals

- `mcp::Server::serve` reads on a thread of its own, which answers everything
  but `tools/call`. The tools run one after another on the calling thread,
  because the kernel kills the desktop's processes when the thread that started
  them ends (`PR_SET_PDEATHSIG`). At the end of the input the queued calls
  still run.
- `call::Call` carries the cancellation and the progress of a call into every
  wait: `wait`, `wait_for_stable_screen`, `launch`, approvals, `type`, `drag`
  and repeated clicks. A cancelled call gets no response.
- `error::ToolError` pairs a message with a `Code`. A tool error returns both
  in `structuredContent`. `graphql::OperationError` maps them to the codes of
  the dashboard API.
- `approval::check` looks up the target only when the input enters text,
  activates or submits something, or an intent is declared. A drag looks up the
  release point and the press point. After the decision it compares the pixels
  of `watched_regions` (`screen::Frame`, the PPM output of grim) and looks up
  each target again.
- `approval_target.py --check` tells whether the accessibility bus answers,
  which `ApprovalTargets` reports.
- `launch` with `isolation: private` sets HOME to `home` in the runtime
  directory and `DBUS_SESSION_BUS_ADDRESS` to `disabled:`, because D-Bus clients
  without the variable look for a bus in other places.
- `diagnostics::debug` writes only with `--debug`. Leave tool arguments, typed
  text, tokens and queries out of it.

## Desktops, the dashboard and pause

- Each desktop has 2 seats. sway always creates `seat0` first and advertises
  it as the first `wl_seat`, and Chromium on Wayland binds only the first
  `wl_seat` (`WaylandSeat::Instantiate` returns once `connection->seat_` is
  set), so `seat0` is the agent seat (`desktop::AGENT_SEAT`), which gets the
  virtual pointer and keyboard of `SeatInput`, and `user`
  (`desktop::USER_SEAT`) is the user's seat. sway runs IPC commands such as
  `focus` on `seat0`, and a new window takes the focus of both seats.
- `user` also gets a `SeatInput` of its own when the desktop starts, which
  sends no input. wayvnc adds a pointer and keyboard to its seat for each VNC
  client and removes them when the client leaves; without the devices of
  sellaite, the first viewer gives `user` a pointer, sway draws its cursor
  over the window under it, and an approval of a target there that is pending
  at that moment is refused. With them, viewers that
  connect and leave do not change the screen.
- Each desktop is a runtime directory `/tmp/sel.<Id>`, or `sel.<Id>` in
  `SELLAITE_RUNTIME_ROOT` (`src/runtime.rs`),
  holding sway's sockets, `sellaite.json` (the MCP server's `Pid`, the size and
  `WaylandDisplay`), the wayvnc sockets `vnc.sock` (`--seat user`, for
  watching and for VNC clients whose input pauses the agent) and
  `vnc-control.sock` (`--seat seat0`, for Take over), the files `paused`,
  `user-idle` and `agent-seat-active`, and the `notes` directory. `init_root`
  refuses a root that is longer than 60 bytes, a symbolic link, someone else's
  or open to others (exit code 252). `sellaite dashboard start-dashboard` finds desktops by scanning these
  directories, so one dashboard serves every MCP server of the user.
- Each open dashboard tab queries `desktops` every second, and `/tmp` can hold
  many thousands of other entries, so `runtime::owned_dirs` keeps the desktop
  directories of its last scan and scans `/tmp` again only when its ctime
  changes. It keeps a scan only when `/tmp` had not changed for longer than the
  timestamp granularity (`DirStamp::is_settled`), so a desktop created right
  after a scan is never missed. The state and the liveness of every desktop
  are read on each query, and `runtime::live_dir` checks the directory of its
  Id without a scan.
- `src/idle.rs` binds `ext_idle_notifier_v1` (version 2 uses
  `get_input_idle_notification`) on both seats with a 1 second timeout.
  `resumed` and `idled` of a seat become the activity events of `pause::step`.
  Resume and Give back wait for idle when the user is active. Stop cancels a
  pending resume.
- `runtime::remove_stale` (run when `mcp serve-mcp` starts) removes a directory
  whose `sellaite.json` names a dead process, or that has no `sellaite.json`,
  is older than 60 s and has no Wayland socket that accepts a connection.
- `src/dashboard.rs` serves the dashboard, noVNC static files, the VNC
  WebSocket, and `GET /health` with axum. Its single API, `POST /api/graphql`,
  serves desktop queries and control, note and approval mutations from
  `src/graphql.rs`. A mutation returns its result or an `OperationError`. Every request checks Host and any configured Tailscale
  login. GraphQL requests and the WebSocket also require a matching Origin.
  The VNC WebSocket proxies to `vnc.sock` and parses the client's RFB
  messages (`client_message`): it drops input messages unless the connection
  owns the Take over, and sends the owner's input to its own RFB connection
  to `vnc-control.sock` (`control_vnc`, opened at the first owned input,
  replaying the last `SetEncodings` and requesting a 1x1 framebuffer update
  when extended mouse buttons `-316` are present so neatvnc enables 7-byte
  pointer events, its output discarded), so Take over input
  arrives on `seat0`.
  Export the schema with `cargo run --quiet -- schema get-sdl --output text`.
  `make check` verifies the export against `schema.graphql`.

## Conventions

- Edition 2024; `rustfmt.toml` pins `style_edition = "2024"`.
- The CLI follows the AWS CLI grammar: `sellaite <command> <subcommand>
  --kebab-case-parameter value`, no positional arguments, JSON output by
  default with PascalCase keys. Exit codes: 0 on success, 252 for a usage
  error, 254 when the target is missing (no running desktop with the given
  Id), 255 for any other failure.
- Commit messages, comments, test names and documentation are in English.
- `.github/workflows/actions.lock` pins every action. Regenerate it with
  `gh actions-lock --no-interactive` in the same commit as any `uses:` change,
  and confirm `gh actions-lock --verify` exits 0.

## Releasing

- `.github/workflows/release.yml` (`workflow_dispatch` on `master`, input
  `version_bump`: `patch`, `minor` or `major`) is the whole release. Its jobs:
  - `check` (read-only token): refuses an existing tag `v<version>`, commits
    the bump to `Cargo.toml` and `Cargo.lock` locally, runs
    `cargo publish --locked --dry-run`, and uploads the commit as a git
    bundle.
  - `tag` (`contents: write`, runs no build code): checks that the bundled
    commit is a child of the dispatched commit and changes only
    `Cargo.toml` and `Cargo.lock`, then pushes `master` and the annotated
    tag atomically.
  - `publish` (`id-token: write`): publishes the tag to crates.io through
    Trusted Publishing. crates.io trusts `release.yml` of this repository
    (no environment).
  - `github-release`: creates the GitHub Release with `--generate-notes`.
- When a job after the tag push fails, use "Re-run failed jobs" on the
  release run.

## Testing headless sway

- The integration tests set `SELLAITE_RUNTIME_ROOT` to a directory of the test
  process (`common::runtime_root`), which it removes when it exits. Start
  sellaite through `common::sellaite`.
- The tests start headless sway (`WLR_BACKENDS=headless`), which needs no
  display.
- Put `XDG_RUNTIME_DIR` under a short path (`mktemp -d /tmp/sel.XXXX`): the
  Wayland socket path is limited to 108 bytes and sway fails to start with a
  long runtime directory.
- `tests/two_seats.rs` drives the real path: it starts `sellaite mcp serve-mcp`,
  opens two `foot` terminals in the desktop, clicks, types and presses keys
  through MCP, and checks with `swaymsg -t get_seats` that `user` keeps its
  focus. `ctrl+l` and `Return` must arrive in the agent's terminal as `^L`
  and a newline, and `alt+Tab`, bound in sway to `focus left`, must move
  only the agent seat's focus. `Shift+a`, `shift+a`, `a`, `A` and `shift+A`
  must then arrive as `AAaAA`. `nix build`
  runs it in the sandbox, so `nativeCheckInputs` carries `sway-unwrapped`,
  `grim` and `foot`, and `FONTCONFIG_FILE` points at a fixed font set.
- `tests/launch.rs` launches foot with `wait_for_window`, checks that the
  window, and a second one launched after it, has the agent seat's focus, types a command and presses `Return`
  with no sleep, and checks that `stop_desktop` ends foot, its shell and an
  orphaned `sleep`. Typing without the window wait loses the text, and the
  stop check fails when `stop_desktop` signals only the direct children.
- `tests/launch.rs` also checks that `launch` with `wait_for_window` answers
  when the program exits but leaves a process without the marker that holds the
  pipe of `launch.log`. It fails when `launch` joins the log pump.
- `tests/launch.rs` also launches `xterm` with `wait_for_window` and checks
  that the X11 window maps with class `XTerm` and the agent seat's focus,
  and that its `DISPLAY` is the Xwayland display whose `/tmp/.X<n>-lock`
  holds the desktop's sway PID, not the `DISPLAY` of the MCP server. xterm
  runs `cat` into a file; the test types `discarded`, presses `ctrl+u`,
  types printable ASCII with shifted symbols, presses `Shift+a`, `shift+a`,
  `a`, `A` and `shift+A` (`AAaAA`) and `Return` with no
  sleep, and checks that the file holds exactly the text and a newline, and
  that `type` and `key` refuse characters outside `keymap::base` while the
  X11 window has the agent seat's focus. It fails when `launch` does not set
  `DISPLAY`, with the keymaps of `type` that bound no modifier keys
  (Xwayland rejects them and xterm reads the US layout), and when `layout`
  puts the piece before `keymap::base`, so that each call rebinds the keys
  the previous call pressed (`discarded` and `ctrl+u` then arrive as other
  characters), and when the letter keys have no Shift level (`Shift+a` then
  arrives as `a`). It is skipped only when `Xwayland` is not on `PATH`. The devShell and `nativeCheckInputs` carry
  `xwayland` and `xterm`.
- `tests/dashboard.rs` checks pause end to end: stale runtime directories
  are removed when `mcp serve-mcp` starts, the agent's `click`, `type` and `key`
  leave `user` idle, a raw RFB client on `vnc.sock` that only connects does
  not pause, its pointer event pauses the agent, the input tools then return
  the pause error, `screenshot` and `wait_for_stable_screen` fail during a Take
  over, and the dashboard's Resume and Stop work (and refuse a
  foreign `Origin` or `Host`). It fails when the agent's devices are bound to
  `user`, when the watcher watches only `seat0`, and when the pause check is
  removed. A resume requested while `user` is active, or a Give back right
  after the owner's input on `seat0`, stays
  queued only while the user's input keeps arriving within the 1 s idle
  timeout, which a loaded host cannot promise, so the test waits for the
  watcher to rewrite `paused` (a new inode) after its pointer event, and
  starts the step again, up to 20 times, when the queued resume ran because
  the seat idled. `nix build` runs it too, so `nativeCheckInputs` carries `wayvnc`
  and the build sets `SELLAITE_NOVNC_DIR`.
- `tests/dashboard.rs` also connects a Wayland client of its own
  (`tests/first_seat`) that binds only the first `wl_seat`, as Chromium does,
  maps a toplevel and records button and key presses. It checks that the
  client's seat is `seat0`, that the agent's `click` and `type` reach it, that
  after Take over the owner's pointer and key events sent through the
  dashboard reach it and a spectator tab's do not, and that the agent's
  `click` reaches it again after Give back. It fails with the agent's devices
  on a seat other than the first and when the dashboard sends the owner's
  input to `vnc.sock`.
- `tests/dashboard.rs` also checks notes: with two desktops running, notes
  sent through `sellaite desktop create-note` (text and `file://`) and the
  dashboard arrive in order with the next tool call of their desktop only, a
  second call gets none, a refused (paused) `click`, a `screenshot` and
  `stop_desktop` carry the notes sent before them, a `launch` result with
  notes has no `structuredContent`, and a foreign `Origin`,
  an empty note and an unknown Id are refused (403, a GraphQL error, and CLI exit codes 252 and 254). It
  fails when a taken note is not removed, when error results get no notes, and
  when `stop_desktop` does not take the notes before the desktop stops.
- `tests/tools.rs` checks with the first-seat client that `count`, `scroll` and
  `drag` arrive as the expected events and that `sellaite desktop pause-desktop`
  during a `drag` brings the pointer back before the release. It also checks the
  runtime root, `--debug`, the environment of a private `launch`, `region` and
  `max_changed_pixels` on a blinking screen, and that `ping`, the note message
  and the cancellation work while `launch` waits for a window.
- `tests/tools.rs` also starts sellaite in a directory with a `json.py` and
  checks that the AT-SPI2 probe does not import it. It fails without `python3 -I`.
- `tests/dashboard.rs` also checks approvals: `click` and `type` with a
  risky intent wait for the dashboard's approve, edit or reject, and an
  approval whose target changes is refused with "input target changed
  during approval". `Return`, `space` and `ctrl+Return` on a Send button and a
  `drag` onto one wait as well. A change away from the target keeps an approval
  and one around it does not. A stub `timeout` with an exit status checks the 3
  values of `SELLAITE_APPROVAL_PROBE_FAILURE`. It checks that `user` has a pointer before any VNC
  client connects, and connects a viewer to `vnc.sock` while the first
  approval is pending.
- `tests/dashboard.rs` also checks approval in an X11 window: it launches
  `xterm`, whose sway view has no `app_id`, with a stub `timeout` that returns
  a `push button` named `Send` as the AT-SPI2 target, and checks that an
  undeclared `click` on it and a `click` with `intent: send` both wait for a
  dashboard decision whose `Application` is the WM_CLASS class `XTerm`. It
  fails when `approval::Window` requires `app_id`, because the
  window is then not found: the undeclared click runs without approval and
  the declared one returns `approval requires a unique accessible target`. It
  is skipped only when `Xwayland` is not on `PATH`.
- `tests/dashboard_access.rs` needs no desktop: it checks that with
  `--public-origins` and `--allowed-logins` a request without an allowed
  `Tailscale-User-Login`, from a foreign `Host` or with a foreign `Origin` gets
  403 (loopback included), that an authorized GraphQL request reaches body extraction, and
  that `--public-origins` without `--allowed-logins` is a usage error. It fails
  when the login check is removed.
- The flake uses `sway-unwrapped`: the nixpkgs `sway` wrapper starts
  `dbus-run-session`, which fails where no D-Bus daemon is installed. Its
  wlroots 0.20.3 includes the upstream fix, which maps
  an X11 surface when its first buffer arrives before the X11
  `WL_SURFACE_SERIAL` message.
- For a sway without that patch, `launch::Remapper` recovers such a window
  while `launch` waits for a window (with `wait_for_window`, and in the
  60 s focus watch without it). Once the desktop's Xwayland runs (a process
  `Xwayland` with the display in its arguments; sway starts it lazily, so
  the remapper never connects first), it checks the top-level windows every
  250 ms after a 500 ms grace. A window that is viewable, not
  override-redirect, owned by the launched process tree (XRes client PID,
  else `_NET_WM_PID`) and absent from the `window` fields of the xwayland
  nodes of `get_tree` for 500 ms is unmapped and mapped again, which gives
  it a new wl_surface. The check repeats until the deadline.
