//! `POST /hub/crm-book`: create or reuse patient, book appointment, link conversation,
//! wake appointment rules, sync up to 3 chat photos into `clinic.media` via `state.media_storage`,
//! and send a booking confirmation message back through `hub-connectors`.

use std::str::FromStr;

use crm_auth_http::CrmHttpState;
use crm_contracts::appointments::{AppointmentCreate, AppointmentStatus};
use crm_contracts::common::{now_vn, parse_vn_datetime, to_vn, JsonObject};
use crm_contracts::patient_care::{MediaStage, MediaStatus, MEDIA_MAX_BYTES, MEDIA_MIME_TYPES};
use crm_contracts::patients::{ConsentKind, Gender};
use crm_contracts::{is_doctor_scoped, ActionContext, Role};
use crm_crypto::{matches_signature, normalize_vn_phone};
use crm_db_core::{
    audit, can_open_patient, current_media_consent, is_unique_violation, load_assignable_user_tx,
    load_patient_tx, map_db_err, next_patient_code_tx, now_utc, require_patient_access, today_vn,
    ClinicDb, PatientRow,
};
use crm_feat_appointments::{announce, book_in_tx, own_only, MAX_DURATION_MIN};
use crm_hub_types::{
    PemaHubBookInput, PemaHubBookResult, PemaHubConversation, PemaHubCrmAppointmentSummary,
    PemaHubCrmLink, PemaHubCrmPatientSummary,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Acquire, Postgres, Transaction};
use uuid::Uuid;

use crate::connector;
use crate::error::{HubSocialError, SocialResult};
use crate::link::{
    clean_optional_label, load_patient_summary, upsert_link_and_channel_tx, validate_account_key,
    validate_thread_id,
};
use crate::rbac;

const MAX_SYNC_PHOTOS: usize = 3;
const CODE_RETRIES: usize = 5;
const DEFAULT_DURATION_MIN: i32 = 30;
const MAX_FULL_NAME_CHARS: usize = 120;
const MAX_SOURCE_CHARS: usize = 60;
const MAX_NOTE_CHARS: usize = 1000;

fn normalize_booking_phone(raw: &str) -> SocialResult<String> {
    if let Some(normalized) = normalize_vn_phone(raw) {
        return Ok(normalized);
    }
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '.' | '-' | '(' | ')'))
        .collect();
    let local = if let Some(rest) = cleaned.strip_prefix("+84") {
        format!("0{rest}")
    } else if let Some(rest) = cleaned.strip_prefix("84") {
        if cleaned.len() == 11 || cleaned.len() == 12 {
            format!("0{rest}")
        } else {
            cleaned
        }
    } else {
        cleaned
    };
    let bytes = local.as_bytes();
    if (bytes.len() == 10 || bytes.len() == 11)
        && bytes[0] == b'0'
        && bytes.iter().all(u8::is_ascii_digit)
    {
        Ok(local)
    } else {
        Err(HubSocialError::invalid(
            "Số điện thoại chưa đúng, ví dụ 0912345678.",
        ))
    }
}

fn parse_optional_uuid(raw: Option<&str>, label: &str) -> SocialResult<Option<Uuid>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(value) => Uuid::parse_str(value)
            .map(Some)
            .map_err(|_| HubSocialError::invalid(format!("{label} không hợp lệ."))),
    }
}

fn default_source_for_account(account_key: &str) -> String {
    match account_key.split(':').next().unwrap_or("") {
        "facebook" => "Facebook".to_string(),
        "pancake" => "Pancake".to_string(),
        "tiktok" => "TikTok".to_string(),
        "zalo" => "Zalo OA".to_string(),
        _ => "Đa kênh".to_string(),
    }
}

async fn find_or_create_patient_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    account_key: &str,
    thread_id: &str,
    full_name: &str,
    phone: &str,
    gender: Gender,
    doctor_id: Option<Uuid>,
    source: &str,
) -> SocialResult<PatientRow> {
    // 1. Reuse already-linked patient for this conversation if present.
    let linked_patient_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT patient_id \
         FROM clinic.hub_crm_link \
         WHERE clinic_id = $1 AND account_key = $2 AND thread_id = $3 \
         LIMIT 1",
    )
    .bind(ctx.clinic_id)
    .bind(account_key)
    .bind(thread_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if let Some(pid) = linked_patient_id {
        let row = load_patient_tx(&mut **tx, ctx.clinic_id, pid).await?;
        require_patient_access(&mut **tx, ctx, row.id).await?;
        return Ok(row);
    }

    // 2. Match existing patient in this clinic by normalized phone digits.
    let alt_84 = phone
        .strip_prefix('0')
        .map(|rest| format!("84{rest}"))
        .unwrap_or_else(|| phone.to_string());
    let phone_match: Option<PatientRow> = sqlx::query_as(
        "SELECT id, clinic_id, code, full_name, phone, birth_date, gender, \
                doctor_id, cs_owner_id, marketing_opt_out, first_contact_at, source, \
                recommendation_at, expected_visit_source, expected_visit_reason, \
                reactivated_at, last_contact_at, latest_outcome, next_action_at, \
                next_action_type, version, created_at, updated_at, \
                last_protocol_session_id, alerts \
         FROM clinic.patient \
         WHERE clinic_id = $1 \
           AND regexp_replace(COALESCE(phone, ''), '[^0-9]', '', 'g') IN ($2, $3) \
         ORDER BY created_at ASC, id ASC \
         LIMIT 1",
    )
    .bind(ctx.clinic_id)
    .bind(phone)
    .bind(&alt_84)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_db_err)?;

    if let Some(row) = phone_match {
        if can_open_patient(&mut **tx, ctx, row.id).await? {
            return Ok(row);
        }
    }

    // 3. Create a new patient with sequential code (`P001`..).
    let today = today_vn();
    let mut created: Option<PatientRow> = None;
    for _ in 0..CODE_RETRIES {
        let code = next_patient_code_tx(&mut **tx, ctx.clinic_id).await?;
        let mut sp = tx.begin().await.map_err(map_db_err)?;
        let inserted: Result<PatientRow, sqlx::Error> = sqlx::query_as(
            "INSERT INTO clinic.patient ( \
                 clinic_id, code, full_name, phone, gender, doctor_id, first_contact_at, source \
             ) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             RETURNING \
                 id, clinic_id, code, full_name, phone, birth_date, gender, \
                 doctor_id, cs_owner_id, marketing_opt_out, first_contact_at, source, \
                 recommendation_at, expected_visit_source, expected_visit_reason, \
                 reactivated_at, last_contact_at, latest_outcome, next_action_at, \
                 next_action_type, version, created_at, updated_at, \
                 last_protocol_session_id, alerts",
        )
        .bind(ctx.clinic_id)
        .bind(&code)
        .bind(full_name)
        .bind(phone)
        .bind(gender.as_str())
        .bind(doctor_id)
        .bind(today)
        .bind(source)
        .fetch_one(&mut *sp)
        .await;

        match inserted {
            Ok(row) => {
                sp.commit().await.map_err(map_db_err)?;
                created = Some(row);
                break;
            }
            Err(err) if is_unique_violation(&err) => {
                sp.rollback().await.map_err(map_db_err)?;
                continue;
            }
            Err(err) => {
                let _ = sp.rollback().await;
                return Err(map_db_err(err).into());
            }
        }
    }

    let row = created.ok_or_else(|| {
        crm_contracts::DomainError::internal("Không tạo được mã bệnh nhân. Vui lòng thử lại.")
    })?;

    let mut details = JsonObject::new();
    details.insert("code".to_string(), json!(&row.code));
    details.insert("source".to_string(), json!(source));
    if let Some(doc_id) = row.doctor_id {
        details.insert("doctor_id_to".to_string(), json!(doc_id.to_string()));
    }
    audit::record(
        tx,
        ctx,
        "patient.create",
        "patient",
        Some(&row.id.to_string()),
        Some(details),
    )
    .await?;

    Ok(row)
}

fn normalize_image_mime(content_type: &str, bytes: &[u8]) -> Option<&'static str> {
    let base = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let candidate = match base.as_str() {
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        _ => None,
    };
    if let Some(mime) = candidate {
        let head = &bytes[..bytes.len().min(16)];
        if MEDIA_MIME_TYPES.contains(&mime) && matches_signature(mime, head) {
            return Some(mime);
        }
    }
    let head = &bytes[..bytes.len().min(16)];
    MEDIA_MIME_TYPES
        .iter()
        .copied()
        .find(|mime| matches_signature(mime, head))
}

async fn ensure_media_consent_tx(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ActionContext,
    patient_id: Uuid,
) -> SocialResult<Uuid> {
    if let Some(existing) = current_media_consent(&mut **tx, ctx.clinic_id, patient_id).await? {
        return Ok(existing.id);
    }

    let stamp = now_utc();
    let consent_id: Uuid = sqlx::query_scalar(
        "INSERT INTO clinic.consent ( \
             clinic_id, patient_id, kind, granted, granted_at, source, recorded_by \
         ) \
         VALUES ($1, $2, $3, TRUE, $4, $5, $6) \
         RETURNING id",
    )
    .bind(ctx.clinic_id)
    .bind(patient_id)
    .bind(ConsentKind::Media.as_str())
    .bind(stamp)
    .bind("Đồng bộ ảnh từ hội thoại khi chốt lịch")
    .bind(ctx.actor_user_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_db_err)?;

    let mut details = JsonObject::new();
    details.insert("patient_id".to_string(), json!(patient_id.to_string()));
    details.insert("kind".to_string(), json!(ConsentKind::Media.as_str()));
    details.insert("granted".to_string(), json!(true));
    audit::record(
        tx,
        ctx,
        "consent.record",
        "consent",
        Some(&consent_id.to_string()),
        Some(details),
    )
    .await?;

    Ok(consent_id)
}

/// Best-effort sync of up to 3 newest customer chat photos into `clinic.media` + `state.media_storage`.
async fn sync_chat_photos(
    state: &CrmHttpState,
    ctx: &ActionContext,
    account_key: &str,
    thread_id: &str,
    patient_id: Uuid,
) -> i32 {
    let history_val = match connector::post_rpc_json(
        &state.settings,
        &json!({ "op": "history", "k": account_key, "id": thread_id }),
    )
    .await
    {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(
                account_key = %account_key,
                error = %err,
                "could not fetch chat history for photo sync"
            );
            return 0;
        }
    };

    let Ok(conv) = serde_json::from_value::<PemaHubConversation>(history_val) else {
        return 0;
    };

    // Collect newest incoming customer images first, capped at MAX_SYNC_PHOTOS (3).
    let mut candidates: Vec<(String, usize, String)> = Vec::new();
    for msg in conv.messages.iter().rev() {
        if msg.direction != "in" || msg.removed == Some(true) {
            continue;
        }
        let Some(images) = msg.images.as_ref() else {
            continue;
        };
        for (idx, photo_ref) in images.iter().enumerate() {
            if photo_ref.trim().is_empty() {
                continue;
            }
            candidates.push((msg.id.clone(), idx, photo_ref.clone()));
            if candidates.len() >= MAX_SYNC_PHOTOS {
                break;
            }
        }
        if candidates.len() >= MAX_SYNC_PHOTOS {
            break;
        }
    }

    if candidates.is_empty() {
        return 0;
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut synced = 0i32;

    for (mid, idx, photo_ref) in candidates {
        let fetched = match connector::fetch_chat_photo(
            &state.settings,
            account_key,
            thread_id,
            &mid,
            idx,
            &photo_ref,
        )
        .await
        {
            Ok(resp) => resp,
            Err(err) => {
                tracing::warn!(
                    account_key = %account_key,
                    error = %err,
                    "skipping chat photo that could not be downloaded"
                );
                continue;
            }
        };

        let bytes = fetched.body;
        if bytes.is_empty() || bytes.len() > MEDIA_MAX_BYTES {
            continue;
        }
        let Some(mime) = normalize_image_mime(&fetched.content_type, &bytes) else {
            continue;
        };

        let sha256_hex = hex::encode(Sha256::digest(&bytes));
        let Ok(mut tx) = db.begin().await else {
            break;
        };

        // Skip duplicates already imported for this patient.
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id \
             FROM clinic.media \
             WHERE clinic_id = $1 AND patient_id = $2 AND sha256 = $3 \
             LIMIT 1",
        )
        .bind(state.clinic_id)
        .bind(patient_id)
        .bind(&sha256_hex)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten();

        if exists.is_some() {
            let _ = tx.rollback().await;
            continue;
        }

        let Ok(consent_id) = ensure_media_consent_tx(&mut tx, ctx, patient_id).await else {
            let _ = tx.rollback().await;
            continue;
        };

        let media_id = Uuid::new_v4();
        let storage_key = format!("patients/{patient_id}/{media_id}");
        let stamp = now_utc();

        let inserted = sqlx::query(
            "INSERT INTO clinic.media ( \
                 id, clinic_id, patient_id, stage, view, storage_key, mime, size_bytes, \
                 sha256, consent_id, status, uploaded_by, uploaded_at, confirmed_at \
             ) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)",
        )
        .bind(media_id)
        .bind(state.clinic_id)
        .bind(patient_id)
        .bind(MediaStage::Before.as_str())
        .bind("Ảnh chat")
        .bind(&storage_key)
        .bind(mime)
        .bind(bytes.len() as i64)
        .bind(&sha256_hex)
        .bind(consent_id)
        .bind(MediaStatus::Confirmed.as_str())
        .bind(ctx.actor_user_id)
        .bind(stamp)
        .execute(&mut *tx)
        .await;

        if inserted.is_err() {
            let _ = tx.rollback().await;
            continue;
        }

        let mut details = JsonObject::new();
        details.insert("patient_id".to_string(), json!(patient_id.to_string()));
        details.insert("stage".to_string(), json!(MediaStage::Before.as_str()));
        details.insert("mime".to_string(), json!(mime));
        details.insert("size_bytes".to_string(), json!(bytes.len()));
        details.insert("consent_id".to_string(), json!(consent_id.to_string()));
        details.insert("account_key".to_string(), json!(account_key));
        if audit::record(
            &mut tx,
            ctx,
            "media.hub_sync",
            "media",
            Some(&media_id.to_string()),
            Some(details),
        )
        .await
        .is_err()
        {
            let _ = tx.rollback().await;
            continue;
        }

        if let Err(err) = state.media_storage.put(&storage_key, &bytes).await {
            tracing::warn!(error = %err, "failed to store synced chat photo");
            let _ = tx.rollback().await;
            continue;
        }

        if tx.commit().await.is_ok() {
            synced += 1;
        }
    }

    synced
}

/// `POST /hub/crm-book`
pub async fn book_from_chat(
    state: &CrmHttpState,
    ctx: &ActionContext,
    input: PemaHubBookInput,
) -> SocialResult<PemaHubBookResult> {
    rbac::require_crm_book(ctx)?;

    if !input.confirm {
        return Err(HubSocialError::invalid(
            "Cần xác nhận trước khi chốt lịch.",
        ));
    }

    let account_key = validate_account_key(&input.account_key)?;
    let thread_id = validate_thread_id(&input.thread_id)?;
    let channel_name = clean_optional_label(input.channel_name.as_deref());
    let peer_name = clean_optional_label(input.peer_name.as_deref());

    let full_name = input.full_name.trim().to_string();
    if full_name.is_empty() || full_name.chars().count() > MAX_FULL_NAME_CHARS {
        return Err(HubSocialError::invalid("Nhập họ tên khách hợp lệ."));
    }
    let phone = normalize_booking_phone(&input.phone)?;

    let gender = match input.gender.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Gender::Unknown,
        Some(raw) => Gender::from_str(raw)
            .map_err(|_| HubSocialError::invalid("Giới tính không hợp lệ."))?,
    };

    let source = input
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_SOURCE_CHARS).collect::<String>())
        .unwrap_or_else(|| default_source_for_account(&account_key));

    let starts_at = parse_vn_datetime(input.starts_at.trim())
        .map_err(|_| HubSocialError::invalid("Ngày giờ hẹn không hợp lệ."))?;
    if starts_at <= now_vn() {
        return Err(HubSocialError::invalid(
            "Giờ hẹn đã qua. Chọn giờ khác.",
        ));
    }

    let duration_min = input.duration_min.unwrap_or(DEFAULT_DURATION_MIN);
    if duration_min <= 0 || i64::from(duration_min) > MAX_DURATION_MIN {
        return Err(HubSocialError::invalid("Thời lượng lịch hẹn không hợp lệ."));
    }

    let mut doctor_id = parse_optional_uuid(input.doctor_id.as_deref(), "Mã bác sĩ")?;
    if is_doctor_scoped(ctx) {
        if doctor_id.is_none() {
            doctor_id = ctx.actor_user_id;
        }
        own_only(ctx, doctor_id)?;
    }
    let room_id = parse_optional_uuid(input.room_id.as_deref(), "Mã phòng")?;

    let note = input
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    if let Some(ref n) = note {
        if n.chars().count() > MAX_NOTE_CHARS {
            return Err(HubSocialError::invalid("Ghi chú quá dài."));
        }
    }

    let db = ClinicDb::new(state.pool.clone(), state.clinic_id);
    let mut tx = db.begin().await?;

    if let Some(doc_id) = doctor_id {
        load_assignable_user_tx(
            &mut *tx,
            ctx,
            doc_id,
            Some(&[Role::Doctor, Role::Owner]),
            Some("Bác sĩ không hợp lệ."),
        )
        .await?;
    }

    let patient_row = find_or_create_patient_tx(
        &mut tx,
        ctx,
        &account_key,
        &thread_id,
        &full_name,
        &phone,
        gender,
        doctor_id,
        &source,
    )
    .await?;

    // Upsert link + patient_channel before `book_in_tx` so L3 outbound events (when enabled)
    // see the newly linked channel atomically, and both roll back together on conflict.
    let linked_at = upsert_link_and_channel_tx(
        &mut tx,
        ctx,
        &account_key,
        channel_name.as_deref(),
        &thread_id,
        peer_name.as_deref(),
        patient_row.id,
    )
    .await?;

    let appt_create = AppointmentCreate {
        patient_id: patient_row.id,
        doctor_id,
        room_id,
        starts_at,
        duration_min,
        note,
        crm_task_id: None,
    };
    let (appt_row, _patient_code) =
        book_in_tx(&mut tx, &state.settings, ctx, &appt_create).await?;

    let patient_summary = load_patient_summary(&mut *tx, state.clinic_id, patient_row.id)
        .await?
        .unwrap_or_else(|| PemaHubCrmPatientSummary {
            id: patient_row.id.to_string(),
            code: patient_row.code.clone(),
            full_name: patient_row.full_name.clone(),
            phone: patient_row.phone.clone(),
            gender: Some(patient_row.gender.clone()),
            doctor_name: None,
            source: patient_row.source.clone(),
        });

    tx.commit().await.map_err(map_db_err)?;

    // Emit SSE live update and call `state.wake_appointments()` (+ wake agent events if enabled).
    announce(
        state,
        appt_row.id,
        patient_row.id,
        "create",
        AppointmentStatus::Booked,
    );

    // Best-effort sync of up to 3 customer chat photos into `clinic.media`.
    let synced_media_count = if input.sync_images.unwrap_or(true) {
        sync_chat_photos(state, ctx, &account_key, &thread_id, patient_row.id).await
    } else {
        0
    };

    // Best-effort booking confirmation message back to the chat channel via `/internal/v1/rpc`.
    let starts_vn = to_vn(appt_row.starts_at);
    let time_str = starts_vn.format("%H:%M ngày %d/%m/%Y");
    let confirm_text = format!(
        "Phòng khám đã xác nhận lịch hẹn cho {} (mã BN {}) vào lúc {} ({} phút). Hẹn gặp bạn tại phòng khám!",
        patient_summary.full_name, patient_summary.code, time_str, appt_row.duration_min
    );
    let confirm_payload = json!({
        "op": "reply",
        "k": account_key,
        "id": thread_id,
        "requestId": format!("crm-book-{}", appt_row.id),
        "text": confirm_text,
    });
    if let Err(err) = connector::post_rpc_json(&state.settings, &confirm_payload).await {
        tracing::warn!(
            appointment_id = %appt_row.id,
            account_key = %account_key,
            error = %err,
            "failed to send booking confirmation to chat channel"
        );
    }

    let appointment = PemaHubCrmAppointmentSummary {
        id: appt_row.id.to_string(),
        starts_at: starts_vn.to_rfc3339(),
        duration_min: appt_row.duration_min,
        status: appt_row.status,
        doctor_id: appt_row.doctor_id.map(|id| id.to_string()),
        room_id: appt_row.room_id.map(|id| id.to_string()),
        note: appt_row.note,
    };

    let link = PemaHubCrmLink {
        account_key,
        channel_name,
        thread_id,
        peer_name,
        patient_id: patient_summary.id.clone(),
        patient_code: Some(patient_summary.code.clone()),
        patient_name: Some(patient_summary.full_name.clone()),
        phone: patient_summary.phone.clone(),
        linked_at: to_vn(linked_at).to_rfc3339(),
    };

    Ok(PemaHubBookResult {
        patient: patient_summary,
        appointment,
        synced_media_count,
        link,
    })
}
