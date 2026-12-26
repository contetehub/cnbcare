//! Business rules shared by the staff routes, GHTK webhook callback, and internal HMAC routes.

use chrono::{Duration, Utc};
use crm_auth_http::CrmHttpState;
use crm_contracts::errors::DomainError;
use crm_contracts::ActionContext;
use crm_hub_types::{
    constant_time_eq, mask_tail, open_hub_secret, seal_hub_secret, HubGhtkConfig,
    HubGhtkConfigInput, HubGhtkCreateShipmentInput, HubGhtkEnvironment, HubGhtkEstimateInput,
    HubGhtkEstimateResult, HubGhtkPickup, HubGhtkShipment, HubGhtkShipmentState, HubGhtkTransport,
    HubGhtkWebhookEvent, HubGhtkWebhookOutcome, HubList,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::carrier::{Carrier, CarrierError, TrackedParcel};
use crate::demo;
use crate::error::{HubError, HubResult};
use crate::model;
use crate::store::{
    self, ClaimResult, ConfigRow, FinalizeCreatedParams, SaveConfigParams, TrackedUpdateParams,
    WebhookInsert, WebhookShipmentUpdate, LIST_LIMIT,
};

fn build_webhook_url(hub_public_url: &str, secret: &str) -> String {
    let base = hub_public_url.trim().trim_end_matches('/');
    if base.is_empty() {
        format!("/api/v1/hub/webhooks/ghtk/{secret}")
    } else {
        format!("{base}/api/v1/hub/webhooks/ghtk/{secret}")
    }
}

fn empty_pickup() -> HubGhtkPickup {
    HubGhtkPickup {
        pick_name: String::new(),
        pick_tel: String::new(),
        pick_address: String::new(),
        pick_province: String::new(),
        pick_district: String::new(),
        pick_ward: String::new(),
    }
}

fn config_to_wire(
    row: Option<&ConfigRow>,
    hub_public_url: &str,
    can_configure: bool,
) -> HubGhtkConfig {
    let Some(row) = row else {
        return HubGhtkConfig {
            pick_name: String::new(),
            pick_tel: String::new(),
            pick_address: String::new(),
            pick_province: String::new(),
            pick_district: String::new(),
            pick_ward: String::new(),
            configured: false,
            environment: HubGhtkEnvironment::Staging,
            shop_code: String::new(),
            token_set: false,
            token_masked: None,
            webhook_url: None,
            verified_at: None,
            updated_at: None,
        };
    };

    let token_set = row
        .token_cipher
        .as_deref()
        .is_some_and(|c| !c.trim().is_empty());
    let configured = token_set
        && !row.shop_code.trim().is_empty()
        && !row.pick_name.trim().is_empty()
        && !row.pick_tel.trim().is_empty()
        && !row.pick_address.trim().is_empty()
        && !row.pick_province.trim().is_empty()
        && !row.pick_ward.trim().is_empty();
    let webhook_url = if can_configure {
        row.webhook_secret
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|secret| build_webhook_url(hub_public_url, secret))
    } else {
        None
    };

    HubGhtkConfig {
        pick_name: row.pick_name.clone(),
        pick_tel: row.pick_tel.clone(),
        pick_address: row.pick_address.clone(),
        pick_province: row.pick_province.clone(),
        pick_district: row.pick_district.clone(),
        pick_ward: row.pick_ward.clone(),
        configured,
        environment: row.environment_enum(),
        shop_code: row.shop_code.clone(),
        token_set,
        token_masked: row.token_masked.clone(),
        webhook_url,
        verified_at: row.verified_at,
        updated_at: row.updated_at,
    }
}

fn resolve_carrier(state: &CrmHttpState, config: Option<&ConfigRow>) -> HubResult<Option<Carrier>> {
    let Some(row) = config else {
        return Ok(None);
    };
    let Some(cipher) = row.token_cipher.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let jwt_secret = state.jwt_secret()?;
    let token = open_hub_secret(jwt_secret, cipher)?;
    Ok(Some(Carrier::new(
        row.environment_enum(),
        token,
        row.shop_code.clone(),
    )))
}

/// Read GHTK configuration. `webhook_url` is returned only when `can_configure` is true.
pub async fn get_config(state: &CrmHttpState, can_configure: bool) -> HubResult<HubGhtkConfig> {
    let row = if can_configure {
        Some(store::ensure_webhook_secret(&state.pool, state.clinic_id).await?)
    } else {
        store::load_config(&state.pool, state.clinic_id).await?
    };
    Ok(config_to_wire(
        row.as_ref(),
        &state.settings.hub_public_url,
        can_configure,
    ))
}

/// Validate, verify credentials against GHTK (when a token is present), and persist config.
pub async fn save_config(
    state: &CrmHttpState,
    ctx: &ActionContext,
    input: HubGhtkConfigInput,
) -> HubResult<HubGhtkConfig> {
    let checked = model::check_config(input)?;
    let existing = store::load_config(&state.pool, state.clinic_id).await?;

    let (token_cipher, token_masked, verified_at) = match checked.token {
        Some(new_token) => {
            let carrier = Carrier::new(
                checked.environment,
                new_token.clone(),
                checked.shop_code.clone(),
            );
            carrier.authenticate().await?;
            let jwt_secret = state.jwt_secret()?;
            let sealed = seal_hub_secret(jwt_secret, &new_token)?;
            let masked = mask_tail(&new_token);
            (Some(sealed), Some(masked), Some(Utc::now()))
        }
        None => {
            if let Some(ref old) = existing {
                if let Some(old_cipher) = old.token_cipher.as_deref().filter(|s| !s.trim().is_empty()) {
                    if checked.shop_code.is_empty() {
                        return Err(HubError::invalid(
                            "Vui lòng nhập mã shop (X-Client-Source) khi đang dùng token GHTK.",
                        ));
                    }
                    let jwt_secret = state.jwt_secret()?;
                    let old_token = open_hub_secret(jwt_secret, old_cipher)?;
                    let carrier = Carrier::new(
                        checked.environment,
                        old_token,
                        checked.shop_code.clone(),
                    );
                    carrier.authenticate().await?;
                    (
                        old.token_cipher.clone(),
                        old.token_masked.clone(),
                        Some(Utc::now()),
                    )
                } else {
                    (None, None, None)
                }
            } else {
                (None, None, None)
            }
        }
    };

    let webhook_secret = existing
        .as_ref()
        .and_then(|row| row.webhook_secret.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(store::new_webhook_secret);

    let saved = store::save_config(
        &state.pool,
        ctx,
        SaveConfigParams {
            environment: checked.environment,
            shop_code: checked.shop_code,
            token_cipher,
            token_masked,
            webhook_secret,
            pick_name: checked.pick_name,
            pick_tel: checked.pick_tel,
            pick_address: checked.pick_address,
            pick_province: checked.pick_province,
            pick_district: checked.pick_district,
            pick_ward: checked.pick_ward,
            verified_at,
        },
    )
    .await?;

    Ok(config_to_wire(
        Some(&saved),
        &state.settings.hub_public_url,
        true,
    ))
}

/// Quote shipping fee via live GHTK or offline demo calculator when no token is configured.
pub async fn estimate_fee(
    state: &CrmHttpState,
    input: HubGhtkEstimateInput,
) -> HubResult<HubGhtkEstimateResult> {
    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let carrier = resolve_carrier(state, config.as_ref())?;
    let pickup = config.as_ref().map_or_else(empty_pickup, ConfigRow::pickup);
    let checked = model::check_estimate(input, &pickup, carrier.is_some())?;

    match carrier {
        Some(carrier) => {
            let quote = carrier.quote(&checked.query).await?;
            Ok(HubGhtkEstimateResult {
                deliverable: quote.deliverable,
                fee_vnd: quote.fee_vnd,
                insurance_fee_vnd: quote.insurance_fee_vnd,
                extras: quote.extras,
                transport: checked.transport,
            })
        }
        None => Ok(demo::estimate_fee(
            &checked.pick_province,
            &checked.province,
            checked.weight_grams,
            checked.value_vnd,
            checked.transport,
        )),
    }
}

pub async fn list_shipments(state: &CrmHttpState) -> HubResult<HubList<HubGhtkShipment>> {
    store::list_shipments(&state.pool, state.clinic_id, LIST_LIMIT).await
}

/// Create one shipment, deduplicated by `partner_id`. Never resends an active or unknown-outcome
/// parcel; on carrier timeout records `unknown_outcome` without retrying.
pub async fn create_shipment(
    state: CrmHttpState,
    ctx: ActionContext,
    input: HubGhtkCreateShipmentInput,
) -> HubResult<HubGhtkShipment> {
    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let carrier = resolve_carrier(&state, config.as_ref())?;
    let pickup = config.as_ref().map_or_else(empty_pickup, ConfigRow::pickup);
    let checked = model::check_create(input, &pickup, carrier.is_some())?;

    // Detached task so a client disconnect cannot leave the row stuck in `sending`.
    let handle: tokio::task::JoinHandle<HubResult<HubGhtkShipment>> = tokio::spawn(async move {
        let (claimed, was_retry) = match store::claim_shipment(&state.pool, &ctx, &checked).await? {
            ClaimResult::Existing(existing) => return existing.into_shipment(),
            ClaimResult::Mine { row, was_retry } => (row, was_retry),
        };

        let Some(carrier) = carrier else {
            let quote = demo::estimate_fee(
                &checked.pick_province,
                &checked.province,
                checked.weight_grams,
                checked.value_vnd,
                checked.transport,
            );
            let now = Utc::now();
            let row = store::finalize_shipment_created(
                &state.pool,
                state.clinic_id,
                &claimed,
                FinalizeCreatedParams {
                    tracking_code: demo::tracking_code(&checked.partner_id),
                    status_code: Some(2),
                    fee_vnd: Some(quote.fee_vnd),
                    insurance_fee_vnd: Some(quote.insurance_fee_vnd),
                    estimated_pick_at: Some(now + Duration::hours(4)),
                    estimated_deliver_at: Some(now + Duration::hours(48)),
                    reason: Some("Tạo đơn chế độ thử nghiệm (chưa cấu hình token GHTK)".to_string()),
                },
            )
            .await?;
            return row.into_shipment();
        };

        match carrier.create(&checked.partner_id, &checked.carrier_payload).await {
            Ok(created) => {
                let row = store::finalize_shipment_created(
                    &state.pool,
                    state.clinic_id,
                    &claimed,
                    FinalizeCreatedParams {
                        tracking_code: created.label,
                        status_code: created.status.or(Some(1)),
                        fee_vnd: created.fee_vnd,
                        insurance_fee_vnd: created.insurance_fee_vnd,
                        estimated_pick_at: created.estimated_pick_at,
                        estimated_deliver_at: created.estimated_deliver_at,
                        reason: None,
                    },
                )
                .await?;
                row.into_shipment()
            }
            Err(CarrierError::Refused(msg)) => {
                let row = store::mark_shipment_outcome(
                    &state.pool,
                    state.clinic_id,
                    &claimed,
                    HubGhtkShipmentState::Rejected,
                    "create",
                    Some(&msg),
                )
                .await?;
                row.into_shipment()
            }
            Err(CarrierError::PartnerIdExists) => {
                let msg = "GHTK đã có vận đơn mang mã này. Hãy đối chiếu trên trang GHTK.";
                let row = store::mark_shipment_outcome(
                    &state.pool,
                    state.clinic_id,
                    &claimed,
                    HubGhtkShipmentState::Review,
                    "create",
                    Some(msg),
                )
                .await?;
                row.into_shipment()
            }
            Err(CarrierError::UnknownOutcome) => {
                let msg = "GHTK không trả lời nên chưa rõ kết quả. Hãy tra cứu, không gửi lại.";
                let row = store::mark_shipment_outcome(
                    &state.pool,
                    state.clinic_id,
                    &claimed,
                    HubGhtkShipmentState::UnknownOutcome,
                    "create",
                    Some(msg),
                )
                .await?;
                row.into_shipment()
            }
            Err(CarrierError::Unavailable(msg)) => {
                if was_retry {
                    let _ = store::mark_shipment_outcome(
                        &state.pool,
                        state.clinic_id,
                        &claimed,
                        HubGhtkShipmentState::Rejected,
                        "create",
                        Some(&msg),
                    )
                    .await;
                } else {
                    let _ = store::delete_unsent_shipment(&state.pool, state.clinic_id, claimed.id)
                        .await;
                }
                Err(HubError::bad_gateway(msg))
            }
        }
    });
    handle.await.map_err(|err| {
        tracing::error!(error = %err, "GHTK create shipment task stopped");
        HubError::bad_gateway("Chưa rõ kết quả tạo vận đơn. Hãy tra cứu lại trước khi thử lại.")
    })?
}

/// Look up a shipment by either `tracking_code` or `partner_id`, refreshing live status when a
/// real GHTK token is configured.
pub async fn track_shipment(state: &CrmHttpState, raw_code: &str) -> HubResult<HubGhtkShipment> {
    let code = raw_code.trim();
    if !model::is_code(code) {
        return Err(HubError::invalid(
            "Mã vận đơn không hợp lệ: chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang.",
        ));
    }

    let existing = store::find_shipment_by_code(&state.pool, state.clinic_id, code).await?;
    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let carrier = resolve_carrier(state, config.as_ref())?;

    if let Some(row) = existing {
        let is_demo = row
            .tracking_code
            .as_deref()
            .is_some_and(demo::is_demo_code);
        if is_demo || carrier.is_none() || row.state_enum() == HubGhtkShipmentState::Rejected {
            return row.into_shipment();
        }

        let carrier = carrier.expect("checked is_some above");
        let query_code = row.tracking_code.as_deref().unwrap_or(&row.partner_id);
        let tracked = carrier.track(query_code).await?;
        let updated = store::apply_tracked_update(
            &state.pool,
            state.clinic_id,
            &row,
            TrackedUpdateParams {
                tracking_code: tracked.label,
                status_code: tracked.status,
                fee_vnd: tracked.fee_vnd,
                insurance_fee_vnd: tracked.insurance_fee_vnd,
                cod_vnd: tracked.cod_vnd,
                weight_grams: tracked
                    .weight_grams
                    .and_then(|w| i32::try_from(w).ok()),
                estimated_pick_at: tracked.estimated_pick_at,
                estimated_deliver_at: tracked.estimated_deliver_at,
                event_at: tracked.modified_at,
            },
        )
        .await?;
        return updated.into_shipment();
    }

    // Not found in CRM DB: try live GHTK directly if configured.
    let Some(carrier) = carrier else {
        return Err(DomainError::not_found("Không tìm thấy vận đơn với mã này.").into());
    };
    match carrier.track(code).await {
        Ok(tracked) => Ok(unmanaged_shipment_view(code, tracked)),
        Err(CarrierError::Refused(_)) => {
            Err(DomainError::not_found("Không tìm thấy vận đơn với mã này.").into())
        }
        Err(err) => Err(err.into()),
    }
}

fn unmanaged_shipment_view(query_code: &str, tracked: TrackedParcel) -> HubGhtkShipment {
    let now = Utc::now();
    let state = HubGhtkShipmentState::Confirmed;
    HubGhtkShipment {
        id: Uuid::nil(),
        partner_id: tracked
            .partner_id
            .unwrap_or_else(|| query_code.to_string()),
        tracking_code: Some(tracked.label),
        state,
        status_code: Some(tracked.status),
        status_text: model::status_text(tracked.status),
        order_id: None,
        patient_id: None,
        recipient_name: String::new(),
        recipient_tel: String::new(),
        recipient_address: String::new(),
        weight_grams: tracked
            .weight_grams
            .and_then(|w| i32::try_from(w).ok())
            .unwrap_or(0),
        cod_vnd: tracked.cod_vnd.unwrap_or(0),
        value_vnd: 0,
        fee_vnd: tracked.fee_vnd,
        insurance_fee_vnd: tracked.insurance_fee_vnd,
        transport: HubGhtkTransport::Road,
        note: String::new(),
        cancellable: model::is_cancellable(state, Some(tracked.status)),
        error: None,
        estimated_pick_at: tracked.estimated_pick_at,
        estimated_deliver_at: tracked.estimated_deliver_at,
        created_at: tracked.modified_at.unwrap_or(now),
        updated_at: tracked.modified_at.unwrap_or(now),
        synced_at: Some(now),
        history: Vec::new(),
    }
}

/// Cancel a shipment by `tracking_code` or `partner_id`.
pub async fn cancel_shipment(
    state: CrmHttpState,
    ctx: ActionContext,
    raw_code: &str,
) -> HubResult<HubGhtkShipment> {
    let code = raw_code.trim().to_string();
    if !model::is_code(&code) {
        return Err(HubError::invalid(
            "Mã vận đơn không hợp lệ: chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang.",
        ));
    }

    let handle: tokio::task::JoinHandle<HubResult<HubGhtkShipment>> = tokio::spawn(async move {
        let row = store::find_shipment_by_code(&state.pool, state.clinic_id, &code)
            .await?
            .ok_or_else(|| DomainError::not_found("Không tìm thấy vận đơn với mã này."))?;

        if row.status_code == Some(-1) {
            return row.into_shipment();
        }
        let state_enum = row.state_enum();
        if !model::is_cancellable(state_enum, row.status_code) {
            return Err(HubError::conflict(
                "Vận đơn hiện không ở trạng thái có thể hủy.",
            ));
        }
        let Some(tracking_code) = row.tracking_code.as_deref() else {
            return Err(HubError::conflict("Vận đơn chưa có mã GHTK để hủy."));
        };

        let config = store::load_config(&state.pool, state.clinic_id).await?;
        let carrier = resolve_carrier(&state, config.as_ref())?;

        if demo::is_demo_code(tracking_code) || carrier.is_none() {
            let updated = store::mark_shipment_cancelled(
                &state.pool,
                &ctx,
                &row,
                Some("Đã hủy vận đơn (chế độ thử nghiệm)"),
            )
            .await?;
            return updated.into_shipment();
        }

        let carrier = carrier.expect("checked is_some above");
        match carrier.cancel(tracking_code).await {
            Ok(()) => {
                let updated = store::mark_shipment_cancelled(
                    &state.pool,
                    &ctx,
                    &row,
                    Some("Đã hủy vận đơn theo yêu cầu"),
                )
                .await?;
                updated.into_shipment()
            }
            Err(CarrierError::UnknownOutcome) => {
                let msg = "GHTK không trả lời lệnh hủy nên chưa rõ kết quả. Hãy tra cứu lại.";
                let _ = store::record_cancel_unknown_outcome(
                    &state.pool,
                    state.clinic_id,
                    &row,
                    msg,
                )
                .await;
                Err(HubError::bad_gateway(msg))
            }
            Err(err) => Err(err.into()),
        }
    });
    handle.await.map_err(|err| {
        tracing::error!(error = %err, "GHTK cancel shipment task stopped");
        HubError::bad_gateway("Chưa rõ kết quả hủy vận đơn. Hãy tra cứu lại.")
    })?
}

/// Fetch the shipping label PDF (`application/pdf`) from GHTK or synthesize a pure-Rust demo PDF.
pub async fn label_pdf(state: &CrmHttpState, raw_code: &str) -> HubResult<(Vec<u8>, String)> {
    let code = raw_code.trim();
    if !model::is_code(code) {
        return Err(HubError::invalid(
            "Mã vận đơn không hợp lệ: chỉ gồm chữ, số, dấu chấm, gạch dưới, gạch ngang.",
        ));
    }

    let row = store::find_shipment_by_code(&state.pool, state.clinic_id, code)
        .await?
        .ok_or_else(|| DomainError::not_found("Không tìm thấy vận đơn với mã này."))?;
    let tracking_code = row
        .tracking_code
        .clone()
        .ok_or_else(|| HubError::conflict("Vận đơn chưa có mã GHTK để in nhãn."))?;

    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let carrier = resolve_carrier(state, config.as_ref())?;

    if demo::is_demo_code(&tracking_code) || carrier.is_none() {
        let pickup = config.as_ref().map_or_else(empty_pickup, ConfigRow::pickup);
        let shipment = row.into_shipment()?;
        return Ok((demo::label_pdf(&shipment, &pickup), tracking_code));
    }

    let carrier = carrier.expect("checked is_some above");
    let pdf = carrier.label_pdf(&tracking_code).await?;
    Ok((pdf, tracking_code))
}

pub async fn list_webhooks(state: &CrmHttpState) -> HubResult<HubList<HubGhtkWebhookEvent>> {
    store::list_webhooks(&state.pool, state.clinic_id, LIST_LIMIT).await
}

/// Constant-time verification of the webhook path secret against the stored clinic secret.
pub async fn verify_webhook_secret(state: &CrmHttpState, secret_param: &str) -> HubResult<()> {
    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let Some(stored) = config
        .as_ref()
        .and_then(|row| row.webhook_secret.as_deref())
        .filter(|s| !s.trim().is_empty())
    else {
        return Err(DomainError::forbidden("Webhook không hợp lệ.").into());
    };
    if !constant_time_eq(stored.as_bytes(), secret_param.trim().as_bytes()) {
        return Err(DomainError::forbidden("Webhook không hợp lệ.").into());
    }
    Ok(())
}

/// Deduplicate, optionally re-verify status against GHTK when a real token is configured, and
/// apply the webhook event to the matching shipment.
pub async fn process_webhook(state: &CrmHttpState, raw_payload: Value) -> HubResult<Value> {
    let parsed = model::parse_webhook(state.clinic_id, raw_payload)?;
    let event_id = match store::record_webhook_or_duplicate(
        &state.pool,
        state.clinic_id,
        &parsed,
    )
    .await?
    {
        WebhookInsert::Duplicate { id, duplicates } => {
            return Ok(json!({
                "ok": true,
                "duplicate": true,
                "event_id": id,
                "duplicates": duplicates,
            }));
        }
        WebhookInsert::New(id) => id,
    };

    let config = store::load_config(&state.pool, state.clinic_id).await?;
    let carrier = resolve_carrier(state, config.as_ref())?;

    let (outcome, err_msg) = if let (Some(carrier), false) =
        (carrier, demo::is_demo_code(&parsed.tracking_code))
    {
        // Re-verify parcel status directly with GHTK when a live token is configured.
        match carrier.track(&parsed.tracking_code).await {
            Ok(tracked) => {
                let outcome = store::apply_webhook_to_shipment(
                    &state.pool,
                    state.clinic_id,
                    WebhookShipmentUpdate {
                        tracking_code: tracked.label,
                        partner_id: tracked.partner_id.or_else(|| parsed.partner_id.clone()),
                        status_code: tracked.status,
                        reason: parsed.reason.clone(),
                        fee_vnd: tracked.fee_vnd.or(parsed.fee_vnd),
                        insurance_fee_vnd: tracked.insurance_fee_vnd,
                        cod_vnd: tracked.cod_vnd.or(parsed.cod_vnd),
                        weight_grams: tracked
                            .weight_grams
                            .and_then(|w| i32::try_from(w).ok())
                            .or(parsed.weight_grams),
                        estimated_pick_at: tracked.estimated_pick_at,
                        estimated_deliver_at: tracked.estimated_deliver_at,
                        event_at: tracked.modified_at.or(parsed.event_at),
                        verified_from_carrier: true,
                    },
                )
                .await?;
                (outcome, None)
            }
            Err(CarrierError::Refused(msg)) => (HubGhtkWebhookOutcome::Ignored, Some(msg)),
            Err(CarrierError::Unavailable(msg)) => (HubGhtkWebhookOutcome::Failed, Some(msg)),
            Err(CarrierError::UnknownOutcome) => (
                HubGhtkWebhookOutcome::Failed,
                Some("GHTK không phản hồi khi xác thực lại trạng thái webhook.".to_string()),
            ),
            Err(CarrierError::PartnerIdExists) => (
                HubGhtkWebhookOutcome::Failed,
                Some("Không xác thực được trạng thái vận đơn từ GHTK.".to_string()),
            ),
        }
    } else {
        let outcome = store::apply_webhook_to_shipment(
            &state.pool,
            state.clinic_id,
            WebhookShipmentUpdate {
                tracking_code: parsed.tracking_code.clone(),
                partner_id: parsed.partner_id.clone(),
                status_code: parsed.status_code,
                reason: parsed.reason.clone(),
                fee_vnd: parsed.fee_vnd,
                insurance_fee_vnd: None,
                cod_vnd: parsed.cod_vnd,
                weight_grams: parsed.weight_grams,
                estimated_pick_at: None,
                estimated_deliver_at: None,
                event_at: parsed.event_at,
                verified_from_carrier: false,
            },
        )
        .await?;
        (outcome, None)
    };

    store::update_webhook_outcome(
        &state.pool,
        state.clinic_id,
        event_id,
        outcome,
        err_msg.as_deref(),
    )
    .await?;

    Ok(json!({
        "ok": true,
        "duplicate": false,
        "event_id": event_id,
        "outcome": outcome.as_str(),
    }))
}
