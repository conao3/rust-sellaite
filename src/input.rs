use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use crate::chord::{Chord, Key};
use crate::error::ToolError;
use crate::{geometry, keymap};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const KEYMAP_FORMAT_XKB_V1: u32 = 1;
// What libinput reports for one detent of a wheel, which clients turn into
// lines or pixels.
const NOTCH: f64 = 15.0;
// Within the double-click interval of every toolkit, and long enough that
// each click is an event of its own.
const CLICK_INTERVAL: Duration = Duration::from_millis(60);
const DRAG_STEP: Duration = Duration::from_millis(10);
const DRAG_STEP_PIXELS: u32 = 16;
const MAX_DRAG_STEPS: u32 = 60;
const KEY_PRESSED: u32 = 1;
const KEY_RELEASED: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "middle" => Ok(Self::Middle),
            other => Err(format!(
                "unknown button {other:?}; use left, right or middle"
            )),
        }
    }

    fn code(self) -> u32 {
        match self {
            Self::Left => BTN_LEFT,
            Self::Right => BTN_RIGHT,
            Self::Middle => BTN_MIDDLE,
        }
    }
}

#[derive(Default)]
struct State {
    seats: Vec<(WlSeat, Option<String>)>,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Name { name } = event
            && let Some(entry) = state.seats.iter_mut().find(|(s, _)| s == seat)
        {
            entry.1 = Some(name);
        }
    }
}

macro_rules! ignore_events {
    ($($proxy:ty),*) => {
        $(impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as wayland_client::Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        })*
    };
}

ignore_events!(
    ZwlrVirtualPointerManagerV1,
    ZwlrVirtualPointerV1,
    ZwpVirtualKeyboardManagerV1,
    ZwpVirtualKeyboardV1
);

pub struct SeatInput {
    queue: EventQueue<State>,
    state: State,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    width: u32,
    height: u32,
    epoch: Instant,
    chars: Vec<char>,
    uploaded: Option<String>,
}

impl SeatInput {
    pub fn connect(
        socket: &Path,
        seat_name: &str,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let stream = UnixStream::connect(socket)
            .map_err(|e| format!("cannot connect to {}: {e}", socket.display()))?;
        let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let mut state = State::default();
        for global in globals.contents().clone_list() {
            if global.interface == "wl_seat" {
                let seat: WlSeat =
                    globals
                        .registry()
                        .bind(global.name, global.version.min(8), &qh, ());
                state.seats.push((seat, None));
            }
        }
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        let seat = state
            .seats
            .iter()
            .find(|(_, name)| name.as_deref() == Some(seat_name))
            .map(|(seat, _)| seat.clone())
            .ok_or_else(|| format!("the compositor has no seat named {seat_name:?}"))?;
        let pointer_manager: ZwlrVirtualPointerManagerV1 = globals
            .bind(&qh, 1..=2, ())
            .map_err(|e| format!("zwlr_virtual_pointer_manager_v1: {e}"))?;
        let keyboard_manager: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|e| format!("zwp_virtual_keyboard_manager_v1: {e}"))?;
        let pointer = pointer_manager.create_virtual_pointer(Some(&seat), &qh, ());
        let keyboard = keyboard_manager.create_virtual_keyboard(&seat, &qh, ());
        let mut input = Self {
            queue,
            state,
            pointer,
            keyboard,
            width,
            height,
            epoch: Instant::now(),
            chars: keymap::base(),
            uploaded: None,
        };
        input.sync()?;
        Ok(input)
    }

    fn time(&self) -> u32 {
        self.epoch.elapsed().as_millis() as u32
    }

    fn sync(&mut self) -> Result<(), String> {
        self.queue
            .roundtrip(&mut self.state)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn motion(&mut self, (x, y): (u32, u32)) -> Result<(), String> {
        if !geometry::inside((self.width, self.height), (x, y)) {
            return Err(format!(
                "({x}, {y}) is outside the {}x{} desktop",
                self.width, self.height
            ));
        }
        self.pointer
            .motion_absolute(self.time(), x, y, self.width, self.height);
        self.pointer.frame();
        Ok(())
    }

    fn button(&mut self, button: Button, state: ButtonState) {
        self.pointer.button(self.time(), button.code(), state);
        self.pointer.frame();
    }

    pub fn move_to(&mut self, point: (u32, u32)) -> Result<(), String> {
        self.motion(point)?;
        self.sync()
    }

    /// Clicks `count` times, and checks `should_stop` before each click after
    /// the first.
    pub fn click(
        &mut self,
        point: (u32, u32),
        button: Button,
        count: u32,
        mut should_stop: impl FnMut() -> Result<(), ToolError>,
    ) -> Result<(), ToolError> {
        self.motion(point)?;
        for click in 0..count {
            if click > 0 {
                self.sync()?;
                std::thread::sleep(CLICK_INTERVAL);
                should_stop()?;
            }
            self.button(button, ButtonState::Pressed);
            self.button(button, ButtonState::Released);
        }
        Ok(self.sync()?)
    }

    /// Turns the wheel by whole notches: right and down are positive.
    pub fn scroll(&mut self, point: (u32, u32), (dx, dy): (i32, i32)) -> Result<(), String> {
        self.motion(point)?;
        for (axis, notches) in [(Axis::HorizontalScroll, dx), (Axis::VerticalScroll, dy)] {
            for _ in 0..notches.unsigned_abs() {
                let step = notches.signum();
                let time = self.time();
                self.pointer.axis_source(AxisSource::Wheel);
                self.pointer
                    .axis_discrete(time, axis, NOTCH * f64::from(step), step);
                self.pointer.frame();
            }
        }
        self.sync()
    }

    /// Drags along a straight path. When `should_stop` fails, the pointer goes
    /// back to `from` before the button is released, so the drag drops nothing
    /// at `to`.
    pub fn drag(
        &mut self,
        from: (u32, u32),
        to: (u32, u32),
        button: Button,
        mut should_stop: impl FnMut() -> Result<(), ToolError>,
    ) -> Result<(), ToolError> {
        let distance = from.0.abs_diff(to.0).max(from.1.abs_diff(to.1));
        let steps = (distance / DRAG_STEP_PIXELS).clamp(2, MAX_DRAG_STEPS);
        let path = geometry::path(from, to, steps);
        self.motion(from)?;
        self.button(button, ButtonState::Pressed);
        let mut dragged = self.sync().map_err(ToolError::from);
        for point in path {
            if dragged.is_err() {
                break;
            }
            std::thread::sleep(DRAG_STEP);
            dragged = should_stop().and_then(|()| Ok(self.move_to(point)?));
        }
        if dragged.is_ok() {
            std::thread::sleep(DRAG_STEP);
            dragged = should_stop();
        }
        if dragged.is_err() {
            let _ = self.motion(from);
        }
        self.button(button, ButtonState::Released);
        let released = self.sync();
        dragged?;
        Ok(released?)
    }

    /// Types the text and checks `should_stop` before each character, which
    /// gets the number of characters typed so far.
    pub fn type_text(
        &mut self,
        text: &str,
        mut should_stop: impl FnMut(usize) -> Result<(), ToolError>,
    ) -> Result<(), ToolError> {
        if text.is_empty() {
            return Ok(());
        }
        let chars: Vec<char> = text.chars().collect();
        let mut typed = 0usize;
        for chunk in keymap::chunks(&chars) {
            should_stop(typed)?;
            self.chars = keymap::layout(&chunk);
            self.upload_keymap()?;
            for c in &chunk {
                should_stop(typed)?;
                let key =
                    keymap::char_key(&self.chars, *c).ok_or_else(|| format!("no key for {c:?}"))?;
                let time = self.time();
                self.keyboard.key(time, key, KEY_PRESSED);
                self.keyboard.key(time, key, KEY_RELEASED);
                self.sync()?;
                typed += 1;
            }
        }
        Ok(())
    }

    pub fn key(&mut self, chord: &Chord) -> Result<(), String> {
        let key = match &chord.key {
            Key::Char(c) => {
                if !self.chars.contains(c) {
                    self.chars = keymap::layout(&[*c]);
                }
                self.upload_keymap()?;
                keymap::char_key(&self.chars, *c)
            }
            Key::Named(keysym) => {
                self.upload_keymap()?;
                keymap::named_key(keysym)
            }
        }
        .ok_or_else(|| "no key for the chord".to_string())?;
        let time = self.time();
        self.keyboard.modifiers(chord.mask, 0, 0, 0);
        self.keyboard.key(time, key, KEY_PRESSED);
        self.keyboard.key(time, key, KEY_RELEASED);
        self.keyboard.modifiers(0, 0, 0, 0);
        self.sync()
    }

    fn upload_keymap(&mut self) -> Result<(), String> {
        let source = keymap::source(&self.chars);
        if self.uploaded.as_ref() == Some(&source) {
            return Ok(());
        }
        let fd = keymap_fd(&source)?;
        self.keyboard
            .keymap(KEYMAP_FORMAT_XKB_V1, fd.as_fd(), source.len() as u32 + 1);
        self.uploaded = Some(source);
        self.sync()
    }
}

fn keymap_fd(source: &str) -> Result<OwnedFd, String> {
    let fd = unsafe { libc::memfd_create(c"sellaite-keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut file = std::fs::File::from(fd);
    file.write_all(source.as_bytes())
        .and_then(|()| file.write_all(&[0]))
        .map_err(|e| format!("cannot write the keymap: {e}"))?;
    Ok(OwnedFd::from(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek};

    #[test]
    fn button_names_map_to_linux_input_codes() {
        for (name, code) in [("left", 0x110), ("right", 0x111), ("middle", 0x112)] {
            assert_eq!(Button::parse(name).unwrap().code(), code);
        }
        assert!(Button::parse("scroll").is_err());
    }

    #[test]
    fn keymap_fd_contains_source_and_nul_terminator() {
        let mut file = std::fs::File::from(keymap_fd("xkb_keymap {};").unwrap());
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"xkb_keymap {};\0");
    }
}
