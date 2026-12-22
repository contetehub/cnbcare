//! Core domain types, channel message shapes, inbound normalization, access filtering,
//! reaction icons, and OA constants for the Zalo connector.

pub mod access;
pub mod channels;
pub mod inbound;
pub mod models;
pub mod oa;
pub mod reaction_icons;
pub mod shared_media;

pub use access::{keeps_chat, should_respond, FilterDecision};
pub use channels::{
    split_reply, ChannelCapabilities, ChannelSendError, InboundMessage, ObservedMessage, Origin,
    OutboundMessage, OBSERVE, PROACTIVE,
};
pub use inbound::{to_inbound, to_observed, ZaloInbound, IMAGE_ONLY, THREAD_GROUP, THREAD_USER};
pub use models::{
    is_valid_account_id, is_valid_tool_name, is_valid_zalo_id, AccountConfig, AccountCreate,
    AccountOut, AccountUpdate, Allowlist, AllowlistMode, BotTokenSet, ChannelKind, ContactOut,
    FriendDecision, FriendOut, FriendRequestOut, GroupAllowlist, GroupMetaUpdate, GroupOut,
    MediaContentOut, MediaItemOut, MediaStatsOut, OaKeysSet, QrLoginState, QrLoginStatus,
    ReactionIconOut, ACCOUNT_ID_PATTERN, MAX_ACCOUNT_ID_CHARS, MAX_ALLOWLIST_USERS,
    MAX_AUTO_ACCEPT_DELAY_MINUTES, MAX_DISABLED_TOOLS, MAX_LISTEN_GROUPS, RETIRED_SETTINGS,
    ZALO_ID_PATTERN,
};
pub use oa::OA_NOT_AVAILABLE;
pub use reaction_icons::{
    is_reaction_icon_key, reaction_icons_ordered, to_zalo_reaction, ReactionIcon, REACTION_ICONS,
};
pub use shared_media::{
    prune_shared_media, resolve_shared_media_path, write_shared_media_bytes, ResolvedSharedFile,
    MAX_SHARED_MEDIA_BYTES, SHARED_INBOUND_DIR, SHARED_UPLOADS_DIR,
};
