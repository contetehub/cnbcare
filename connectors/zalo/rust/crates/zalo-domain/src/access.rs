//! Pure access-control filter deciding whether an account keeps a chat or answers a message.

use crate::inbound::ZaloInbound;
use crate::models::{AccountConfig, AllowlistMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterDecision {
    pub respond: bool,
    pub reason: &'static str,
}

fn skip(reason: &'static str) -> FilterDecision {
    FilterDecision {
        respond: false,
        reason,
    }
}

/// Returns whether this account keeps conversations of the chat: every 1:1 chat, and a group only
/// when `thread_id` is in `account.listen_group_ids`.
pub fn keeps_chat(account: &AccountConfig, thread_id: &str, is_group: bool) -> bool {
    !is_group || account.listen_group_ids.iter().any(|id| id == thread_id)
}

/// Decides whether the bot should run the agent and answer `msg`.
pub fn should_respond(account: &AccountConfig, msg: &ZaloInbound) -> FilterDecision {
    if msg.is_self {
        return skip("tin của chính bot");
    }

    if msg.text.trim().is_empty() && msg.image_urls.is_empty() {
        return skip("không có nội dung xử lý được (sticker/voice/...)");
    }

    if msg.is_group {
        if !account.respond_to_groups {
            return skip("account tắt trả lời group");
        }
        if account.group_allowlist.mode == AllowlistMode::List
            && !account
                .group_allowlist
                .group_ids
                .iter()
                .any(|id| id == &msg.thread_id)
        {
            return skip("group ngoài danh sách nhóm");
        }
        if account.group_require_mention && !msg.mentions_me {
            return skip("group yêu cầu @mention bot");
        }
    } else if account.allowlist.mode == AllowlistMode::List
        && !account
            .allowlist
            .user_ids
            .iter()
            .any(|id| id == &msg.sender_id)
    {
        return skip("sender ngoài allowlist");
    }

    FilterDecision {
        respond: true,
        reason: "ok",
    }
}
