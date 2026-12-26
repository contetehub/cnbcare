//! The National Prescription Portal (Cổng Đơn thuốc Quốc gia).
//!
//! The clinic has no portal account in the CRM yet, so nothing leaves the server: `send` answers in
//! the portal's place and says so. A real client replaces the body of `send` and nothing else. It
//! must answer `Unknown` whenever the portal may have received the prescription without a readable
//! answer (timeout, broken connection, 5xx), because such a prescription must never be sent twice.

use crm_hub_types::HubRxStatus;
use serde_json::Value;

pub const SIMULATED_MESSAGE: &str = "Mô phỏng: chưa gửi lên Cổng Đơn thuốc Quốc gia";

#[derive(Debug, Clone)]
pub enum PortalOutcome {
    Accepted(String),
    Refused(String),
    Unknown(String),
}

impl PortalOutcome {
    pub fn into_parts(self) -> (HubRxStatus, String) {
        match self {
            Self::Accepted(message) => (HubRxStatus::Submitted, message),
            Self::Refused(message) => (HubRxStatus::Rejected, message),
            Self::Unknown(message) => (HubRxStatus::UnknownOutcome, message),
        }
    }
}

/// Send one checked prescription. `_body` is exactly what the portal receives.
pub async fn send(_body: &Value) -> PortalOutcome {
    PortalOutcome::Accepted(SIMULATED_MESSAGE.to_string())
}
