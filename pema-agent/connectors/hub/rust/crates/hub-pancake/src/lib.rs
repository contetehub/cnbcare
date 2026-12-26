//! Kênh Pancake/Facebook của connector hub.
#![forbid(unsafe_code)]

mod client;
mod normalize;
mod photo;
mod sandbox;
mod service;
mod webhook;

use serde::{Deserialize, Serialize};

pub use service::PancakeService;

/// Yêu cầu giả lập tin nhắn khách hàng gửi vào tài khoản FB Sandbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxInboundReq {
    #[serde(default, alias = "thread_id")]
    pub thread_id: Option<String>,
    #[serde(
        default,
        alias = "customer_name",
        alias = "user_name",
        alias = "userName"
    )]
    pub customer_name: Option<String>,
    #[serde(
        default,
        alias = "customer_id",
        alias = "user_id",
        alias = "userId"
    )]
    pub customer_id: Option<String>,
    pub text: String,
    #[serde(default)]
    pub images: Vec<String>,
}

/// Kết quả ghi nhận tin nhắn giả lập vào FB Sandbox và đẩy vào hàng đợi hook.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxInboundResp {
    pub ok: bool,
    pub account_key: String,
    pub thread_id: String,
    pub message_id: String,
    pub queued: bool,
}

/// Yêu cầu trả lời bình luận công khai hoặc nhắn riêng từ bình luận trên Pancake.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyCommentReq {
    #[serde(alias = "account_key")]
    pub account_key: String,
    #[serde(alias = "thread_id")]
    pub thread_id: String,
    #[serde(alias = "comment_id")]
    pub comment_id: String,
    pub text: String,
    #[serde(default, alias = "private_reply")]
    pub private_reply: bool,
    #[serde(default, alias = "request_id")]
    pub request_id: Option<String>,
}

/// Kết quả gửi một tin nhắn hoặc tệp lên nền tảng.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendOutcome {
    pub platform_message_id: Option<String>,
}
