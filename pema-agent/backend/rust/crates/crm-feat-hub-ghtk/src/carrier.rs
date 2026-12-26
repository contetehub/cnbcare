//! GHTK HTTP client. It only ever calls the two official hosts, never follows a redirect, and never sends a request
//! that changes something twice.

use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use crm_hub_types::{HubGhtkEnvironment, HubGhtkFeeExtra};
use reqwest::header::{HeaderValue, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, Method, StatusCode, Url};
use serde_json::Value;

use crate::model::{self, parse_carrier_time, parse_carrier_day};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_READ_ATTEMPTS: u32 = 3;
const MAX_RETRY_WAIT_MS: u64 = 5_000;
const MAX_JSON_BYTES: usize = 2_000_000;
const MAX_PDF_BYTES: usize = 15_000_000;
const MAX_MESSAGE_CHARS: usize = 240;

const UNREACHABLE: &str = "Không gọi được GHTK. Hãy thử lại sau ít phút.";
const UNREADABLE: &str = "GHTK trả lời không đọc được. Hãy thử lại sau ít phút.";
const BUSY: &str = "GHTK đang giới hạn số lần gọi. Hãy thử lại sau ít phút.";
const BAD_TOKEN: &str = "GHTK không nhận token hoặc mã shop đang lưu. Hãy kiểm tra phần cấu hình.";
const NO_PERMISSION: &str = "Tài khoản GHTK chưa được cấp quyền dùng chức năng này.";

#[derive(Debug, thiserror::Error)]
pub enum CarrierError {
    /// GHTK answered no: nothing was done.
    #[error("GHTK refused the request")]
    Refused(String),
    /// Creating: GHTK already holds a parcel with this partner id.
    #[error("GHTK already has this partner id")]
    PartnerIdExists,
    /// GHTK was not reached (or a read failed): nothing was done.
    #[error("GHTK is unavailable")]
    Unavailable(String),
    /// A request that changes something went out and no usable answer came back.
    #[error("GHTK did not confirm the outcome")]
    UnknownOutcome,
}

/// Fee answer of `/services/shipment/fee`.
pub struct Quote {
    pub deliverable: bool,
    pub fee_vnd: i64,
    pub insurance_fee_vnd: i64,
    pub extras: Vec<HubGhtkFeeExtra>,
}

/// Answer of `/services/shipment/order`.
pub struct CreatedParcel {
    pub label: String,
    pub status: Option<i32>,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
}

/// A parcel as GHTK describes it now.
pub struct TrackedParcel {
    pub label: String,
    pub partner_id: Option<String>,
    pub status: i32,
    pub modified_at: Option<DateTime<Utc>>,
    pub cod_vnd: Option<i64>,
    pub weight_grams: Option<i64>,
    pub fee_vnd: Option<i64>,
    pub insurance_fee_vnd: Option<i64>,
    pub estimated_pick_at: Option<DateTime<Utc>>,
    pub estimated_deliver_at: Option<DateTime<Utc>>,
}

/// One shop's access. Deliberately without `Debug`: it holds the token.
pub struct Carrier {
    environment: HubGhtkEnvironment,
    token: String,
    shop_code: String,
}

struct Call<'a> {
    method: Method,
    segments: &'a [&'a str],
    query: &'a [(&'a str, String)],
    body: Option<&'a Value>,
    /// Changes something at GHTK: sent once, and an unclear answer is `UnknownOutcome`.
    write: bool,
    pdf: bool,
}

/// What one attempt ended with.
enum Attempt {
    Done(Vec<u8>),
    Failed(CarrierError),
    /// A read that may be repeated after waiting.
    Again(CarrierError, Option<u64>),
}

fn http_client() -> Result<&'static Client, CarrierError> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(REQUEST_TIMEOUT)
                .connect_timeout(CONNECT_TIMEOUT)
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| CarrierError::Unavailable(UNREACHABLE.to_string()))
}

const fn host(environment: HubGhtkEnvironment) -> &'static str {
    match environment {
        HubGhtkEnvironment::Production => "https://services.giaohangtietkiem.vn",
        HubGhtkEnvironment::Staging => "https://services-staging.ghtklab.com",
    }
}

impl Carrier {
    pub fn new(environment: HubGhtkEnvironment, token: String, shop_code: String) -> Self {
        Self {
            environment,
            token,
            shop_code,
        }
    }

    /// Ask GHTK whether it accepts the token.
    pub async fn authenticate(&self) -> Result<(), CarrierError> {
        self.json(Call {
            method: Method::GET,
            segments: &["services", "authenticated"],
            query: &[],
            body: None,
            write: false,
            pdf: false,
        })
        .await
        .map(|_| ())
    }

    pub async fn quote(&self, query: &[(&str, String)]) -> Result<Quote, CarrierError> {
        let data = self
            .json(Call {
                method: Method::GET,
                segments: &["services", "shipment", "fee"],
                query,
                body: None,
                write: false,
                pdf: false,
            })
            .await?;
        read_quote(&data).ok_or_else(|| CarrierError::Unavailable(UNREADABLE.to_string()))
    }

    pub async fn create(
        &self,
        partner_id: &str,
        order: &Value,
    ) -> Result<CreatedParcel, CarrierError> {
        let data = self
            .json(Call {
                method: Method::POST,
                segments: &["services", "shipment", "order"],
                query: &[],
                body: Some(order),
                write: true,
                pdf: false,
            })
            .await?;
        // GHTK said yes: an answer we cannot read must never look like a refusal.
        read_created(&data, partner_id).ok_or(CarrierError::UnknownOutcome)
    }

    /// `code` is GHTK's label, or our own partner id when the label is not known.
    pub async fn track(&self, code: &str) -> Result<TrackedParcel, CarrierError> {
        let data = self
            .json(Call {
                method: Method::GET,
                segments: &["services", "shipment", "v2", code],
                query: &[],
                body: None,
                write: false,
                pdf: false,
            })
            .await?;
        read_tracked(&data).ok_or_else(|| CarrierError::Unavailable(UNREADABLE.to_string()))
    }

    pub async fn cancel(&self, label: &str) -> Result<(), CarrierError> {
        self.json(Call {
            method: Method::POST,
            segments: &["services", "shipment", "cancel", label],
            query: &[],
            body: None,
            write: true,
            pdf: false,
        })
        .await
        .map(|_| ())
    }

    pub async fn label_pdf(&self, label: &str) -> Result<Vec<u8>, CarrierError> {
        self.send(Call {
            method: Method::GET,
            segments: &["services", "label", label],
            query: &[
                ("original", "portrait".to_string()),
                ("page_size", "A6".to_string()),
            ],
            body: None,
            write: false,
            pdf: true,
        })
        .await
    }

    async fn json(&self, call: Call<'_>) -> Result<Value, CarrierError> {
        let write = call.write;
        let raw = self.send(call).await?;
        serde_json::from_slice(&raw).map_err(|_| unreadable(write))
    }

    async fn send(&self, call: Call<'_>) -> Result<Vec<u8>, CarrierError> {
        let mut url = Url::parse(host(self.environment))
            .map_err(|_| CarrierError::Unavailable(UNREACHABLE.to_string()))?;
        url.path_segments_mut()
            .map_err(|()| CarrierError::Unavailable(UNREACHABLE.to_string()))?
            .clear()
            .extend(call.segments);

        let mut attempt = 1;
        loop {
            match self.attempt(&url, &call).await {
                Attempt::Done(raw) => return Ok(raw),
                Attempt::Failed(err) => return Err(err),
                Attempt::Again(err, wait) => {
                    let backoff = 250 * 2u64.pow(attempt - 1);
                    let wait = wait.unwrap_or(0).max(backoff);
                    if attempt >= MAX_READ_ATTEMPTS || wait > MAX_RETRY_WAIT_MS {
                        return Err(err);
                    }
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    attempt += 1;
                }
            }
        }
    }

    async fn attempt(&self, url: &Url, call: &Call<'_>) -> Attempt {
        let client = match http_client() {
            Ok(client) => client,
            Err(err) => return Attempt::Failed(err),
        };
        let (Ok(mut token), Ok(shop_code)) = (
            HeaderValue::from_str(&self.token),
            HeaderValue::from_str(&self.shop_code),
        ) else {
            return Attempt::Failed(CarrierError::Refused(BAD_TOKEN.to_string()));
        };
        token.set_sensitive(true);

        let mut request = client
            .request(call.method.clone(), url.clone())
            .header("Token", token)
            .header("X-Client-Source", shop_code)
            .header(CONTENT_TYPE, "application/json");
        if !call.query.is_empty() {
            request = request.query(call.query);
        }
        if let Some(body) = call.body {
            request = request.body(body.to_string());
        }

        let mut response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                let never_sent = err.is_connect() || err.is_builder();
                tracing::warn!(
                    write = call.write,
                    timeout = err.is_timeout(),
                    connect = err.is_connect(),
                    "GHTK call got no answer"
                );
                if call.write {
                    return Attempt::Failed(if never_sent {
                        CarrierError::Unavailable(UNREACHABLE.to_string())
                    } else {
                        CarrierError::UnknownOutcome
                    });
                }
                let failure = CarrierError::Unavailable(UNREACHABLE.to_string());
                // Somebody is waiting at the counter: do not spend the full timeout three times.
                return if err.is_timeout() {
                    Attempt::Failed(failure)
                } else {
                    Attempt::Again(failure, None)
                };
            }
        };

        let status = response.status();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|seconds| seconds.saturating_mul(1000));
        let is_pdf_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().to_ascii_lowercase().starts_with("application/pdf"));

        if !status.is_success() {
            tracing::warn!(
                status = status.as_u16(),
                write = call.write,
                "GHTK answered an error status"
            );
        }
        if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
            return if call.write {
                Attempt::Failed(CarrierError::UnknownOutcome)
            } else {
                Attempt::Again(CarrierError::Unavailable(UNREACHABLE.to_string()), retry_after)
            };
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let failure = CarrierError::Unavailable(BUSY.to_string());
            return if call.write {
                Attempt::Failed(failure)
            } else {
                Attempt::Again(failure, retry_after)
            };
        }
        if status == StatusCode::UNAUTHORIZED {
            return Attempt::Failed(CarrierError::Refused(BAD_TOKEN.to_string()));
        }
        if status == StatusCode::FORBIDDEN {
            return Attempt::Failed(CarrierError::Refused(NO_PERMISSION.to_string()));
        }

        let limit = if call.pdf { MAX_PDF_BYTES } else { MAX_JSON_BYTES };
        let body = read_limited(&mut response, limit).await;

        if status.is_client_error() {
            let answer = body
                .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                .unwrap_or(Value::Null);
            return Attempt::Failed(self.refusal(&answer));
        }
        // Redirects are never followed, so anything but 2xx is not an answer.
        let Some(raw) = body.filter(|_| status.is_success()) else {
            return Attempt::Failed(unreadable(call.write));
        };

        if call.pdf {
            if is_pdf_type && raw.starts_with(b"%PDF-") {
                return Attempt::Done(raw);
            }
            return Attempt::Failed(match serde_json::from_slice::<Value>(&raw) {
                Ok(answer) if answer["success"] == Value::Bool(false) => self.refusal(&answer),
                _ => unreadable(false),
            });
        }
        match serde_json::from_slice::<Value>(&raw) {
            Ok(answer) => match answer["success"] {
                Value::Bool(true) => Attempt::Done(raw),
                Value::Bool(false) => Attempt::Failed(self.refusal(&answer)),
                _ => Attempt::Failed(unreadable(call.write)),
            },
            Err(_) => Attempt::Failed(unreadable(call.write)),
        }
    }

    fn refusal(&self, answer: &Value) -> CarrierError {
        if answer["error"]["code"] == "ORDER_ID_EXIST" {
            return CarrierError::PartnerIdExists;
        }
        let message = answer["message"].as_str().unwrap_or("").trim();
        let lower = message.to_lowercase();
        if lower.contains("token") || lower.contains("authenticat") {
            return CarrierError::Refused(BAD_TOKEN.to_string());
        }
        let safe = safe_message(message, &self.token);
        CarrierError::Refused(if safe.is_empty() {
            "GHTK không nhận yêu cầu. Hãy kiểm tra địa chỉ, khối lượng và mã đơn.".to_string()
        } else {
            format!("GHTK không nhận yêu cầu: {safe}")
        })
    }
}

fn unreadable(write: bool) -> CarrierError {
    if write {
        CarrierError::UnknownOutcome
    } else {
        CarrierError::Unavailable(UNREADABLE.to_string())
    }
}

/// `None` when the connection broke or the body is larger than `limit`.
async fn read_limited(response: &mut reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut raw = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if raw.len() + chunk.len() > limit {
                    return None;
                }
                raw.extend_from_slice(&chunk);
            }
            Ok(None) => return Some(raw),
            Err(_) => return None,
        }
    }
}

/// GHTK's own words for the staff: one line, without the token or anything as long as a phone number.
fn safe_message(message: &str, token: &str) -> String {
    let message = if token.is_empty() {
        message.to_string()
    } else {
        message.replace(token, "•••")
    };
    let mut out = String::new();
    let mut digits = String::new();
    for c in message.chars().chain(std::iter::once('\n')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if digits.len() >= 9 {
            out.push_str("•••");
        } else {
            out.push_str(&digits);
        }
        digits.clear();
        out.push(if c.is_control() { ' ' } else { c });
    }
    out.trim().chars().take(MAX_MESSAGE_CHARS).collect()
}

// ===== Reading answers. GHTK sends numbers as numbers or as text. =====

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.abs() < 9e15)
                .map(|f| f.round() as i64)
        }),
        Value::String(s) => model::whole_number(s),
        _ => None,
    }
}

fn amount(value: &Value) -> Option<i64> {
    integer(value).filter(|n| *n >= 0)
}

fn status_code(value: &Value) -> Option<i32> {
    integer(value).and_then(|n| i32::try_from(n).ok())
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn read_quote(data: &Value) -> Option<Quote> {
    let fee = data.get("fee")?;
    let extras = fee["extFees"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(HubGhtkFeeExtra {
                        name: text(&row["title"])?,
                        amount_vnd: integer(&row["amount"])?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let deliverable = fee["delivery"].as_bool()?;
    // Without a fee there is nothing to tell the customer, unless GHTK does not go there at all.
    let fee_vnd = match amount(&fee["fee"]) {
        Some(fee_vnd) => fee_vnd,
        None if !deliverable => 0,
        None => return None,
    };
    Some(Quote {
        deliverable,
        fee_vnd,
        insurance_fee_vnd: amount(&fee["insurance_fee"]).unwrap_or(0),
        extras,
    })
}

fn read_created(data: &Value, partner_id: &str) -> Option<CreatedParcel> {
    let order = data.get("order")?;
    let label = text(&order["label"]).filter(|label| model::is_code(label))?;
    if text(&order["partner_id"]).is_some_and(|id| id != partner_id) {
        return None;
    }
    Some(CreatedParcel {
        label,
        status: status_code(&order["status_id"]),
        fee_vnd: amount(&order["fee"]),
        insurance_fee_vnd: amount(&order["insurance_fee"]),
        estimated_pick_at: order["estimated_pick_time"]
            .as_str()
            .and_then(parse_carrier_day),
        estimated_deliver_at: order["estimated_deliver_time"]
            .as_str()
            .and_then(parse_carrier_day),
    })
}

fn read_tracked(data: &Value) -> Option<TrackedParcel> {
    let order = data.get("order")?;
    Some(TrackedParcel {
        label: text(&order["label_id"]).filter(|label| model::is_code(label))?,
        partner_id: text(&order["partner_id"]),
        status: status_code(&order["status"])?,
        modified_at: order["modified"].as_str().and_then(parse_carrier_time),
        cod_vnd: amount(&order["pick_money"]),
        weight_grams: amount(&order["weight"]),
        fee_vnd: amount(&order["ship_money"]),
        insurance_fee_vnd: amount(&order["insurance"]),
        estimated_pick_at: order["pick_date"].as_str().and_then(parse_carrier_day),
        estimated_deliver_at: order["deliver_date"].as_str().and_then(parse_carrier_day),
    })
}
