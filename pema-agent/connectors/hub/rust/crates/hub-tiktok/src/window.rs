use hub_proto::{HubError, HubProvider, HubResult};
use hub_store::{StoredAccount, WindowStats};
use serde_json::Value;

pub const TIKTOK_WINDOW_HOURS: i64 = 48;
pub const TIKTOK_WINDOW_MS: i64 = TIKTOK_WINDOW_HOURS * 3_600 * 1_000;
pub const TIKTOK_WINDOW_MAX_MESSAGES: i64 = 10;
pub const TIKTOK_MAX_TEXT_CHARS: usize = 6_000;
pub const TIKTOK_MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
pub const TOKEN_REFRESH_MARGIN_MS: i64 = 90_000;

fn meta_flag_is_false(meta: &Value, keys: &[&str]) -> bool {
    keys.iter()
        .any(|key| meta.get(*key).and_then(Value::as_bool) == Some(false))
}

pub fn check_account_ready(account: &StoredAccount) -> HubResult<()> {
    if account.provider != HubProvider::Tiktok {
        return Err(HubError::refused("Tài khoản này không thuộc kênh TikTok."));
    }
    if account.id.trim().is_empty() {
        return Err(HubError::refused(
            "Thiếu mã tài khoản TikTok Business (business_id).",
        ));
    }
    if meta_flag_is_false(&account.meta, &["advanced", "advancedAccess", "advanced_access"]) {
        return Err(HubError::refused(
            "Tài khoản TikTok chưa bật quyền Advanced Access/VBA để gửi tin nhắn.",
        ));
    }
    if meta_flag_is_false(&account.meta, &["owner_adult", "ownerAdult"]) {
        return Err(HubError::refused(
            "Chủ tài khoản TikTok phải trên 18 tuổi để sử dụng Business Messaging.",
        ));
    }
    let has_token = account
        .token
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if !has_token {
        return Err(HubError::refused(
            "Tài khoản TikTok chưa có Access Token hợp lệ. Vui lòng kết nối lại.",
        ));
    }
    let has_refresh = account
        .refresh
        .as_deref()
        .is_some_and(|r| !r.trim().is_empty());
    if !has_refresh
        && account
            .expires_at
            .is_some_and(|at| at <= hub_proto::now_ms() + TOKEN_REFRESH_MARGIN_MS)
    {
        return Err(HubError::refused(
            "Access Token TikTok đã hết hạn và không có Refresh Token. Vui lòng kết nối lại tài khoản.",
        ));
    }
    Ok(())
}

pub fn check_image_capability(account: &StoredAccount) -> HubResult<()> {
    if meta_flag_is_false(&account.meta, &["image_allowed", "imageAllowed"]) {
        return Err(HubError::refused(
            "Tài khoản TikTok chưa được xác nhận quyền gửi ảnh giữa hai thị trường.",
        ));
    }
    Ok(())
}

pub fn check_comment_to_message_capability(account: &StoredAccount) -> HubResult<()> {
    if meta_flag_is_false(
        &account.meta,
        &["comment_to_message", "commentToMessage", "comment_reply_enabled"],
    ) {
        return Err(HubError::refused(
            "Tính năng Comment-to-Message chưa được bật trên tài khoản TikTok này.",
        ));
    }
    Ok(())
}

pub fn validate_window(stats: WindowStats, now_ms: i64) -> HubResult<WindowStats> {
    let Some(last_inbound) = stats.last_inbound else {
        return Err(HubError::refused(
            "Chưa có tin nhắn đến từ khách hàng để mở cửa sổ trả lời 48 giờ trên TikTok.",
        ));
    };
    if last_inbound <= 0 || last_inbound > now_ms {
        return Err(HubError::refused(
            "Mốc thời gian tin nhắn đến trên TikTok không hợp lệ. Hãy đồng bộ lại hội thoại.",
        ));
    }
    if now_ms.saturating_sub(last_inbound) >= TIKTOK_WINDOW_MS {
        return Err(HubError::refused(
            "Đã quá cửa sổ trả lời 48 giờ của TikTok kể từ tin nhắn gần nhất của khách.",
        ));
    }
    if stats.sent_since < 0 || stats.sent_since >= TIKTOK_WINDOW_MAX_MESSAGES {
        return Err(HubError::refused(
            "Đã chạm giới hạn tối đa 10 tin nhắn trả lời trong cửa sổ 48 giờ của TikTok.",
        ));
    }
    Ok(stats)
}
