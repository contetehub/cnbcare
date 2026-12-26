//! Staff RBAC policy for `/hub/*` social routes and `/hub/rpc` operation groups.
//!
//! Deny-by-default: any unknown `op` is rejected with HTTP 422 before forwarding to
//! `hub-connectors`.

use crm_contracts::{require, require_any, ActionContext, Permission};
use serde_json::Value;

use crate::error::{HubSocialError, SocialResult};

/// Read channel state, inbox threads, conversation history, outbox queue, and chat photos.
pub const INBOX_READ_PERMS: &[Permission] = &[
    Permission::CrmTaskRead,
    Permission::AppointmentRead,
    Permission::PatientRead,
    Permission::AdminAccounts,
    Permission::AdminAgents,
];

/// Reply to customers, sync/fetch messages, resolve pending sends, and trigger the FB sandbox.
pub const INBOX_WRITE_PERMS: &[Permission] = &[
    Permission::CrmActivityWrite,
    Permission::AppointmentWrite,
    Permission::PatientWrite,
];

/// Connect, disconnect, rename, or configure channels and platform tokens (Owner / Manager).
pub const CHANNEL_ADMIN_PERMS: &[Permission] =
    &[Permission::AdminAccounts, Permission::AdminAgents];

/// Link or unlink a chat conversation with a patient record.
pub const CRM_LINK_WRITE_PERMS: &[Permission] =
    &[Permission::PatientWrite, Permission::AppointmentWrite];

/// Classification of one `/hub/rpc` operation for RBAC and audit logging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcOpGroup {
    InboxRead,
    InboxWrite,
    ChannelAdmin,
}

impl RpcOpGroup {
    pub const fn permissions(self) -> &'static [Permission] {
        match self {
            Self::InboxRead => INBOX_READ_PERMS,
            Self::InboxWrite => INBOX_WRITE_PERMS,
            Self::ChannelAdmin => CHANNEL_ADMIN_PERMS,
        }
    }

    pub const fn is_admin_mutation(self) -> bool {
        matches!(self, Self::ChannelAdmin)
    }
}

/// Authorize read access to `/hub/state` and `/hub/photo`.
pub fn require_inbox_read(ctx: &ActionContext) -> SocialResult<()> {
    require_any(ctx, INBOX_READ_PERMS)?;
    Ok(())
}

/// Authorize reading CRM links (`GET /hub/crm-link`).
pub fn require_crm_link_read(ctx: &ActionContext) -> SocialResult<()> {
    require(ctx, Permission::PatientRead)?;
    Ok(())
}

/// Authorize writing CRM links (`POST /hub/crm-link`).
pub fn require_crm_link_write(ctx: &ActionContext) -> SocialResult<()> {
    require_any(ctx, CRM_LINK_WRITE_PERMS)?;
    Ok(())
}

/// Authorize booking an appointment from a chat thread (`POST /hub/crm-book`).
pub fn require_crm_book(ctx: &ActionContext) -> SocialResult<()> {
    require(ctx, Permission::AppointmentWrite)?;
    Ok(())
}

/// Authorize pushing a clinical photo to a linked chat thread (`POST /hub/crm-push-photo`).
pub fn require_crm_push_photo(ctx: &ActionContext) -> SocialResult<()> {
    require(ctx, Permission::MediaRead)?;
    Ok(())
}

/// Classify a `/hub/rpc` payload by its `op` field (deny-by-default) and enforce staff RBAC.
pub fn authorize_rpc<'a>(ctx: &ActionContext, body: &'a Value) -> SocialResult<(&'a str, RpcOpGroup)> {
    let Some(obj) = body.as_object() else {
        return Err(HubSocialError::invalid("Dữ liệu gửi lên không hợp lệ."));
    };
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| HubSocialError::invalid("Thiếu trường op."))?;

    let group = match op {
        // Read-only inbox & connector status
        "status" | "threads" | "history" | "watch" | "outbox" => RpcOpGroup::InboxRead,
        // Interactive inbox actions
        "sync" | "fetch" | "reply" | "resolve" => RpcOpGroup::InboxWrite,
        // Sandbox creation (`{ op: "vttech", action: "sandbox" }`) is open to inbox operators;
        // any other `vttech` action requires channel admin permission.
        "vttech" => {
            let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
            if action == "sandbox" {
                RpcOpGroup::InboxWrite
            } else {
                RpcOpGroup::ChannelAdmin
            }
        }
        // Channel connection & credential management (Owner / Manager only)
        "connect"
        | "disconnect"
        | "configure"
        | "renameChannel"
        | "pageList"
        | "pickPage"
        | "forgetPancakeUser" => RpcOpGroup::ChannelAdmin,
        _ => return Err(HubSocialError::invalid("Thao tác không được hỗ trợ.")),
    };

    require_any(ctx, group.permissions())?;
    Ok((op, group))
}
