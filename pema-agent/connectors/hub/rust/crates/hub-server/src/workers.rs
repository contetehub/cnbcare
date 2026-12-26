use std::time::Duration;

use hub_proto::{sign_connector, ChannelRegister, ConnectorKind, OutboxRecord, PROTOCOL};
use hub_store::HookEvent;
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::state::{max_text_chars_for, AppState};

const REGISTRAR_INTERVAL: Duration = Duration::from_secs(60);
const PUMP_IDLE_INTERVAL: Duration = Duration::from_millis(500);
const CLAIM_BATCH: i64 = 20;
const MAX_HOOK_ATTEMPTS: i32 = 12;
const MAX_OUTBOX_ATTEMPTS: i32 = 8;

pub fn spawn_workers(state: AppState, shutdown_rx: watch::Receiver<bool>) -> Vec<tokio::task::JoinHandle<()>> {
    let registrar = tokio::spawn(run_channel_registrar(state.clone(), shutdown_rx.clone()));
    let inbound = tokio::spawn(run_inbound_pump(state.clone(), shutdown_rx.clone()));
    let outbox = tokio::spawn(run_outbox_pump(state, shutdown_rx));
    vec![registrar, inbound, outbox]
}

/// Gửi `DELETE {AGENT_URL}/v1/hooks/connectors/channels/{channel}` khi tắt hoặc xóa tài khoản.
pub async fn unregister_channel(state: &AppState, connector: ConnectorKind, channel: &str) {
    let key = state.config.connector_key(connector);
    if key.is_empty() {
        return;
    }
    let path = format!("/v1/hooks/connectors/channels/{channel}");
    let url = format!("{}{path}", state.config.agent_url);
    let headers = sign_connector(key, connector.as_str(), "DELETE", &path, &[], hub_proto::now_s());

    let mut req = state.agent_http.delete(&url);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() || resp.status().as_u16() == 404 => {
            debug!(connector = %connector, channel, "unregistered channel from agent");
        }
        Ok(resp) => {
            warn!(
                connector = %connector,
                channel,
                status = resp.status().as_u16(),
                "agent rejected channel unregister"
            );
        }
        Err(err) => {
            warn!(connector = %connector, channel, %err, "failed to unregister channel from agent");
        }
    }
}

async fn run_channel_registrar(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        register_enabled_channels(&state).await;

        tokio::select! {
            biased;
            _ = wait_shutdown(&mut shutdown_rx) => break,
            _ = state.registrar_notify.notified() => {},
            _ = tokio::time::sleep(REGISTRAR_INTERVAL) => {},
        }
    }
    info!("channel registrar worker stopped");
}

async fn register_enabled_channels(state: &AppState) {
    let accounts = match state.store.list_accounts(None).await {
        Ok(list) => list,
        Err(err) => {
            warn!(%err, "channel registrar failed to list accounts");
            return;
        }
    };

    for acc in accounts {
        if !acc.enabled {
            continue;
        }
        let key = state.config.connector_key(acc.connector);
        if key.is_empty() {
            continue;
        }

        let payload = ChannelRegister {
            protocol: PROTOCOL,
            callback_url: state.config.callback_url_for(acc.connector),
            max_text_chars: Some(max_text_chars_for(acc.connector) as u32),
            markdown: false,
            rules: String::new(),
            disabled_tools: Vec::new(),
            require_role: acc.require_role,
        };
        let Ok(body) = serde_json::to_vec(&payload) else {
            continue;
        };

        let path = format!("/v1/hooks/connectors/channels/{}", acc.channel_name);
        let url = format!("{}{path}", state.config.agent_url);
        let headers = sign_connector(
            key,
            acc.connector.as_str(),
            "PUT",
            &path,
            &body,
            hub_proto::now_s(),
        );

        let mut req = state
            .agent_http
            .put(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body);
        for (k, v) in headers {
            req = req.header(k, v);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                debug!(
                    connector = %acc.connector,
                    channel = %acc.channel_name,
                    "registered channel with agent"
                );
            }
            Ok(resp) => {
                warn!(
                    connector = %acc.connector,
                    channel = %acc.channel_name,
                    status = resp.status().as_u16(),
                    "agent rejected channel registration"
                );
            }
            Err(err) => {
                warn!(
                    connector = %acc.connector,
                    channel = %acc.channel_name,
                    %err,
                    "failed to register channel with agent"
                );
            }
        }
    }
}

async fn run_inbound_pump(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let mut worked = false;
        for connector in ConnectorKind::ALL {
            let key = state.config.connector_key(connector);
            if key.is_empty() {
                continue;
            }
            let jobs = match state.store.claim_hooks(connector, CLAIM_BATCH).await {
                Ok(jobs) => jobs,
                Err(err) => {
                    warn!(%connector, %err, "inbound pump failed to claim hooks");
                    continue;
                }
            };
            if jobs.is_empty() {
                continue;
            }
            worked = true;

            for job in jobs {
                let (suffix, body_res) = match &job.event {
                    HookEvent::Inbound(ev) => ("inbound", serde_json::to_vec(ev)),
                    HookEvent::Observed(ev) => ("observed", serde_json::to_vec(ev)),
                };
                let body = match body_res {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        let _ = state
                            .store
                            .fail_hook(job.id, &format!("json serialize error: {err}"), 0, true)
                            .await;
                        continue;
                    }
                };

                let path = format!("/v1/hooks/connectors/channels/{}/{suffix}", job.channel);
                let url = format!("{}{path}", state.config.agent_url);
                let headers = sign_connector(
                    key,
                    connector.as_str(),
                    "POST",
                    &path,
                    &body,
                    hub_proto::now_s(),
                );

                let mut req = state
                    .agent_http
                    .post(&url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body);
                for (k, v) in headers {
                    req = req.header(k, v);
                }

                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        if let Err(err) = state.store.complete_hook(job.id).await {
                            warn!(hook_id = job.id, %err, "failed to complete hook");
                        }
                    }
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        if status == 404 {
                            state.registrar_notify.notify_one();
                        }
                        let permanent = matches!(status, 400 | 422);
                        let give_up = permanent || job.attempts >= MAX_HOOK_ATTEMPTS;
                        let delay = retry_backoff_s(job.attempts);
                        let msg = format!("agent HTTP {status}");
                        warn!(
                            hook_id = job.id,
                            channel = %job.channel,
                            status,
                            attempts = job.attempts,
                            give_up,
                            "inbound delivery failed"
                        );
                        let _ = state.store.fail_hook(job.id, &msg, delay, give_up).await;
                    }
                    Err(err) => {
                        let give_up = job.attempts >= MAX_HOOK_ATTEMPTS;
                        let delay = retry_backoff_s(job.attempts);
                        let msg = format!("agent transport error: {err}");
                        warn!(
                            hook_id = job.id,
                            channel = %job.channel,
                            attempts = job.attempts,
                            give_up,
                            %err,
                            "inbound transport failed"
                        );
                        let _ = state.store.fail_hook(job.id, &msg, delay, give_up).await;
                    }
                }
            }
        }

        if !worked {
            tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                _ = tokio::time::sleep(PUMP_IDLE_INTERVAL) => {},
            }
        }
    }
    info!("inbound queue pump stopped");
}

async fn run_outbox_pump(state: AppState, mut shutdown_rx: watch::Receiver<bool>) {
    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let rows = match state.store.claim_outbox(CLAIM_BATCH).await {
            Ok(rows) => rows,
            Err(err) => {
                warn!(%err, "outbox pump failed to claim rows");
                tokio::select! {
                    biased;
                    _ = wait_shutdown(&mut shutdown_rx) => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                }
            }
        };

        if rows.is_empty() {
            tokio::select! {
                biased;
                _ = wait_shutdown(&mut shutdown_rx) => break,
                _ = state.outbox_notify.notified() => {},
                _ = tokio::time::sleep(PUMP_IDLE_INTERVAL) => {},
            }
            continue;
        }

        for raw in rows {
            let fallback_id = raw.get("id").and_then(|v| v.as_i64());
            let record: OutboxRecord = match serde_json::from_value(raw) {
                Ok(rec) => rec,
                Err(err) => {
                    warn!(?fallback_id, %err, "corrupt outbox record");
                    if let Some(id) = fallback_id {
                        let _ = state
                            .store
                            .mark_outbox_failed(id, "Bản ghi hàng gửi không hợp lệ.", None, false)
                            .await;
                    }
                    continue;
                }
            };

            process_outbox_record(&state, &record).await;
        }
    }
    info!("outbox pump stopped");
}

async fn process_outbox_record(state: &AppState, rec: &OutboxRecord) {
    let acc = match state.store.get_account(&rec.account_key).await {
        Ok(Some(acc)) => acc,
        Ok(None) => {
            let _ = state
                .store
                .mark_outbox_failed(rec.id, "Tài khoản không còn tồn tại.", None, false)
                .await;
            return;
        }
        Err(err) => {
            warn!(outbox_id = rec.id, %err, "failed to load account for outbox");
            let retry = (rec.attempts < MAX_OUTBOX_ATTEMPTS).then(|| retry_backoff_s(rec.attempts));
            let _ = state
                .store
                .mark_outbox_failed(rec.id, "Không đọc được thông tin tài khoản.", retry, false)
                .await;
            return;
        }
    };

    if !acc.enabled {
        let retry = (rec.attempts < MAX_OUTBOX_ATTEMPTS).then_some(30);
        let _ = state
            .store
            .mark_outbox_failed(rec.id, "Tài khoản đang tắt.", retry, false)
            .await;
        return;
    }

    let dispatch_res: hub_proto::HubResult<Option<String>> = match rec.connector {
        ConnectorKind::Pancake => state
            .pancake
            .dispatch_outbox(&acc, rec)
            .await
            .map(|out| out.platform_message_id),
        ConnectorKind::Tiktok => state
            .tiktok
            .dispatch_outbox(&acc, rec)
            .await
            .map(|out| out.platform_message_id),
    };

    match dispatch_res {
        Ok(platform_message_id) => {
            if let Err(err) = state
                .store
                .mark_outbox_sent(rec.id, platform_message_id.as_deref())
                .await
            {
                warn!(outbox_id = rec.id, %err, "failed to mark outbox row sent");
            }
        }
        Err(err) => {
            let unknown = err.code == "UNKNOWN";
            let retry_after_s = if !unknown && err.retryable && rec.attempts < MAX_OUTBOX_ATTEMPTS {
                let secs = err
                    .retry_after_s
                    .map(|s| s.ceil().max(1.0) as i64)
                    .unwrap_or_else(|| retry_backoff_s(rec.attempts));
                Some(secs)
            } else {
                None
            };
            warn!(
                outbox_id = rec.id,
                connector = %rec.connector,
                code = %err.code,
                retryable = err.retryable,
                unknown,
                attempts = rec.attempts,
                "outbox dispatch failed"
            );
            let _ = state
                .store
                .mark_outbox_failed(rec.id, &err.message, retry_after_s, unknown)
                .await;
        }
    }
}

fn retry_backoff_s(attempts: i32) -> i64 {
    let shift = attempts.saturating_sub(1).clamp(0, 7) as u32;
    (5i64.saturating_mul(1i64 << shift)).min(600)
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}
