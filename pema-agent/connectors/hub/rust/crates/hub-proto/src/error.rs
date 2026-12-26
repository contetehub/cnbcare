/// Lỗi trả về cho người gọi. `message` hiện cho người dùng nên không chứa chi tiết nội bộ hay bí mật.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct HubError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub retry_after_s: Option<f64>,
}

pub type HubResult<T> = Result<T, HubError>;

impl HubError {
    pub fn new(status: u16, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            message: message.into(),
            retryable: false,
            retry_after_s: None,
        }
    }

    pub fn with_retry(mut self, retry_after_s: Option<f64>) -> Self {
        self.retryable = true;
        self.retry_after_s = retry_after_s;
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, "INPUT", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "NOT_FOUND", message)
    }

    pub fn conflict(code: &str, message: impl Into<String>) -> Self {
        Self::new(409, code, message)
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Self::new(422, "REFUSED", message)
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(503, "UNAVAILABLE", message).with_retry(None)
    }

    pub fn unknown_outcome() -> Self {
        Self::new(
            409,
            "UNKNOWN",
            "Chưa xác định kết quả. Kiểm tra ứng dụng gốc trước khi gửi tiếp.",
        )
    }

    pub fn internal() -> Self {
        Self::new(500, "INTERNAL", "Hệ thống gặp lỗi. Vui lòng thử lại sau.")
    }
}
