use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const SANDBOX_ACCOUNT_KEY: &str = "facebook:fb-sandbox-pema";
pub const SANDBOX_PAGE_ID: &str = "fb-sandbox-pema";
pub const SANDBOX_CHANNEL: &str = "pancake-fb-sandbox-pema";
pub const SANDBOX_NAME: &str = "FB Sandbox · Pema Clinic";

pub const MAX_CHANNEL_CHARS: usize = 64;
const CHANNEL_HASH_CHARS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HubProvider {
    Facebook,
    Pancake,
    Tiktok,
    Zalo,
}

impl HubProvider {
    pub const ALL: [Self; 4] = [Self::Facebook, Self::Pancake, Self::Tiktok, Self::Zalo];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Facebook => "facebook",
            Self::Pancake => "pancake",
            Self::Tiktok => "tiktok",
            Self::Zalo => "zalo",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == value)
    }
}

impl std::fmt::Display for HubProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorKind {
    Pancake,
    Tiktok,
}

impl ConnectorKind {
    pub const ALL: [Self; 2] = [Self::Pancake, Self::Tiktok];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pancake => "pancake",
            Self::Tiktok => "tiktok",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.as_str() == value)
    }
}

impl std::fmt::Display for ConnectorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn account_key(p: HubProvider, id: &str) -> String {
    format!("{}:{id}", p.as_str())
}

pub fn parse_account_key(k: &str) -> Option<(HubProvider, String)> {
    let (provider, id) = k.split_once(':')?;
    if id.trim().is_empty() {
        return None;
    }
    Some((HubProvider::parse(provider)?, id.to_string()))
}

fn is_channel_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
}

/// Luật tên kênh của Agent: `a-z0-9_-`, tối đa 64 ký tự, bắt đầu bằng chữ hoặc số.
pub fn valid_channel_name(name: &str) -> bool {
    name.len() <= MAX_CHANNEL_CHARS
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(is_channel_char)
}

/// Id bị đổi hoặc cắt thì mang thêm hậu tố băm, để hai id khác nhau không thành cùng một kênh.
pub fn channel_name(c: ConnectorKind, id: &str) -> String {
    let room = MAX_CHANNEL_CHARS - c.as_str().len() - 1;
    if !id.is_empty() && id.len() <= room && id.chars().all(is_channel_char) {
        return format!("{}-{id}", c.as_str());
    }

    let digest = hex::encode(Sha256::digest(id.as_bytes()));
    let hash = &digest[..CHANNEL_HASH_CHARS];
    let stem: String = id
        .chars()
        .map(|ch| ch.to_ascii_lowercase())
        .map(|ch| if is_channel_char(ch) { ch } else { '-' })
        .take(room - CHANNEL_HASH_CHARS - 1)
        .collect();
    let stem = stem.trim_matches('-');
    if stem.is_empty() {
        format!("{}-{hash}", c.as_str())
    } else {
        format!("{}-{stem}-{hash}", c.as_str())
    }
}
