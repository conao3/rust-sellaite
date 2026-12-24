use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::error::{Code, ToolError};

const POLL: Duration = Duration::from_millis(50);
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

/// The MCP client's end of standard output. The reader and the executor both
/// write to it, one whole message at a time.
#[derive(Clone)]
pub struct Output(Arc<Mutex<Box<dyn Write + Send>>>);

impl Output {
    pub fn new(writer: impl Write + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Box::new(writer))))
    }

    pub fn send(&self, message: &Value) -> std::io::Result<()> {
        let mut writer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        writeln!(writer, "{message}")?;
        writer.flush()
    }
}

struct Progress {
    output: Output,
    token: Value,
    reported: Option<Instant>,
}

/// One running tool call: whether the client cancelled it, and where its
/// progress goes.
#[derive(Default)]
pub struct Call {
    started: Option<Instant>,
    cancelled: Arc<AtomicBool>,
    progress: Option<Progress>,
}

impl Call {
    pub fn new(cancelled: Arc<AtomicBool>, progress: Option<(Output, Value)>) -> Self {
        Self {
            started: None,
            cancelled,
            progress: progress.map(|(output, token)| Progress {
                output,
                token,
                reported: None,
            }),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<(), ToolError> {
        if self.is_cancelled() {
            return Err(ToolError::new(
                Code::Cancelled,
                "the client cancelled the call",
            ));
        }
        Ok(())
    }

    /// Reports the milliseconds waited so far, at most once a second. MCP
    /// requires every report of a call to be greater than the one before.
    pub fn report(&mut self, what: &str, total: Duration) {
        let started = *self.started.get_or_insert_with(Instant::now);
        let Some(progress) = &mut self.progress else {
            return;
        };
        if progress
            .reported
            .is_some_and(|at| at.elapsed() < PROGRESS_INTERVAL)
        {
            return;
        }
        progress.reported = Some(Instant::now());
        let elapsed = started.elapsed().as_millis() as u64;
        let _ = progress.output.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": progress.token,
                "progress": elapsed,
                "total": (total.as_millis() as u64).max(elapsed),
                "message": what,
            }
        }));
    }

    pub fn sleep(&mut self, duration: Duration, what: &str) -> Result<(), ToolError> {
        let deadline = Instant::now() + duration;
        loop {
            self.check()?;
            self.report(what, duration);
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(POLL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_call_stops_sleeping() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut call = Call::new(Arc::clone(&cancelled), None);
        assert_eq!(call.sleep(Duration::from_millis(1), "waiting"), Ok(()));
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            cancelled.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let error = call.sleep(Duration::from_secs(60), "waiting").unwrap_err();
        assert_eq!(error.code, Code::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(10));
        canceller.join().unwrap();
    }
}
