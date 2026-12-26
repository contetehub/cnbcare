use std::collections::HashSet;
use std::time::Duration;

use hub_proto::{Direction, HubError, HubProvider, HubResult, PemaHubMessage, PemaHubThread};
use hub_store::StoredAccount;
use reqwest::multipart::{Form, Part};
use serde_json::{json, Value};

use crate::normalize::{
    normalize_pancake_message, normalize_pancake_thread, pancake_id, parse_tags,
    parse_timestamp_ms, truncate_chars,
};

const PK_PUBLIC_V1: &str = "https://pages.fm/api/public_api/v1";
const PK_PUBLIC_V2: &str = "https://pages.fm/api/public_api/v2";
const PK_USER_V1: &str = "https://pages.fm/api/v1/pages";
const FB_GRAPH_V27: &str = "https://graph.facebook.com/v27.0";

const CONVERSATION_FIELDS: &str =
    "id,type,page_id,updated_at,from{id,name},post_id,snippet,seen,tags,assignee_ids,current_assign_users{id,name}";

#[derive(Debug)]
pub(crate) enum ApiError {
    Rejected(HubError),
    Unknown(HubError),
}

impl ApiError {
    pub(crate) fn into_hub_error(self) -> HubError {
        match self {
            Self::Rejected(e) | Self::Unknown(e) => e,
        }
    }
}

#[derive(Clone)]
pub(crate) struct UserPage {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) available: bool,
    pub(crate) access_token: Option<String>,
}

impl std::fmt::Debug for UserPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserPage")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("available", &self.available)
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

#[derive(Clone)]
pub(crate) struct PancakeClient {
    http: reqwest::Client,
}

impl PancakeClient {
    pub(crate) fn new() -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { http })
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    fn require_token<'a>(&self, account: &'a StoredAccount) -> Result<&'a str, ApiError> {
        account
            .token
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| {
                ApiError::Rejected(HubError::new(
                    422,
                    "TOKEN",
                    "Tài khoản chưa có mã truy cập (token). Vui lòng kết nối lại.",
                ))
            })
    }

    fn safe_page_segment<'a>(id: &'a str) -> Result<&'a str, ApiError> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ApiError::Rejected(HubError::invalid(
                "Mã trang không hợp lệ.",
            )));
        }
        Ok(id)
    }

    fn safe_conv_segment<'a>(id: &'a str) -> Result<&'a str, ApiError> {
        let lower = id.to_ascii_lowercase();
        if id.is_empty()
            || lower.contains("%2f")
            || lower.contains("%5c")
            || lower.contains("%00")
            || !id.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'_' | b'-' | b'.' | b':' | b'%' | b'=' | b'~')
            })
        {
            return Err(ApiError::Rejected(HubError::invalid(
                "Mã hội thoại không hợp lệ.",
            )));
        }
        Ok(id)
    }

    async fn parse_response(&self, resp: reqwest::Response, host: &str) -> Result<Value, ApiError> {
        let status = resp.status().as_u16();
        if status >= 500 || status < 200 || (300..400).contains(&status) {
            return Err(ApiError::Unknown(HubError::unavailable(format!(
                "Máy chủ {host} trả về mã HTTP {status}."
            ))));
        }
        let body = resp.text().await.map_err(|e| {
            tracing::warn!(%e, host, "failed to read provider response body");
            ApiError::Unknown(HubError::unknown_outcome())
        })?;
        let parsed: Value = serde_json::from_str(&body).map_err(|e| {
            tracing::warn!(%e, host, "invalid json from provider");
            ApiError::Unknown(HubError::unknown_outcome())
        })?;

        let err_obj = parsed.get("error").and_then(Value::as_object);
        let raw_code = err_obj
            .and_then(|o| o.get("code"))
            .or_else(|| parsed.get("error").filter(|v| !v.is_object()))
            .or_else(|| parsed.get("code"))
            .or_else(|| parsed.get("message_code"))
            .or_else(|| parsed.get("error_code"));

        let nonzero_code = match raw_code {
            Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
            Some(Value::String(s)) => !s.is_empty() && s != "0",
            Some(Value::Bool(b)) => *b,
            _ => false,
        };

        let failed = status >= 400
            || nonzero_code
            || parsed.get("success").and_then(Value::as_bool) == Some(false)
            || err_obj.is_some();

        if failed {
            if host == "pages.fm"
                && parsed.get("message_code").and_then(Value::as_str)
                    == Some("invalid_upload_fb_attachments_result")
            {
                return Err(ApiError::Rejected(HubError::new(
                    422,
                    "MEDIA",
                    "Facebook từ chối tệp từ Pancake. Hãy chọn lại ảnh để tải lên mới.",
                )));
            }

            let code_num = raw_code
                .and_then(|v| match v {
                    Value::Number(n) => n.as_i64(),
                    Value::String(s) => s.parse::<i64>().ok(),
                    _ => None,
                })
                .unwrap_or(i64::from(status));

            if matches!(code_num, 429 | 40100 | 4 | 613) {
                return Err(ApiError::Rejected(
                    HubError::new(
                        429,
                        "RATE_LIMIT",
                        format!("API {host} ({code_num}). Đã chạm giới hạn API. Vui lòng đợi."),
                    )
                    .with_retry(Some(5.0)),
                ));
            }
            let reason = if matches!(code_num, 401 | 190 | -216 | -220 | 40105) {
                "Token không hợp lệ hoặc hết hạn. Kết nối lại tài khoản."
            } else if matches!(code_num, 40064 | -230) {
                "Không đủ điều kiện trả lời hội thoại."
            } else {
                "Kiểm tra thông tin ứng dụng, tài khoản và quyền nhắn tin."
            };
            return Err(ApiError::Rejected(HubError::new(
                422,
                "PROVIDER",
                format!("API {host} ({code_num}). {reason}"),
            )));
        }
        Ok(parsed)
    }

    async fn pk_get(&self, url: &str, query: &[(&str, String)]) -> Result<Value, ApiError> {
        let resp = self
            .http
            .get(url)
            .header("Accept", "application/json")
            .query(query)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, url, "pages.fm GET failed");
                ApiError::Unknown(HubError::unavailable(
                    "Không kết nối được tới máy chủ Pancake.",
                ))
            })?;
        self.parse_response(resp, "pages.fm").await
    }

    async fn pk_post_json(
        &self,
        url: &str,
        query: &[(&str, String)],
        body: &Value,
    ) -> Result<Value, ApiError> {
        let resp = self
            .http
            .post(url)
            .header("Accept", "application/json")
            .query(query)
            .json(body)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, url, "pages.fm POST failed");
                ApiError::Unknown(HubError::unknown_outcome())
            })?;
        self.parse_response(resp, "pages.fm").await
    }

    pub(crate) async fn list_conversations(
        &self,
        account: &StoredAccount,
        limit: usize,
        comments_only: bool,
    ) -> HubResult<Vec<PemaHubThread>> {
        if account.provider == HubProvider::Facebook {
            return self.list_facebook_conversations(account, limit).await;
        }
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let page_id = Self::safe_page_segment(&account.id).map_err(ApiError::into_hub_error)?;
        let url = format!("{PK_PUBLIC_V2}/pages/{page_id}/conversations");

        let mut threads = Vec::new();
        let mut after = String::new();
        let mut seen_cursors = HashSet::new();

        for _ in 0..5 {
            let mut query = vec![
                ("page_access_token", token.to_string()),
                ("fields", CONVERSATION_FIELDS.to_string()),
                ("order_by", "updated_at".to_string()),
            ];
            if comments_only {
                query.push(("type", "COMMENT".to_string()));
            }
            if !after.is_empty() {
                query.push(("last_conversation_id", after.clone()));
            }

            let resp = self
                .pk_get(&url, &query)
                .await
                .map_err(ApiError::into_hub_error)?;
            let list = resp
                .get("conversations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for row in &list {
                if let Some(t) = normalize_pancake_thread(&account.id, row) {
                    threads.push(t);
                }
            }
            if list.len() < 60 || threads.len() >= limit {
                break;
            }
            let Some(next) = list.last().and_then(|c| pancake_id(c.get("id"))) else {
                break;
            };
            if !seen_cursors.insert(next.clone()) {
                break;
            }
            after = next;
        }
        Ok(threads)
    }

    async fn list_facebook_conversations(
        &self,
        account: &StoredAccount,
        limit: usize,
    ) -> HubResult<Vec<PemaHubThread>> {
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let page_id = Self::safe_page_segment(&account.id).map_err(ApiError::into_hub_error)?;
        let url = format!("{FB_GRAPH_V27}/{page_id}/conversations");

        let mut threads = Vec::new();
        let mut after = String::new();
        let mut seen_cursors = HashSet::new();

        for _ in 0..5 {
            let mut query = vec![
                ("platform", "messenger".to_string()),
                ("fields", "id,participants,updated_time".to_string()),
                ("limit", "50".to_string()),
            ];
            if !after.is_empty() {
                query.push(("after", after.clone()));
            }
            let resp = self
                .http
                .get(&url)
                .header("Accept", "application/json")
                .bearer_auth(token)
                .query(&query)
                .send()
                .await
                .map_err(|e| {
                    tracing::warn!(%e, "graph.facebook.com conversations GET failed");
                    HubError::unavailable("Không kết nối được tới máy chủ Facebook.")
                })?;
            let data = self
                .parse_response(resp, "graph.facebook.com")
                .await
                .map_err(ApiError::into_hub_error)?;

            for row in data
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let members = row
                    .get("participants")
                    .and_then(|p| p.get("data"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let has_page = members
                    .iter()
                    .any(|m| pancake_id(m.get("id")).as_deref() == Some(account.id.as_str()));
                let others: Vec<&Value> = members
                    .iter()
                    .filter(|m| pancake_id(m.get("id")).as_deref() != Some(account.id.as_str()))
                    .collect();
                if !has_page || others.len() != 1 {
                    continue;
                }
                let Some(peer) = pancake_id(others[0].get("id")) else {
                    continue;
                };
                let remote = pancake_id(row.get("id"));
                let name = truncate_chars(
                    others[0]
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim(),
                    200,
                );
                threads.push(PemaHubThread {
                    id: peer.clone(),
                    name,
                    peer: Some(peer),
                    at: parse_timestamp_ms(row.get("updated_time")),
                    snippet: None,
                    unread: false,
                    comment: false,
                    livestream: false,
                    post: None,
                    tags: Vec::new(),
                    remote,
                });
            }
            if threads.len() >= limit {
                break;
            }
            let next_cursor = data
                .get("paging")
                .filter(|p| p.get("next").is_some())
                .and_then(|p| p.get("cursors"))
                .and_then(|c| c.get("after"))
                .and_then(Value::as_str)
                .map(str::to_string);
            match next_cursor {
                Some(c) if !c.is_empty() && seen_cursors.insert(c.clone()) => after = c,
                _ => break,
            }
        }
        Ok(threads)
    }

    pub(crate) async fn fetch_messages(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
        offset: usize,
    ) -> HubResult<Vec<PemaHubMessage>> {
        if account.provider == HubProvider::Facebook {
            return self.fetch_facebook_messages(account, thread).await;
        }
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let page_id = Self::safe_page_segment(&account.id).map_err(ApiError::into_hub_error)?;
        let conv_id = Self::safe_conv_segment(thread.remote.as_deref().unwrap_or(&thread.id))
            .map_err(ApiError::into_hub_error)?;
        let url = format!("{PK_PUBLIC_V1}/pages/{page_id}/conversations/{conv_id}/messages");
        let query = vec![
            ("page_access_token", token.to_string()),
            ("current_count", offset.to_string()),
        ];

        let resp = self
            .pk_get(&url, &query)
            .await
            .map_err(ApiError::into_hub_error)?;
        if resp.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(HubError::new(
                422,
                "PROVIDER",
                "Pancake chưa trả về danh sách tin nhắn hợp lệ.",
            ));
        }
        if let Some(returned_cid) = pancake_id(resp.get("conversation_id")) {
            if returned_cid != conv_id {
                return Err(HubError::new(
                    400,
                    "BINDING",
                    "Mã hội thoại trả về từ Pancake không khớp.",
                ));
            }
        }
        let rows = resp
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(normalize_pancake_message(account, thread, row)?);
        }
        Ok(out)
    }

    async fn fetch_facebook_messages(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
    ) -> HubResult<Vec<PemaHubMessage>> {
        let Some(remote) = thread.remote.as_deref() else {
            return Ok(Vec::new());
        };
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let conv_id = Self::safe_conv_segment(remote).map_err(ApiError::into_hub_error)?;
        let url = format!("{FB_GRAPH_V27}/{conv_id}/messages");
        let resp = self
            .http
            .get(&url)
            .header("Accept", "application/json")
            .bearer_auth(token)
            .query(&[
                ("fields", "id,message,created_time,from,to"),
                ("limit", "50"),
            ])
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, "graph.facebook.com messages GET failed");
                HubError::unavailable("Không kết nối được tới máy chủ Facebook.")
            })?;
        let data = self
            .parse_response(resp, "graph.facebook.com")
            .await
            .map_err(ApiError::into_hub_error)?;
        let mut out = Vec::new();
        for row in data
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(from_id) = row.get("from").and_then(|f| pancake_id(f.get("id"))) else {
                continue;
            };
            let Some(mid) = pancake_id(row.get("id")) else {
                continue;
            };
            let is_out = from_id == account.id;
            let from_name = row
                .get("from")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                .map(|s| truncate_chars(s.trim(), 200))
                .filter(|s| !s.is_empty());
            out.push(PemaHubMessage {
                id: mid,
                client_id: None,
                direction: if is_out {
                    Direction::Out
                } else {
                    Direction::In
                },
                at: parse_timestamp_ms(row.get("created_time")),
                text: row
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                images: Vec::new(),
                can_reply: false,
                can_private: false,
                private_sent: false,
                removed: false,
                comment_id: None,
                sender: Some(from_id),
                sender_name: from_name,
                parent: None,
            });
        }
        Ok(out)
    }

    pub(crate) async fn post_message(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
        payload: &Value,
    ) -> Result<String, ApiError> {
        if account.provider == HubProvider::Facebook {
            return self.post_facebook_text(account, thread, payload).await;
        }
        let token = self.require_token(account)?;
        let page_id = Self::safe_page_segment(&account.id)?;
        let conv_id = Self::safe_conv_segment(thread.remote.as_deref().unwrap_or(&thread.id))?;
        let url = format!("{PK_PUBLIC_V1}/pages/{page_id}/conversations/{conv_id}/messages");
        let query = vec![("page_access_token", token.to_string())];
        let resp = self.pk_post_json(&url, &query, payload).await?;
        if resp.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(ApiError::Rejected(HubError::new(
                422,
                "PROVIDER",
                "Pancake không xác nhận đã gửi tin nhắn.",
            )));
        }
        pancake_id(resp.get("id")).ok_or_else(|| ApiError::Unknown(HubError::unknown_outcome()))
    }

    async fn post_facebook_text(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
        payload: &Value,
    ) -> Result<String, ApiError> {
        let token = self.require_token(account)?;
        let page_id = Self::safe_page_segment(&account.id)?;
        let peer = thread
            .peer
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ApiError::Rejected(HubError::invalid("Thiếu người nhận Facebook.")))?;
        let text = payload
            .get("message")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::Rejected(HubError::invalid(
                    "Kênh Facebook trực tiếp chỉ hỗ trợ gửi tin nhắn văn bản.",
                ))
            })?;
        let url = format!("{FB_GRAPH_V27}/{page_id}/messages");
        let body = json!({
            "messaging_type": "RESPONSE",
            "recipient": { "id": peer },
            "message": { "text": text },
        });
        let resp = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, "graph.facebook.com messages POST failed");
                ApiError::Unknown(HubError::unknown_outcome())
            })?;
        let data = self.parse_response(resp, "graph.facebook.com").await?;
        pancake_id(data.get("message_id"))
            .ok_or_else(|| ApiError::Unknown(HubError::unknown_outcome()))
    }

    pub(crate) async fn upload_photo(
        &self,
        account: &StoredAccount,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, ApiError> {
        if account.provider != HubProvider::Pancake {
            return Err(ApiError::Rejected(HubError::invalid(
                "Tải ảnh lên Pancake chỉ áp dụng cho tài khoản kết nối qua Pancake.",
            )));
        }
        let token = self.require_token(account)?;
        let page_id = Self::safe_page_segment(&account.id)?;
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpeg",
            "image/webp" => "webp",
            _ => {
                return Err(ApiError::Rejected(HubError::new(
                    400,
                    "FORMAT",
                    "Pancake chỉ hỗ trợ ảnh PNG, JPEG hoặc WebP.",
                )))
            }
        };
        let url = format!("{PK_PUBLIC_V1}/pages/{page_id}/upload_contents");
        let part = Part::bytes(bytes.to_vec())
            .file_name(format!("photo.{ext}"))
            .mime_str(mime)
            .map_err(|_| ApiError::Rejected(HubError::invalid("Định dạng MIME không hợp lệ.")))?;
        let form = Form::new().part("file", part);

        let resp = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .query(&[("page_access_token", token)])
            .multipart(form)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(%e, "pages.fm upload_contents failed");
                ApiError::Unknown(HubError::unavailable(
                    "Không kết nối được tới Pancake để tải ảnh lên.",
                ))
            })?;
        let data = self.parse_response(resp, "pages.fm").await?;
        if data.get("success").and_then(Value::as_bool) != Some(true)
            || data.get("attachment_type").and_then(Value::as_str) != Some("PHOTO")
        {
            return Err(ApiError::Rejected(HubError::new(
                422,
                "UPLOAD",
                "Pancake chưa xác nhận tải ảnh.",
            )));
        }
        pancake_id(data.get("id")).ok_or_else(|| {
            ApiError::Rejected(HubError::new(
                422,
                "UPLOAD",
                "Pancake không trả về mã tệp sau khi tải ảnh.",
            ))
        })
    }

    pub(crate) async fn send_facebook_typing(
        &self,
        account: &StoredAccount,
        peer: &str,
    ) -> HubResult<()> {
        if account.provider != HubProvider::Facebook {
            return Ok(());
        }
        let Ok(token) = self.require_token(account) else {
            return Ok(());
        };
        let Ok(page_id) = Self::safe_page_segment(&account.id) else {
            return Ok(());
        };
        let url = format!("{FB_GRAPH_V27}/{page_id}/messages");
        let body = json!({
            "recipient": { "id": peer },
            "sender_action": "typing_on",
        });
        let _ = self
            .http
            .post(&url)
            .header("Accept", "application/json")
            .bearer_auth(token)
            .json(&body)
            .send()
            .await;
        Ok(())
    }

    pub(crate) async fn catalog(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
        kind: &str,
    ) -> HubResult<Value> {
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let page_id = Self::safe_page_segment(&account.id).map_err(ApiError::into_hub_error)?;
        let base = format!("{PK_PUBLIC_V1}/pages/{page_id}");

        match kind {
            "tags" => {
                let r = self
                    .pk_get(
                        &format!("{base}/tags"),
                        &[("page_access_token", token.to_string())],
                    )
                    .await
                    .map_err(ApiError::into_hub_error)?;
                let tags = parse_tags(r.get("tags"));
                Ok(serde_json::to_value(tags).unwrap_or_else(|_| json!([])))
            }
            "users" => {
                let r = self
                    .pk_get(
                        &format!("{base}/users"),
                        &[("page_access_token", token.to_string())],
                    )
                    .await
                    .map_err(ApiError::into_hub_error)?;
                let items: Vec<Value> = r
                    .get("users")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|u| {
                        let id = pancake_id(u.get("id"))?;
                        let name = truncate_chars(
                            u.get("name").and_then(Value::as_str).unwrap_or_default(),
                            200,
                        );
                        let online = u.get("is_online").and_then(Value::as_bool) == Some(true);
                        Some(json!({
                            "id": id,
                            "name": name,
                            "detail": if online { "Trực tuyến" } else { "" },
                        }))
                    })
                    .collect();
                Ok(Value::Array(items))
            }
            "post" => {
                let post_id = thread
                    .post
                    .as_deref()
                    .filter(|p| thread.comment && !p.is_empty() && !p.contains(','))
                    .ok_or_else(|| {
                        HubError::invalid("Hội thoại bình luận không có mã bài viết hợp lệ.")
                    })?;
                let r = self
                    .pk_get(
                        &format!("{base}/posts"),
                        &[
                            ("page_access_token", token.to_string()),
                            ("post_ids", post_id.to_string()),
                        ],
                    )
                    .await
                    .map_err(ApiError::into_hub_error)?;
                let prefixed = format!("{}_{post_id}", account.id);
                let post = r
                    .get("posts")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find(|p| {
                            pancake_id(p.get("page_id")).as_deref() == Some(account.id.as_str())
                                && matches!(
                                    pancake_id(p.get("id")).as_deref(),
                                    Some(id) if id == post_id || id == prefixed
                                )
                        })
                    })
                    .ok_or_else(|| {
                        HubError::new(404, "POST", "Không đọc được bài viết gốc.")
                    })?;
                let id = pancake_id(post.get("id")).unwrap_or_else(|| post_id.to_string());
                let body = truncate_chars(
                    post.get("message")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("[Bài viết không có chữ]"),
                    32000,
                );
                let comments = post
                    .get("comment_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                Ok(json!([{
                    "id": id,
                    "name": format!("Bài viết {id}"),
                    "body": body,
                    "detail": format!("{comments} bình luận"),
                }]))
            }
            "quick" => {
                let r = self
                    .pk_get(
                        &format!("{base}/quick_replies"),
                        &[("page_access_token", token.to_string())],
                    )
                    .await
                    .map_err(ApiError::into_hub_error)?;
                let topics = self
                    .pk_get(
                        &format!("{base}/quick_reply_topics"),
                        &[("page_access_token", token.to_string())],
                    )
                    .await
                    .ok()
                    .and_then(|t| t.get("quick_reply_topics").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                let items: Vec<Value> = r
                    .get("quick_replies")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|q| {
                        let id = pancake_id(q.get("id"))?;
                        let parts = q
                            .get("messages")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        let body = parts
                            .iter()
                            .filter_map(|p| p.get("message").and_then(Value::as_str))
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join("\n");
                        let has_media = parts.iter().any(|p| {
                            p.get("photos")
                                .and_then(Value::as_array)
                                .is_some_and(|a| !a.is_empty())
                                || p.get("files")
                                    .and_then(Value::as_array)
                                    .is_some_and(|a| !a.is_empty())
                        });
                        let topic_name = q.get("topic_id").and_then(|tid| {
                            topics
                                .iter()
                                .find(|t| t.get("id") == Some(tid))
                                .and_then(|t| t.get("text"))
                                .and_then(Value::as_str)
                        });
                        let shortcut = q
                            .get("shortcut")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let name = if !shortcut.is_empty() {
                            truncate_chars(shortcut, 200)
                        } else if !body.is_empty() {
                            truncate_chars(&body, 40)
                        } else {
                            "Mẫu không có chữ".to_string()
                        };
                        let mut details = Vec::new();
                        if let Some(tn) = topic_name.filter(|s| !s.is_empty()) {
                            details.push(tn);
                        }
                        if has_media {
                            details.push("Chỉ chèn phần chữ, bỏ qua tệp");
                        }
                        Some(json!({
                            "id": id,
                            "name": name,
                            "body": body,
                            "detail": details.join(" · "),
                        }))
                    })
                    .collect();
                Ok(Value::Array(items))
            }
            _ => Err(HubError::invalid("Loại danh mục Pancake không hợp lệ.")),
        }
    }

    pub(crate) async fn thread_op(
        &self,
        account: &StoredAccount,
        thread: &PemaHubThread,
        op: &str,
        body: &Value,
    ) -> HubResult<Value> {
        let token = self.require_token(account).map_err(ApiError::into_hub_error)?;
        let page_id = Self::safe_page_segment(&account.id).map_err(ApiError::into_hub_error)?;
        let conv_id = Self::safe_conv_segment(thread.remote.as_deref().unwrap_or(&thread.id))
            .map_err(ApiError::into_hub_error)?;
        if !matches!(op, "read" | "unread" | "tags" | "assign") {
            return Err(HubError::invalid("Thao tác hội thoại không được hỗ trợ."));
        }
        let url = format!("{PK_PUBLIC_V1}/pages/{page_id}/conversations/{conv_id}/{op}");
        self.pk_post_json(&url, &[("page_access_token", token.to_string())], body)
            .await
            .map_err(ApiError::into_hub_error)
    }

    pub(crate) async fn list_user_pages(&self, user_token: &str) -> HubResult<Vec<UserPage>> {
        let token = user_token.trim();
        if token.is_empty() || token.len() > 8192 {
            return Err(HubError::invalid("User Access Token không hợp lệ."));
        }
        let r = self
            .pk_get(
                PK_USER_V1,
                &[
                    ("access_token", token.to_string()),
                    (
                        "fields",
                        "activated{id,name,username,settings{page_access_token}}".to_string(),
                    ),
                ],
            )
            .await
            .map_err(ApiError::into_hub_error)?;

        let source = r
            .get("categorized")
            .and_then(|c| c.get("activated"))
            .or_else(|| {
                r.get("pages")
                    .and_then(|p| p.get("categorized"))
                    .and_then(|c| c.get("activated"))
            })
            .or_else(|| r.get("pages").and_then(|p| p.get("activated")))
            .or_else(|| r.get("activated"))
            .or_else(|| r.get("pages"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut pages = Vec::new();
        for p in source {
            if p.get("activated").and_then(Value::as_bool) == Some(false)
                || p.get("is_removed").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            let Some(id) = pancake_id(p.get("id")) else {
                continue;
            };
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .or_else(|| p.get("username").and_then(Value::as_str))
                .map(|s| truncate_chars(s.trim(), 200))
                .unwrap_or_else(|| format!("Page {id}"));
            let page_token = p
                .get("settings")
                .and_then(|s| s.get("page_access_token"))
                .or_else(|| p.get("page_access_token"))
                .or_else(|| p.get("data").and_then(|d| d.get("page_access_token")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty() && !t.contains('*'))
                .map(str::to_string);
            pages.push(UserPage {
                id,
                name,
                available: page_token.is_some(),
                access_token: page_token,
            });
        }
        Ok(pages)
    }

    pub(crate) async fn generate_page_token(
        &self,
        user_token: &str,
        page_id: &str,
    ) -> HubResult<String> {
        let token = user_token.trim();
        if token.is_empty() || token.len() > 8192 {
            return Err(HubError::invalid("User Access Token không hợp lệ."));
        }
        let pid = Self::safe_page_segment(page_id).map_err(ApiError::into_hub_error)?;
        let url = format!("{PK_USER_V1}/{pid}/generate_page_access_token");
        let r = self
            .pk_post_json(
                &url,
                &[
                    ("access_token", token.to_string()),
                    ("page_id", pid.to_string()),
                ],
                &json!({}),
            )
            .await
            .map_err(ApiError::into_hub_error)?;
        let page_token = r
            .get("settings")
            .and_then(|s| s.get("page_access_token"))
            .or_else(|| r.get("page_access_token"))
            .or_else(|| r.get("data").and_then(|d| d.get("page_access_token")))
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty() && !t.contains('*'))
            .ok_or_else(|| {
                HubError::conflict(
                    "VERIFY",
                    "Không lấy được Page Access Token từ Pancake. Hãy nhập token trực tiếp.",
                )
            })?;
        Ok(page_token.to_string())
    }
}
