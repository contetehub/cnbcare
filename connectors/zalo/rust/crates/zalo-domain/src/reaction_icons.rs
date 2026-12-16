//! Reaction icons shared by auto-react and the `add_reaction` tool.

use crate::models::ReactionIconOut;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReactionIcon {
    pub key: &'static str,
    pub zalo: &'static str,
    pub emoji: &'static str,
    pub label: &'static str,
}

pub const REACTION_ICONS: &[ReactionIcon] = &[
    ReactionIcon {
        key: "heart",
        zalo: "heart",
        emoji: "❤️",
        label: "Tim",
    },
    ReactionIcon {
        key: "like",
        zalo: "like",
        emoji: "👍",
        label: "Thích",
    },
    ReactionIcon {
        key: "haha",
        zalo: "haha",
        emoji: "😆",
        label: "Haha",
    },
    ReactionIcon {
        key: "wow",
        zalo: "wow",
        emoji: "😮",
        label: "Wow",
    },
    ReactionIcon {
        key: "ok",
        zalo: "ok",
        emoji: "👌",
        label: "OK",
    },
    ReactionIcon {
        key: "rose",
        zalo: "rose",
        emoji: "🌹",
        label: "Hoa hồng",
    },
    ReactionIcon {
        key: "kiss",
        zalo: "kiss",
        emoji: "😘",
        label: "Hôn",
    },
    ReactionIcon {
        key: "cry",
        zalo: "cry",
        emoji: "😢",
        label: "Buồn",
    },
    ReactionIcon {
        key: "angry",
        zalo: "angry",
        emoji: "😠",
        label: "Giận",
    },
];

pub fn reaction_icons_ordered() -> Vec<ReactionIconOut> {
    REACTION_ICONS
        .iter()
        .map(|icon| ReactionIconOut {
            key: icon.key.to_string(),
            emoji: icon.emoji.to_string(),
            label: icon.label.to_string(),
        })
        .collect()
}

pub fn is_reaction_icon_key(value: &str) -> bool {
    REACTION_ICONS.iter().any(|icon| icon.key == value)
}

/// Maps a reaction key to the Zalo bridge reaction name; unknown keys fall back to `"heart"`.
pub fn to_zalo_reaction(key: &str) -> &'static str {
    REACTION_ICONS
        .iter()
        .find(|icon| icon.key == key)
        .map(|icon| icon.zalo)
        .unwrap_or("heart")
}
