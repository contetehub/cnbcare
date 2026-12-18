//! One Zalo Official Account (OA) as a channel of the agent: webhook MAC verification,
//! inbound attachment caching to shared media storage, access filtering, plain-text outgoing
//! sanitization, and CS API delivery through `zalo-oa-api`.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use serde_json::{Map, Value};
use zalo_domain::{
    keeps_chat, resolve_shared_media_path, should_respond, split_reply, to_inbound, to_observed,
    write_shared_media_bytes, AccountConfig, ChannelCapabilities, ChannelSendError,
    OutboundMessage, MAX_SHARED_MEDIA_BYTES,
};
use zalo_format::lam_sach_theo_cau_hinh;
use zalo_oa_api::{
    oa_webhook_to_zalo_inbound, parse_oa_webhook, verify_oa_webhook_signature, OaApiError,
    OaStoredCredentials, OaTokenManager, PersistCredentialsFn, ZaloOaClient, OA_MAX_TEXT_CHARS,
    OA_SIGNATURE_HEADER,
};

use crate::{channel_name, ArchiveFn, HeardFn, ObserveFn, ReceiveFn};

const SEEN_IDS_MAX: usize = 512;
const MAX_INBOUND_MEDIA_BYTES: usize = MAX_SHARED_MEDIA_BYTES as usize;

/// Construction parameters for [`ZaloOaChannel`].
pub struct ZaloOaChannelConfig {
    pub account: AccountConfig,
    pub credentials: OaStoredCredentials,
    pub persist_credentials: PersistCredentialsFn,
    pub shared_media_dir: PathBuf,
    pub oauth_url: Option<String>,
    pub api_base: Option<String>,
    pub heard: Option<HeardFn>,
    pub observe: Option<ObserveFn>,
    pub archive: Option<ArchiveFn>,
}

struct OaInner {
    name: String,
    account: RwLock<AccountConfig>,
    capabilities: ChannelCapabilities,
    oa_name: RwLock<String>,
    listening: AtomicBool,
    credentials: OaStoredCredentials,
    persist_credentials: PersistCredentialsFn,
    shared_media_dir: PathBuf,
    oauth_url: Option<String>,
    api_base: Option<String>,
    heard: Option<HeardFn>,
    observe: Option<ObserveFn>,
    archive: Option<ArchiveFn>,
    client: RwLock<Option<ZaloOaClient>>,
    receive: RwLock<Option<ReceiveFn>>,
    seen_ids: Mutex<VecDeque<String>>,
}

/// Thread-safe Zalo Official Account channel receiving webhooks and sending via Zalo OA CS APIs.
pub struct ZaloOaChannel {
    inner: Arc<OaInner>,
}

impl fmt::Debug for ZaloOaChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZaloOaChannel")
            .field("name", &self.inner.name)
            .field("app_id", &self.inner.credentials.app_id)
            .field("oa_name", &self.oa_name())
            .field("listening", &self.listening())
            .finish()
    }
}

impl ZaloOaChannel {
    pub fn new(config: ZaloOaChannelConfig) -> Self {
        let name = channel_name(&config.account.id);
        let capabilities = ChannelCapabilities {
            max_text_chars: Some(OA_MAX_TEXT_CHARS),
            markdown: false,
            streaming: false,
        };
        let inner = OaInner {
            name,
            account: RwLock::new(config.account),
            capabilities,
            oa_name: RwLock::new(String::new()),
            listening: AtomicBool::new(false),
            credentials: config.credentials,
            persist_credentials: config.persist_credentials,
            shared_media_dir: config.shared_media_dir,
            oauth_url: config.oauth_url,
            api_base: config.api_base,
            heard: config.heard,
            observe: config.observe,
            archive: config.archive,
            client: RwLock::new(None),
            receive: RwLock::new(None),
            seen_ids: Mutex::new(VecDeque::with_capacity(SEEN_IDS_MAX)),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn name(&self) -> &str {
        &self.inner.name
    }

    pub fn account(&self) -> AccountConfig {
        self.inner
            .account
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Hot-updates the account settings without restarting the channel.
    pub fn set_account(&self, account: AccountConfig) {
        *self
            .inner
            .account
            .write()
            .unwrap_or_else(|e| e.into_inner()) = account;
    }

    pub fn capabilities(&self) -> ChannelCapabilities {
        self.inner.capabilities
    }

    pub fn oa_name(&self) -> String {
        self.inner
            .oa_name
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn listening(&self) -> bool {
        self.inner.listening.load(Ordering::Acquire)
    }

    /// Initializes the OA token manager and API client, verifies credentials via `get_oa_info`,
    /// and enables webhook intake.
    pub async fn start(&self, receive: ReceiveFn) -> Result<(), String> {
        let tokens = Arc::new(
            OaTokenManager::new(
                self.inner.credentials.clone(),
                Arc::clone(&self.inner.persist_credentials),
                self.inner.oauth_url.clone(),
            )
            .map_err(|err| err.to_string())?,
        );
        let client = ZaloOaClient::new(tokens, self.inner.api_base.clone())
            .map_err(|err| err.to_string())?;
        let profile = client.get_oa_info().await.map_err(|err| err.to_string())?;

        *self
            .inner
            .client
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(client);
        *self
            .inner
            .receive
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(receive);
        *self
            .inner
            .oa_name
            .write()
            .unwrap_or_else(|e| e.into_inner()) = profile.name;
        self.inner.listening.store(true, Ordering::Release);

        Ok(())
    }

    /// Stops listening and clears runtime client and callback handles.
    pub async fn stop(&self) {
        self.inner.listening.store(false, Ordering::Release);
        *self
            .inner
            .receive
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .inner
            .client
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.inner
            .oa_name
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Verifies the `x-zevent-signature` MAC header; fails closed when the channel is not
    /// listening or the signature header is missing.
    pub fn verify_webhook(
        &self,
        headers: &http::HeaderMap,
        raw_body: &[u8],
        timestamp: &str,
    ) -> bool {
        if !self.listening() {
            return false;
        }
        let Some(signature) = headers
            .get(OA_SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return false;
        };
        verify_oa_webhook_signature(
            &self.inner.credentials.app_id,
            &self.inner.credentials.oa_secret_key,
            raw_body,
            timestamp,
            signature,
        )
    }

    /// Processes one verified Zalo OA webhook payload.
    pub async fn handle_webhook(&self, payload: &Value) -> Result<(), String> {
        if !self.listening() {
            return Ok(());
        }
        let Some(receive) = self
            .inner
            .receive
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Ok(());
        };
        let client = self
            .inner
            .client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let account = self.account();
        let parsed = parse_oa_webhook(&account.id, payload)?;
        let Some(msg) = oa_webhook_to_zalo_inbound(&account.id, &parsed) else {
            tracing::debug!(
                "oa {}: webhook event {} ignored",
                account.id,
                parsed.event_name
            );
            return Ok(());
        };

        if !msg.message_id.is_empty() {
            let mut seen = self
                .inner
                .seen_ids
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if seen.iter().any(|existing| existing == &msg.message_id) {
                tracing::debug!(
                    "oa {}: duplicate webhook message {} ignored",
                    account.id,
                    msg.message_id
                );
                return Ok(());
            }
            if seen.len() >= SEEN_IDS_MAX {
                seen.pop_front();
            }
            seen.push_back(msg.message_id.clone());
        }

        let mut shared_media_paths: Vec<String> = Vec::new();
        if let Some(ref client) = client {
            for (idx, att) in parsed.attachments.iter().enumerate() {
                let url = att.url.trim();
                if url.is_empty() {
                    continue;
                }
                match client.download_media_url(url, MAX_INBOUND_MEDIA_BYTES).await {
                    Ok((bytes, content_type)) => {
                        let http_mime = content_type
                            .split(';')
                            .next()
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let mime_override = att
                            .mime_type
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("application/octet-stream"))
                            .or(http_mime)
                            .map(str::to_string);
                        let filename_hint = att
                            .filename
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                default_inbound_filename(
                                    &att.kind,
                                    &msg.message_id,
                                    idx,
                                    mime_override.as_deref(),
                                )
                            });
                        let shared_dir = self.inner.shared_media_dir.clone();
                        let write_res = tokio::task::spawn_blocking(move || {
                            write_shared_media_bytes(
                                &shared_dir,
                                "inbound",
                                &filename_hint,
                                &bytes,
                                mime_override.as_deref(),
                            )
                        })
                        .await;
                        match write_res {
                            Ok(Ok(saved)) => {
                                shared_media_paths.push(saved.rel_path);
                            }
                            Ok(Err(err)) => {
                                tracing::warn!(
                                    "oa {}: failed to save inbound media attachment ({}): {}",
                                    account.id,
                                    att.kind,
                                    err
                                );
                            }
                            Err(err) => {
                                tracing::warn!(
                                    "oa {}: media write worker failed ({}): {}",
                                    account.id,
                                    att.kind,
                                    err
                                );
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            "oa {}: failed to download inbound media attachment ({}): {}",
                            account.id,
                            att.kind,
                            err
                        );
                    }
                }
            }
        }

        let initial_keeps = keeps_chat(&account, &msg.thread_id, msg.is_group);
        if let Some(ref archive) = self.inner.archive {
            if initial_keeps {
                archive(msg.clone()).await;
            }
        }

        if let Some(ref heard) = self.inner.heard {
            if !msg.is_self {
                heard(msg.clone()).await;
            }
        }

        let account = self.account();
        let decision = should_respond(&account, &msg);
        let keeps = keeps_chat(&account, &msg.thread_id, msg.is_group);

        if let Some(ref observe) = self.inner.observe {
            if !msg.is_self && keeps {
                if let Some(observed) = to_observed(&self.inner.name, &msg, decision.respond) {
                    observe(observed).await;
                }
            }
        }

        if !decision.respond {
            tracing::debug!("oa {}: not answered ({})", account.id, decision.reason);
            return Ok(());
        }

        let mut extra_map = HashMap::new();
        if !shared_media_paths.is_empty() {
            if let Ok(serialized) = serde_json::to_string(&shared_media_paths) {
                extra_map.insert("shared_media_paths".to_string(), serialized);
            }
        }
        let oa_name = self.oa_name();
        if !oa_name.is_empty() {
            extra_map.insert("account_owner_name".to_string(), oa_name);
        }
        let extra = if extra_map.is_empty() {
            None
        } else {
            Some(&extra_map)
        };
        receive(to_inbound(&msg, extra, keeps)).await;

        Ok(())
    }

    /// Sanitizes an outgoing reply for plain-text OA CS API delivery; returns `None` if blocked.
    pub fn prepare(&self, text: &str) -> Option<String> {
        let cleaned = lam_sach_theo_cau_hinh(text, false);
        let account_id = self.account().id;
        if cleaned.chan {
            tracing::error!(
                "oa {}: a reply that leaks the system prompt was not sent ({} chars)",
                account_id,
                text.chars().count()
            );
            return None;
        }
        if !cleaned.da_sua.is_empty() {
            tracing::info!(
                "oa {}: reply cleaned before sending: {}",
                account_id,
                cleaned.da_sua.join(", ")
            );
        }
        Some(cleaned.text)
    }

    /// Sends one plain-text outbound CS message via `send_cs_text`.
    pub async fn send(&self, message: &OutboundMessage) -> Result<(), ChannelSendError> {
        let client = self
            .inner
            .client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| ChannelSendError::retryable("the OA channel is not running", None))?;

        let quote_message_id = if message.part == 1 {
            message
                .reply_to
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        };

        client
            .send_cs_text(&message.conversation_id, &message.text, quote_message_id)
            .await
            .map(|_| ())
            .map_err(|err| oa_send_error(&err))
    }

    /// Uploads and sends image/file attachments (from `file_path` in shared media dir or
    /// `data_base64`) plus optional caption/text via Zalo OA CS endpoints.
    pub async fn send_attachments(
        &self,
        recipient_user_id: &str,
        text: &str,
        attachments: &[Value],
    ) -> Result<Map<String, Value>, ChannelSendError> {
        let client = self
            .inner
            .client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| ChannelSendError::retryable("the OA channel is not running", None))?;

        let mut pending_text = if !text.trim().is_empty() {
            let cleaned = lam_sach_theo_cau_hinh(text, false);
            if cleaned.chan {
                tracing::error!(
                    "oa {}: a reply that leaks the system prompt was not sent",
                    self.account().id
                );
                return Err(ChannelSendError::permanent("the channel refused the reply"));
            }
            let trimmed = cleaned.text.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        } else {
            None
        };

        if attachments.is_empty() && pending_text.is_none() {
            return Err(ChannelSendError::permanent(
                "no attachments or text to send",
            ));
        }

        let mut last_msg_id: Option<String> = None;
        let mut msg_ids: Vec<String> = Vec::new();

        for item in attachments {
            let obj = item.as_object().ok_or_else(|| {
                ChannelSendError::permanent("attachment entry must be a JSON object")
            })?;

            let filename_override = obj
                .get("filename")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mime_override = obj
                .get("mime_type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let file_path = obj
                .get("file_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let data_base64 = obj
                .get("data_base64")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let (filename, mime_type, bytes) = if let Some(req_path) = file_path {
                let resolved = resolve_shared_media_path(
                    &self.inner.shared_media_dir,
                    req_path,
                    filename_override,
                    mime_override,
                )
                .map_err(ChannelSendError::permanent)?;
                let bytes = tokio::fs::read(&resolved.full_path).await.map_err(|err| {
                    ChannelSendError::permanent(format!(
                        "failed to read attachment '{}': {err}",
                        resolved.rel_path
                    ))
                })?;
                (resolved.filename, resolved.mime_type, bytes)
            } else if let Some(b64) = data_base64 {
                let bytes = BASE64_STANDARD.decode(b64).map_err(|err| {
                    ChannelSendError::permanent(format!("invalid attachment base64: {err}"))
                })?;
                if bytes.is_empty() {
                    return Err(ChannelSendError::permanent("attachment data is empty"));
                }
                let filename = filename_override
                    .map(str::to_string)
                    .unwrap_or_else(|| "attachment.bin".to_string());
                let mime_type = mime_override
                    .map(str::to_string)
                    .unwrap_or_else(|| guess_mime_from_filename(&filename).to_string());
                (filename, mime_type, bytes)
            } else {
                return Err(ChannelSendError::permanent(
                    "attachment must specify either file_path or data_base64",
                ));
            };

            if is_oa_image(&filename, &mime_type) {
                let effective_mime = if mime_type.eq_ignore_ascii_case("application/octet-stream") {
                    guess_mime_from_filename(&filename).to_string()
                } else {
                    mime_type
                };
                let attachment_id = client
                    .upload_image(&filename, &effective_mime, &bytes)
                    .await
                    .map_err(|err| oa_send_error(&err))?;
                let caption = if pending_text
                    .as_ref()
                    .is_some_and(|t| t.chars().count() <= OA_MAX_TEXT_CHARS)
                {
                    pending_text.take()
                } else {
                    None
                };
                let msg_id = client
                    .send_cs_image(recipient_user_id, &attachment_id, caption.as_deref())
                    .await
                    .map_err(|err| oa_send_error(&err))?;
                if !msg_id.is_empty() {
                    last_msg_id = Some(msg_id.clone());
                    msg_ids.push(msg_id);
                }
            } else {
                let file_token = client
                    .upload_file(&filename, &mime_type, &bytes)
                    .await
                    .map_err(|err| oa_send_error(&err))?;
                let msg_id = client
                    .send_cs_file(recipient_user_id, &file_token)
                    .await
                    .map_err(|err| oa_send_error(&err))?;
                if !msg_id.is_empty() {
                    last_msg_id = Some(msg_id.clone());
                    msg_ids.push(msg_id);
                }
            }
        }

        if let Some(remaining_text) = pending_text {
            let parts = split_reply(&remaining_text, Some(OA_MAX_TEXT_CHARS));
            for part in parts {
                let msg_id = client
                    .send_cs_text(recipient_user_id, &part, None)
                    .await
                    .map_err(|err| oa_send_error(&err))?;
                if !msg_id.is_empty() {
                    last_msg_id = Some(msg_id.clone());
                    msg_ids.push(msg_id);
                }
            }
        }

        let mut result = Map::new();
        result.insert(
            "msg_id".to_string(),
            last_msg_id.map(Value::String).unwrap_or(Value::Null),
        );
        if !msg_ids.is_empty() {
            result.insert(
                "msg_ids".to_string(),
                Value::Array(msg_ids.into_iter().map(Value::String).collect()),
            );
        }
        Ok(result)
    }

    /// Zalo OA API does not expose a typing indicator endpoint; returns `Ok(())`.
    pub async fn typing(
        &self,
        _conversation_id: &str,
        _metadata: &HashMap<String, String>,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn oa_send_error(err: &OaApiError) -> ChannelSendError {
    ChannelSendError::new(err.to_string(), err.is_retryable(), None)
}

fn is_oa_image(filename: &str, mime_type: &str) -> bool {
    let ext_is_image = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif"));
    if ext_is_image {
        return true;
    }
    let mime = mime_type
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "image/jpeg" | "image/jpg" | "image/png" | "image/webp" | "image/gif"
    )
}

fn guess_mime_from_filename(filename: &str) -> &'static str {
    match Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("pdf") => "application/pdf",
        Some("doc") => "application/msword",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xls") => "application/vnd.ms-excel",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("pptx") => {
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        }
        Some("txt") => "text/plain",
        Some("csv") => "text/csv",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

fn default_inbound_filename(
    kind: &str,
    message_id: &str,
    idx: usize,
    mime_type: Option<&str>,
) -> String {
    let kind_lower = kind.to_ascii_lowercase();
    let safe_kind = match kind_lower.as_str() {
        "image" | "photo" => "image",
        "video" => "video",
        "audio" | "voice" => "audio",
        "gif" => "gif",
        "sticker" => "sticker",
        _ => "file",
    };
    let id_part = if message_id.trim().is_empty() {
        "oa".to_string()
    } else {
        message_id.trim().chars().take(24).collect()
    };
    let ext = mime_type
        .and_then(guess_ext_from_mime)
        .unwrap_or(match safe_kind {
            "image" => ".jpg",
            "gif" => ".gif",
            "video" => ".mp4",
            "audio" => ".m4a",
            _ => ".bin",
        });
    format!("{safe_kind}-{id_part}-{}{ext}", idx + 1)
}

fn guess_ext_from_mime(mime_type: &str) -> Option<&'static str> {
    match mime_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => Some(".jpg"),
        "image/png" => Some(".png"),
        "image/webp" => Some(".webp"),
        "image/gif" => Some(".gif"),
        "video/mp4" => Some(".mp4"),
        "audio/mpeg" => Some(".mp3"),
        "audio/mp4" => Some(".m4a"),
        "audio/ogg" => Some(".ogg"),
        "audio/wav" => Some(".wav"),
        "application/pdf" => Some(".pdf"),
        "application/msword" => Some(".doc"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some(".docx"),
        "application/vnd.ms-excel" => Some(".xls"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some(".xlsx"),
        "application/vnd.ms-powerpoint" => Some(".ppt"),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => Some(".pptx"),
        "text/plain" => Some(".txt"),
        "text/csv" => Some(".csv"),
        "application/zip" => Some(".zip"),
        _ => None,
    }
}
