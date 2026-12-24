use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Writes a line to standard error when `--debug` is on. Callers leave out
/// tokens, tool arguments, typed text and note text.
pub fn debug(message: impl FnOnce() -> String) {
    if ENABLED.load(Ordering::Relaxed) {
        eprintln!("sellaite: debug: {}", message());
    }
}
