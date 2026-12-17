//! Synthetic demo clinic seeder: staff accounts, patients (`P025..P032`), episodes,
//! treatment plans & sessions, appointments, consents, CRM tasks, catalog, and staff guide.
//!
//! Ported 1:1 from `pema/clinic/actions/seed_demo.py`.
//! Idempotent: if any `clinic.user_account` already exists for the clinic, existing accounts and
//! clinical records are preserved untouched.

use std::collections::HashMap;
use std::env;

use chrono::{Duration, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crm_contracts::common::VN_TZ;
use crm_contracts::{
    ActionContext, ActionSource, ActorType, DomainError, DomainResult, JsonObject, Role,
};
use crm_crypto::hash_password;

use crate::audit::{db_error, read_installation_clinic_id, record_tx};
use crate::crm_rules::dates::birthday_in_year;
use crate::crm_rules::sql_store::seed_default_rules_pool;
use crate::guide::seed_guide_articles_for_clinic;
use crate::seed::catalog_seed::seed_default_catalog;
use crate::seed::{generate_seed_password, uuid_v5};

pub const DEMO_SLUG: &str = "pema-demo";
pub const DEFAULT_OWNER_EMAIL: &str = "admin@gmail.com";

/// Prototype reference date (`2026-09-20`) so P025..P032 align with the 8 CRM01 cases.
pub const DEMO_DAY: NaiveDate = match NaiveDate::from_ymd_opt(2026, 9, 20) {
    Some(d) => d,
    None => panic!("2026-09-20 is a valid date"),
};

const DEMO_NAMESPACE: Uuid = Uuid::from_u128(0x6f1c_2b0e_0000_4000_8000_0000_0000_b101);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoUserDef {
    pub key: &'static str,
    pub display_name: &'static str,
    pub role: Role,
}

/// The eight synthetic staff accounts covering every staff role.
pub const USERS: &[DemoUserDef] = &[
    DemoUserDef {
        key: "owner",
        display_name: "BS. Tâm (mẫu)",
        role: Role::Owner,
    },
    DemoUserDef {
        key: "manager",
        display_name: "Quản lý Hạnh (mẫu)",
        role: Role::Manager,
    },
    DemoUserDef {
        key: "doctor.mai",
        display_name: "BS. Mai (mẫu)",
        role: Role::Doctor,
    },
    DemoUserDef {
        key: "doctor.an",
        display_name: "BS. An (mẫu)",
        role: Role::Doctor,
    },
    DemoUserDef {
        key: "cs.maianh",
        display_name: "CSKH Mai Anh (mẫu)",
        role: Role::CsStaff,
    },
    DemoUserDef {
        key: "cs.thu",
        display_name: "CSKH Thu (mẫu)",
        role: Role::CsStaff,
    },
    DemoUserDef {
        key: "reception.lan",
        display_name: "Lễ tân Lan (mẫu)",
        role: Role::Reception,
    },
    DemoUserDef {
        key: "accountant.hoa",
        display_name: "Kế toán Hoa (mẫu)",
        role: Role::Accountant,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoCaseDef {
    pub code: &'static str,
    pub label: &'static str,
    pub days_since_session: Option<i64>,
    pub total_sessions: i32,
    pub completed_sessions: i32,
}

/// The eight synthetic CRM01 patient cases (`P025..P032`).
pub const CASES: &[DemoCaseDef] = &[
    DemoCaseDef {
        code: "P025",
        label: "Sau Laser CO2 D+1",
        days_since_session: Some(1),
        total_sessions: 3,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P026",
        label: "D+3 gửi ảnh",
        days_since_session: Some(3),
        total_sessions: 3,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P027",
        label: "Quá hạn tái khám 14 ngày",
        days_since_session: Some(30),
        total_sessions: 1,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P028",
        label: "Vắng hẹn 2 ngày",
        days_since_session: Some(35),
        total_sessions: 1,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P029",
        label: "Còn 3/6 buổi, vắng 60 ngày",
        days_since_session: Some(60),
        total_sessions: 6,
        completed_sessions: 3,
    },
    DemoCaseDef {
        code: "P030",
        label: "Khách cũ 180 ngày",
        days_since_session: Some(180),
        total_sessions: 1,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P031",
        label: "Gọi lại để đặt lịch",
        days_since_session: Some(95),
        total_sessions: 1,
        completed_sessions: 1,
    },
    DemoCaseDef {
        code: "P032",
        label: "Sinh nhật tuần này",
        days_since_session: Some(7),
        total_sessions: 1,
        completed_sessions: 1,
    },
];

fn demo_id(parts: &[&str]) -> Uuid {
    let joined = parts.join(":");
    uuid_v5(&DEMO_NAMESPACE, joined.as_bytes())
}

fn at_vn_utc(day: NaiveDate, hour: u32, minute: u32) -> chrono::DateTime<Utc> {
    let naive = day
        .and_hms_opt(hour, minute, 0)
        .expect("valid hour/minute for seed timestamp");
    VN_TZ
        .from_local_datetime(&naive)
        .single()
        .expect("+07:00 is a fixed offset")
        .with_timezone(&Utc)
}

/// Options controlling [`seed_demo`] / [`seed_demo_clinic`].
#[derive(Debug, Clone)]
pub struct SeedDemoOptions {
    /// Shared password for all demo accounts. If `None`, reads `PEMA_SEED_PASSWORD` or generates
    /// a random URL-safe password and prints it once to stdout.
    pub password: Option<String>,
    /// Reference clinic day (defaults to [`DEMO_DAY`] = `2026-09-20`).
    pub today: NaiveDate,
    /// Owner account email. If `None`, reads `PEMA_SEED_OWNER_EMAIL` or defaults to `admin@gmail.com`.
    pub owner_email: Option<String>,
}

impl Default for SeedDemoOptions {
    fn default() -> Self {
        Self {
            password: None,
            today: DEMO_DAY,
            owner_email: None,
        }
    }
}

/// Outcome returned by [`seed_demo`] / [`seed_demo_clinic`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedResult {
    pub clinic_id: Uuid,
    pub created: bool,
    pub generated_password: bool,
    pub catalog_seeded: bool,
    pub guide_articles_added: u64,
    pub users: HashMap<String, Uuid>,
    pub patients: HashMap<String, Uuid>,
}

fn resolve_owner_email(override_email: Option<&str>) -> String {
    let candidate = override_email
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            env::var("PEMA_SEED_OWNER_EMAIL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_OWNER_EMAIL.to_string());
    candidate.to_ascii_lowercase()
}

fn resolve_password(override_password: Option<&str>) -> (String, bool) {
    if let Some(pw) = override_password.filter(|s| !s.is_empty()) {
        return (pw.to_string(), false);
    }
    if let Ok(pw) = env::var("PEMA_SEED_PASSWORD") {
        if !pw.is_empty() {
            return (pw, false);
        }
    }
    (generate_seed_password(), true)
}

/// Seed the demo clinic for a specific `clinic_id` (idempotent on existing `user_account` rows).
pub async fn seed_demo_clinic(
    pool: &PgPool,
    clinic_id: Uuid,
    options: SeedDemoOptions,
) -> DomainResult<SeedResult> {
    let slug = DEMO_SLUG;
    let users: HashMap<String, Uuid> = USERS
        .iter()
        .map(|u| (u.key.to_string(), demo_id(&["user", slug, u.key])))
        .collect();
    let patients: HashMap<String, Uuid> = CASES
        .iter()
        .map(|c| (c.code.to_string(), demo_id(&["patient", slug, c.code])))
        .collect();

    let ctx = ActionContext {
        clinic_id,
        actor_type: ActorType::System,
        actor_user_id: None,
        actor_role: None,
        source: ActionSource::System,
        request_id: Some("seed-demo".to_string()),
        idempotency_key: None,
    };

    // Idempotency guard: if any user_account already exists for this clinic, preserve untouched.
    let existing_user: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM clinic.user_account WHERE clinic_id = $1 LIMIT 1")
            .bind(clinic_id)
            .fetch_optional(pool)
            .await
            .map_err(db_error)?;

    if existing_user.is_some() {
        let catalog_seeded = seed_default_catalog(pool, &ctx).await?;
        let guide_articles_added = seed_guide_articles_for_clinic(pool, clinic_id).await?;
        seed_default_rules_pool(pool, clinic_id).await?;
        return Ok(SeedResult {
            clinic_id,
            created: false,
            generated_password: false,
            catalog_seeded,
            guide_articles_added,
            users,
            patients,
        });
    }

    let owner_email = resolve_owner_email(options.owner_email.as_deref());
    let (password, generated_password) = resolve_password(options.password.as_deref());
    let password_hash = hash_password(&password)
        .map_err(|e| DomainError::internal(format!("không thể băm mật khẩu mẫu: {e}")))?;

    let today = options.today;
    let stamp = at_vn_utc(today, 9, 0);

    let mut tx = pool.begin().await.map_err(db_error)?;

    // 1. Staff user accounts across all roles.
    for u in USERS {
        let email = if u.key == "owner" {
            owner_email.clone()
        } else {
            format!("{}@example.test", u.key)
        };
        sqlx::query(
            "INSERT INTO clinic.user_account (id, clinic_id, email, display_name, role, password_hash) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(users[u.key])
        .bind(clinic_id)
        .bind(&email)
        .bind(u.display_name)
        .bind(u.role.as_str())
        .bind(&password_hash)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    // 2. Demo patients P025..P032.
    let doctor_mai = users["doctor.mai"];
    let doctor_an = users["doctor.an"];
    let cs_maianh = users["cs.maianh"];
    let cs_thu = users["cs.thu"];
    let reception_lan = users["reception.lan"];

    for (index, case) in CASES.iter().enumerate() {
        let pid = patients[case.code];
        let idx_i32 = index as i32;
        let idx_u32 = index as u32;
        let birth_date = if case.code == "P032" {
            birthday_in_year(today + Duration::days(7), 1990)
        } else {
            NaiveDate::from_ymd_opt(1985 + idx_i32, 3 + idx_u32, 10 + idx_u32)
                .expect("demo birth date is valid")
        };
        let suffix = &case.code[1..];
        let full_name = format!("Bệnh nhân mẫu {suffix}");
        let phone = format!("0000000{suffix}");
        let gender = if index % 2 == 0 { "female" } else { "male" };
        let doc_id = if index % 2 == 0 {
            doctor_mai
        } else {
            doctor_an
        };
        let cs_id = if index % 2 == 0 { cs_maianh } else { cs_thu };
        let first_contact_at = today - Duration::days(case.days_since_session.unwrap_or(0) + 40);
        let marketing_opt_out = case.code == "P030";
        let (recommendation_at, expected_source, expected_reason) = if case.code == "P027" {
            (
                Some(today - Duration::days(14)),
                Some("doctor_recommendation"),
                Some("Tái khám theo khuyến nghị bác sĩ (mẫu)"),
            )
        } else {
            (None, None, None)
        };

        sqlx::query(
            "INSERT INTO clinic.patient \
             (id, clinic_id, code, full_name, phone, birth_date, gender, doctor_id, cs_owner_id, \
              first_contact_at, source, marketing_opt_out, recommendation_at, \
              expected_visit_source, expected_visit_reason) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
        )
        .bind(pid)
        .bind(clinic_id)
        .bind(case.code)
        .bind(&full_name)
        .bind(&phone)
        .bind(birth_date)
        .bind(gender)
        .bind(doc_id)
        .bind(cs_id)
        .bind(first_contact_at)
        .bind("mẫu")
        .bind(marketing_opt_out)
        .bind(recommendation_at)
        .bind(expected_source)
        .bind(expected_reason)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    // 3. Episodes, treatment plans, and completed sessions.
    for case in CASES {
        let pid = patients[case.code];
        let episode_id = demo_id(&["episode", slug, case.code]);
        let plan_id = demo_id(&["plan", slug, case.code]);
        let started_on = today - Duration::days(case.days_since_session.unwrap_or(0) + 40);
        let episode_title = format!("Đợt chăm sóc: {}", case.label);

        sqlx::query(
            "INSERT INTO clinic.episode (id, clinic_id, patient_id, title, started_on) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(episode_id)
        .bind(clinic_id)
        .bind(pid)
        .bind(&episode_title)
        .bind(started_on)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

        let is_laser = matches!(case.code, "P025" | "P026");
        let service_code = if is_laser { "laser-co2" } else { "skin-care" };
        let plan_status = if case.completed_sessions < case.total_sessions {
            "active"
        } else {
            "completed"
        };

        sqlx::query(
            "INSERT INTO clinic.treatment_plan \
             (id, clinic_id, patient_id, episode_id, doctor_id, service_code, title, \
              total_sessions, completed_sessions, status) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(plan_id)
        .bind(clinic_id)
        .bind(pid)
        .bind(episode_id)
        .bind(doctor_mai)
        .bind(service_code)
        .bind("Liệu trình mẫu")
        .bind(case.total_sessions)
        .bind(case.completed_sessions)
        .bind(plan_status)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;

        if let Some(age) = case.days_since_session {
            let session_id = demo_id(&["session", slug, case.code]);
            let protocol_id = if is_laser { Some("laser-co2") } else { None };
            sqlx::query(
                "INSERT INTO clinic.treatment_session \
                 (id, clinic_id, patient_id, plan_id, doctor_id, performed_at, protocol_id, title) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(session_id)
            .bind(clinic_id)
            .bind(pid)
            .bind(plan_id)
            .bind(doctor_mai)
            .bind(at_vn_utc(today - Duration::days(age), 10, 0))
            .bind(protocol_id)
            .bind("Buổi điều trị mẫu")
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        }
    }

    // 4. Appointments: future visit for P025, missed visit for P028, today's confirmed visit for P026.
    sqlx::query(
        "INSERT INTO clinic.appointment \
         (id, clinic_id, patient_id, doctor_id, starts_at, duration_min, status, missed_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(demo_id(&["appt", slug, "P025-next"]))
    .bind(clinic_id)
    .bind(patients["P025"])
    .bind(doctor_mai)
    .bind(at_vn_utc(today + Duration::days(10), 9, 0))
    .bind(45i32)
    .bind("booked")
    .bind(Option::<chrono::DateTime<Utc>>::None)
    .bind(reception_lan)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    sqlx::query(
        "INSERT INTO clinic.appointment \
         (id, clinic_id, patient_id, doctor_id, starts_at, duration_min, status, missed_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(demo_id(&["appt", slug, "P028-missed"]))
    .bind(clinic_id)
    .bind(patients["P028"])
    .bind(doctor_an)
    .bind(at_vn_utc(today - Duration::days(2), 14, 0))
    .bind(30i32)
    .bind("missed")
    .bind(Some(at_vn_utc(today - Duration::days(2), 15, 0)))
    .bind(reception_lan)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    sqlx::query(
        "INSERT INTO clinic.appointment \
         (id, clinic_id, patient_id, doctor_id, starts_at, duration_min, status, missed_at, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(demo_id(&["appt", slug, "P026-today"]))
    .bind(clinic_id)
    .bind(patients["P026"])
    .bind(doctor_an)
    .bind(at_vn_utc(today, 15, 0))
    .bind(30i32)
    .bind("confirmed")
    .bind(Option::<chrono::DateTime<Utc>>::None)
    .bind(reception_lan)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    // 5. Consents: messaging granted for P025..P028, marketing revoked for P030.
    for code in ["P025", "P026", "P027", "P028"] {
        sqlx::query(
            "INSERT INTO clinic.consent \
             (clinic_id, patient_id, kind, granted, granted_at, source, recorded_by) \
             VALUES ($1, $2, 'messaging', true, $3, 'mẫu', $4)",
        )
        .bind(clinic_id)
        .bind(patients[code])
        .bind(stamp)
        .bind(reception_lan)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    sqlx::query(
        "INSERT INTO clinic.consent \
         (clinic_id, patient_id, kind, granted, revoked_at, source, recorded_by) \
         VALUES ($1, $2, 'marketing', false, $3, 'mẫu', $4)",
    )
    .bind(clinic_id)
    .bind(patients["P030"])
    .bind(stamp)
    .bind(cs_thu)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;

    // 6. Initial CRM tasks.
    let demo_tasks = [
        ("P025", "d1", "Sau thủ thuật D+1", 0i64),
        ("P027", "overdue", "Quá hạn tái khám", -1i64),
        ("P028", "no_show", "Vắng/hủy chưa đặt lại", 0i64),
        ("P029", "abandoned", "Nguy cơ bỏ liệu trình", 0i64),
    ];
    for (code, rule, reason, due_offset) in demo_tasks {
        let task_key = format!("CRM:{rule}:{code}:demo");
        sqlx::query(
            "INSERT INTO clinic.crm_task \
             (clinic_id, task_key, patient_id, rule_key, reason, priority, owner_user_id, \
              due_at, suggested_action, source_event_id) \
             VALUES ($1, $2, $3, $4, $5, 'high', $6, $7, $8, 'demo')",
        )
        .bind(clinic_id)
        .bind(&task_key)
        .bind(patients[code])
        .bind(rule)
        .bind(reason)
        .bind(cs_maianh)
        .bind(at_vn_utc(today + Duration::days(due_offset), 9, 0))
        .bind("Liên hệ chăm sóc (mẫu)")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }

    // 7. Audit row.
    let clinic_id_str = clinic_id.to_string();
    let mut details = JsonObject::new();
    details.insert("patients".to_string(), json!(CASES.len()));
    details.insert("users".to_string(), json!(USERS.len()));
    record_tx(
        &mut tx,
        &ctx,
        "seed.demo",
        "clinic",
        Some(&clinic_id_str),
        Some(details),
    )
    .await?;

    tx.commit().await.map_err(db_error)?;

    // 8. Idempotent catalog, staff guide, and default CRM rules.
    let catalog_seeded = seed_default_catalog(pool, &ctx).await?;
    let guide_articles_added = seed_guide_articles_for_clinic(pool, clinic_id).await?;
    seed_default_rules_pool(pool, clinic_id).await?;

    if generated_password {
        println!(
            "Generated password for every demo account (shown once): {}",
            password
        );
    }

    Ok(SeedResult {
        clinic_id,
        created: true,
        generated_password,
        catalog_seeded,
        guide_articles_added,
        users,
        patients,
    })
}

/// Seed the demo clinic of the current installation (`ctx.the_clinic_id()`).
pub async fn seed_demo(pool: &PgPool, options: SeedDemoOptions) -> DomainResult<SeedResult> {
    let clinic_id = read_installation_clinic_id(pool).await.map_err(db_error)?;
    seed_demo_clinic(pool, clinic_id, options).await
}

/// Seed the demo clinic reading `PEMA_SEED_OWNER_EMAIL` and `PEMA_SEED_PASSWORD` from the environment.
pub async fn seed_demo_from_env(
    pool: &PgPool,
    today: Option<NaiveDate>,
) -> DomainResult<SeedResult> {
    let options = SeedDemoOptions {
        password: None,
        today: today.unwrap_or(DEMO_DAY),
        owner_email: None,
    };
    seed_demo(pool, options).await
}
