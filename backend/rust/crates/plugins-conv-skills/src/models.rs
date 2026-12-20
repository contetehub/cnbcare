//! What the conversations plugin keeps: conversations, their messages with the role of each writer,
//! and the people seen.

use agent_proto::Origin;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConvRole {
    Customer,
    Staff,
    Agent,
}

impl ConvRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Customer => "customer",
            Self::Staff => "staff",
            Self::Agent => "agent",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "staff" => Self::Staff,
            "agent" => Self::Agent,
            _ => Self::Customer,
        }
    }
}

pub const ROLES: &[&str] = &["customer", "staff", "agent"];

pub fn origin_as_str(origin: Origin) -> &'static str {
    match origin {
        Origin::Inbound => "inbound",
        Origin::Own => "own",
        Origin::Agent => "agent",
    }
}

pub fn origin_from_db(s: &str) -> Origin {
    match s {
        "own" => Origin::Own,
        "agent" => Origin::Agent,
        _ => Origin::Inbound,
    }
}

/// Pure-Rust RFC 3174 SHA-1 hex digest (lowercase 40 hex chars) for deterministic record IDs.
pub(crate) fn sha1_hex(data: &[u8]) -> String {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let mut a = h0;
        let mut b = h1;
        let mut c = h2;
        let mut d = h3;
        let mut e = h4;

        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    format!("{h0:08x}{h1:08x}{h2:08x}{h3:08x}{h4:08x}")
}

/// The same chat always has the same id, so a message heard twice lands in one place.
pub fn conversation_id(channel: &str, external_id: &str) -> String {
    let input = format!("{channel}\n{external_id}");
    let digest = sha1_hex(input.as_bytes());
    format!("cv-{}", &digest[..20])
}

#[derive(Debug, Clone)]
pub struct NewMessage {
    pub conversation_id: String,
    pub channel: String,
    pub external_id: String,
    pub is_group: bool,
    pub title_hint: String,
    pub message_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub role: ConvRole,
    pub origin: Origin,
    pub at: DateTime<Utc>,
    pub text: String,
    pub answered: bool,
    pub meta: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvMessage {
    pub seq: i64,
    pub conversation_id: String,
    pub message_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub role: ConvRole,
    pub origin: Origin,
    pub at: DateTime<Utc>,
    pub text: String,
    pub answered: bool,
}

impl ConvMessage {
    pub fn shown(&self) -> Value {
        json!({
            "seq": self.seq,
            "message_id": self.message_id,
            "sender_id": self.sender_id,
            "sender_name": self.sender_name,
            "role": self.role.as_str(),
            "at": self.at.to_rfc3339(),
            "text": self.text,
            "answered": self.answered,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub channel: String,
    pub external_id: String,
    pub is_group: bool,
    pub title: String,
    pub excluded: bool,
    pub message_count: i32,
    pub first_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

impl Conversation {
    pub fn shown(&self) -> Value {
        json!({
            "id": self.id,
            "channel": self.channel,
            "external_id": self.external_id,
            "is_group": self.is_group,
            "title": self.title,
            "excluded": self.excluded,
            "message_count": self.message_count,
            "first_at": self.first_at.to_rfc3339(),
            "last_at": self.last_at.to_rfc3339(),
            "turns": self.turns,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
        })
    }
}

/// Someone who wrote in a channel, for choosing who is staff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Person {
    pub sender_id: String,
    pub name: String,
    pub messages: i64,
    pub role: ConvRole,
}

impl Person {
    pub fn shown(&self) -> Value {
        json!({
            "sender_id": self.sender_id,
            "name": self.name,
            "messages": self.messages,
            "role": self.role.as_str(),
        })
    }
}
