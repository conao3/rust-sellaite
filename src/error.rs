use serde::Serialize;

/// What went wrong in a tool call, for clients that branch on the failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Code {
    InvalidArgument,
    UnknownTool,
    NoDesktop,
    DesktopRunning,
    Paused,
    TakenOver,
    Cancelled,
    TimedOut,
    ApprovalRejected,
    ApprovalTimedOut,
    ApprovalCancelled,
    ApprovalNotPending,
    TargetUnavailable,
    TargetChanged,
    ProbeFailed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolError {
    pub code: Code,
    pub message: String,
}

impl ToolError {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::InvalidArgument, message)
    }

    pub fn paused(reason: &str) -> Self {
        Self::new(
            Code::Paused,
            format!(
                "the user paused the agent ({reason}); do not retry until the user resumes it from the sellaite dashboard"
            ),
        )
    }
}

impl From<String> for ToolError {
    fn from(message: String) -> Self {
        Self::new(Code::Failed, message)
    }
}

impl From<&str> for ToolError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
