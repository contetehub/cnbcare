//! Kênh TikTok Business Messaging API v1.3 của connector hub.
#![forbid(unsafe_code)]

mod client;
mod normalize;
mod service;
mod webhook;
mod window;

pub use service::{TikTokCommentReplyReq, TikTokSendOutcome, TikTokService};
