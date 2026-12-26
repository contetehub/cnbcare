//! Hình dữ liệu, chữ ký và xử lý văn bản dùng chung của connector hub. Không I/O.
#![forbid(unsafe_code)]

mod connector;
mod error;
mod ids;
mod leak;
mod outbox;
mod screen;
mod signing;
mod text;

pub use connector::*;
pub use error::*;
pub use ids::*;
pub use leak::leaks_prompt;
pub use outbox::*;
pub use screen::*;
pub use signing::*;
pub use text::*;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn now_s() -> i64 {
    chrono::Utc::now().timestamp()
}
