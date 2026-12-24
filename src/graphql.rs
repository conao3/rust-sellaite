use std::path::{Path, PathBuf};

use async_graphql::{
    ComplexObject, Context, EmptySubscription, Enum, InputObject, Object, Schema, SimpleObject,
    Union,
};
use serde::{Deserialize, Serialize};

use crate::error::{Code, ToolError};
use crate::{approval, dashboard::SharedControl, runtime};

pub(crate) struct Connection(pub String);

pub type DashboardSchema = Schema<Query, Mutation, EmptySubscription>;

pub fn schema() -> DashboardSchema {
    schema_with_control(SharedControl::default())
}

pub(crate) fn schema_with_control(control: SharedControl) -> DashboardSchema {
    Schema::build(Query, Mutation, EmptySubscription)
        .data(control)
        .limit_depth(12)
        .limit_complexity(200)
        .finish()
}

#[derive(Serialize, SimpleObject)]
#[serde(rename_all = "PascalCase")]
#[graphql(complex)]
pub struct Desktop {
    id: String,
    width: Option<u32>,
    height: Option<u32>,
    pid: Option<u32>,
    paused: bool,
    taking_over: bool,
    paused_reason: Option<String>,
    resume_pending: bool,
    user_seat_idle: bool,
    pending_approval: Option<Approval>,
    pending_notes: usize,
    /// How long the oldest pending note has waited for the agent's next tool call
    oldest_note_seconds: Option<u64>,
}

#[derive(Serialize, Deserialize, SimpleObject)]
#[serde(rename_all = "PascalCase")]
struct Approval {
    id: String,
    tool: String,
    reason: String,
    domain: Option<String>,
    target: Target,
    /// Absent when the element is unknown and the window stands for it
    bounds: Option<Bounds>,
    /// Where the pointer presses
    x: Option<u32>,
    y: Option<u32>,
    /// Where a drag releases the button
    to_x: Option<u32>,
    to_y: Option<u32>,
    /// The chord of `key`, absent for password fields
    keys: Option<String>,
}

#[derive(Serialize, Deserialize, SimpleObject)]
#[serde(rename_all = "PascalCase")]
struct Target {
    application: String,
    window: String,
    role: String,
    name: String,
}

#[derive(Serialize, Deserialize, SimpleObject)]
#[serde(rename_all = "PascalCase")]
struct Bounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Desktop {
    pub fn read(id: &str, dir: &Path) -> Self {
        let _ = runtime::clear_orphaned_takeover(dir);
        let state = runtime::read_state(dir);
        let paused_reason = runtime::paused(dir);
        Self {
            id: id.to_owned(),
            width: state.as_ref().map(|s| s.width),
            height: state.as_ref().map(|s| s.height),
            pid: state.as_ref().map(|s| s.pid),
            paused: paused_reason.is_some(),
            taking_over: runtime::taking_over(dir),
            resume_pending: runtime::resume_pending(dir),
            paused_reason,
            user_seat_idle: runtime::user_idle(dir),
            pending_approval: crate::approval::pending(dir)
                .and_then(|value| serde_json::from_value(value).ok()),
            pending_notes: runtime::pending_notes(dir),
            oldest_note_seconds: runtime::oldest_note_age(dir).map(|age| age.as_secs()),
        }
    }

    pub fn list() -> Vec<Self> {
        runtime::live_desktops()
            .iter()
            .map(|(id, dir, _)| Self::read(id, dir))
            .collect()
    }
}

#[ComplexObject]
impl Desktop {
    async fn owns_takeover(&self, ctx: &Context<'_>) -> bool {
        let Some(connection) = ctx.data_opt::<Connection>() else {
            return false;
        };
        ctx.data_unchecked::<SharedControl>()
            .lock()
            .await
            .owns(&self.id, &connection.0)
    }
}

pub struct Query;

#[Object]
impl Query {
    async fn desktops(&self) -> Vec<Desktop> {
        Desktop::list()
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Enum)]
enum ApprovalAction {
    Approve,
    Reject,
    Edit,
}

#[derive(InputObject)]
struct ApprovalDecision {
    action: ApprovalAction,
    x: Option<u32>,
    y: Option<u32>,
    text: Option<String>,
}

pub struct Mutation;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Enum)]
enum OperationErrorCode {
    /// The Id, the text or the decision is not valid
    InvalidArgument,
    /// No running desktop has the Id
    NoSuchDesktop,
    /// Another connection controls the desktop, this connection cannot take or
    /// give back control, or the desktop is taken over
    TakeoverConflict,
    /// The approval was decided, cancelled or timed out
    ApprovalNotPending,
    /// The dashboard could not carry out the operation
    Failed,
}

#[derive(SimpleObject)]
struct OperationError {
    code: OperationErrorCode,
    message: String,
}

impl OperationError {
    fn new(code: OperationErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn conflict(message: String) -> Self {
        Self::new(OperationErrorCode::TakeoverConflict, message)
    }
}

impl From<String> for OperationError {
    fn from(message: String) -> Self {
        Self::new(OperationErrorCode::Failed, message)
    }
}

impl From<ToolError> for OperationError {
    fn from(error: ToolError) -> Self {
        let code = match error.code {
            Code::InvalidArgument => OperationErrorCode::InvalidArgument,
            Code::ApprovalNotPending => OperationErrorCode::ApprovalNotPending,
            _ => OperationErrorCode::Failed,
        };
        Self::new(code, error.message)
    }
}

#[derive(Union)]
#[allow(clippy::large_enum_variant)]
enum DesktopResult {
    Desktop(Desktop),
    Error(OperationError),
}

#[derive(SimpleObject)]
struct ApprovalDecided {
    request_id: String,
}

#[derive(Union)]
enum ApprovalResult {
    Decided(ApprovalDecided),
    Error(OperationError),
}

fn desktop_dir(id: &str) -> Result<PathBuf, OperationError> {
    if !runtime::is_id(id) {
        return Err(OperationError::new(
            OperationErrorCode::InvalidArgument,
            "invalid desktop Id",
        ));
    }
    runtime::live_dir(id)
        .ok_or_else(|| OperationError::new(OperationErrorCode::NoSuchDesktop, "no such desktop"))
}

/// The desktop after an operation on it.
fn desktop_after(
    id: &str,
    operation: impl FnOnce(&Path) -> Result<(), OperationError>,
) -> DesktopResult {
    let result = desktop_dir(id).and_then(|dir| {
        operation(&dir)?;
        Ok(Desktop::read(id, &dir))
    });
    match result {
        Ok(desktop) => DesktopResult::Desktop(desktop),
        Err(error) => DesktopResult::Error(error),
    }
}

fn connection<'a>(ctx: &Context<'a>) -> &'a str {
    ctx.data_opt::<Connection>()
        .map_or("", |connection| connection.0.as_str())
}

#[Object]
impl Mutation {
    async fn pause_desktop(&self, id: String) -> DesktopResult {
        desktop_after(&id, |dir| {
            Ok(runtime::pause(
                dir,
                "the user pressed Stop in the dashboard",
            )?)
        })
    }

    async fn resume_desktop(&self, ctx: &Context<'_>, id: String) -> DesktopResult {
        let _control = ctx.data_unchecked::<SharedControl>().lock().await;
        desktop_after(&id, |dir| {
            let _ = runtime::clear_orphaned_takeover(dir);
            if runtime::taking_over(dir) {
                return Err(OperationError::conflict(
                    runtime::TAKING_OVER_REASON.to_owned(),
                ));
            }
            Ok(runtime::resume(dir)?)
        })
    }

    async fn take_over_desktop(&self, ctx: &Context<'_>, id: String) -> DesktopResult {
        let mut control = ctx.data_unchecked::<SharedControl>().lock().await;
        desktop_after(&id, |dir| {
            control
                .take(&id, dir, connection(ctx))
                .map_err(OperationError::conflict)
        })
    }

    async fn give_back_desktop(&self, ctx: &Context<'_>, id: String) -> DesktopResult {
        let mut control = ctx.data_unchecked::<SharedControl>().lock().await;
        desktop_after(&id, |dir| {
            control
                .release(&id, dir, connection(ctx))
                .map_err(OperationError::conflict)
        })
    }

    async fn create_note(&self, id: String, text: String) -> DesktopResult {
        desktop_after(&id, |dir| {
            runtime::check_note(&text).map_err(|message| {
                OperationError::new(OperationErrorCode::InvalidArgument, message)
            })?;
            runtime::add_note(dir, &text)?;
            Ok(())
        })
    }

    async fn decide_approval(
        &self,
        id: String,
        request_id: String,
        decision: ApprovalDecision,
    ) -> ApprovalResult {
        match decide(&id, &request_id, decision) {
            Ok(()) => ApprovalResult::Decided(ApprovalDecided { request_id }),
            Err(error) => ApprovalResult::Error(error),
        }
    }
}

fn decide(id: &str, request_id: &str, decision: ApprovalDecision) -> Result<(), OperationError> {
    let dir = desktop_dir(id)?;
    let decision = match (decision.action, decision.x, decision.y, decision.text) {
        (ApprovalAction::Approve, None, None, None) => approval::Decision::Approve,
        (ApprovalAction::Reject, None, None, None) => approval::Decision::Reject,
        (ApprovalAction::Edit, Some(x), Some(y), None) => approval::Decision::EditClick { x, y },
        (ApprovalAction::Edit, None, None, Some(text)) => approval::Decision::EditType { text },
        _ => {
            return Err(OperationError::new(
                OperationErrorCode::InvalidArgument,
                "invalid approval decision",
            ));
        }
    };
    Ok(approval::decide(&dir, request_id, &decision)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_status_reads_pause_idle_and_notes_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        runtime::pause(dir.path(), "paused for review").unwrap();
        runtime::seat_event(dir.path(), crate::pause::Event::UserIdle, "").unwrap();
        runtime::add_note(dir.path(), "review this").unwrap();

        let desktop = Desktop::read("Ab1234", dir.path());
        assert_eq!(desktop.id, "Ab1234");
        assert!(desktop.paused);
        assert_eq!(desktop.paused_reason.as_deref(), Some("paused for review"));
        assert!(desktop.user_seat_idle);
        assert_eq!(desktop.pending_notes, 1);
        assert!(!desktop.resume_pending);
        assert!(
            desktop
                .oldest_note_seconds
                .is_some_and(|seconds| seconds < 60)
        );
    }
}
