# CONTRACTS-AI01 — Hợp đồng dùng chung (stage A)

Trạng thái: khung đã chốt ở stage A, chưa có logic nghiệp vụ. Các gói B1, B2, C1, C2, D, E, F đọc file này trước khi code. Nguồn sự thật là code: `backend/packages/contracts` (DTO), `backend/apps/api/openapi.json` (REST), `backend/apps/api/alembic` và `backend/apps/ai_worker/alembic` (DDL). File này chỉ giải thích và ánh xạ.

Quy tắc đổi hợp đồng: sau stage A chỉ **thêm** (trường tùy chọn, giá trị enum mới, endpoint mới). Đổi tên hoặc xóa phải ghi vào mục "Thay đổi" cuối file và báo gói G. Sau mỗi thay đổi DTO/route chạy `make openapi` (và `make types` cho FE); test `test_committed_openapi_json_is_up_to_date` sẽ fail nếu quên.

## 1. Quy ước chung

| Chủ đề | Quy ước |
|---|---|
| Vai trò | `owner, manager, doctor, cs_staff, reception, patient` (`pema_contracts.roles.Role`). AI worker là `ActorType.agent`, không phải vai trò thứ bảy. Ánh xạ từ ARCH-PB01: Lễ tân→reception, Bác sĩ→doctor, Chăm sóc→cs_staff, Quản lý→owner/manager, Người bệnh→patient. Thu ngân không có trong AI01 (không làm thanh toán). |
| Quyền | `Permission` là bộ mã ổn định (`patient.read`, `review.decide_clinical`, `admin.kill_switch`, `agent.submit`...). Ma trận role→permission do B1 cài từ ARCH-PB01, deny by default. Chỉ `actions/` quyết định quyền. |
| Thời gian | ISO 8601 có offset `+07:00` (`VnDatetime`). Input không có offset bị từ chối; input offset khác được đổi sang +07:00. Ngày thuần dùng `YYYY-MM-DD`. DB lưu `timestamptz`. |
| Lỗi | Mọi lỗi trả `ErrorResponse{error:{code,message,details,request_id}}`. `code` là `ErrorCode` (bảng map HTTP nằm ở `ERROR_HTTP_STATUS`); `message` tiếng Việt, không chứa PII. Code ném `DomainError(code, message)`. |
| Khóa lạc quan | Mọi bản ghi sửa được có `version` (int). Request sửa gửi lại `version`; lệch → `version_conflict` (409). |
| Idempotency | Header `Idempotency-Key` trên: gửi tin, resolve task, approve review, `POST /agent/review-items` (khóa tự nhiên là `job_id`). Cùng key + cùng body → trả kết quả cũ. |
| Phân trang | `Page[T]{items,total,limit,offset}`; query `limit` (1..200, mặc định 50), `offset`. |
| Ngôn ngữ UI | Tiếng Việt. Mã enum, tên trường, operationId: tiếng Anh snake_case. |
| Brand | primary #0B4F94, navy #083A6E, sky #3CAAE5, font Be Vietnam Pro (cho gói E). |
| Dữ liệu | Toàn bộ tổng hợp. `patient_ref` = `patient.code` (mã giả danh như `P025`), không phải tên/SĐT. |

## 2. Ánh xạ entity: JS cũ → bảng → DTO → endpoint

| Khái niệm (nguồn JS) | Bảng Postgres | DTO (`pema_contracts`) | Endpoint chính (`/api/v1`) |
|---|---|---|---|
| Phòng khám (tenant) | `clinic.clinic` | `UserSummary.clinic_*` | `POST /auth/login` (slug) |
| Nhân sự + vai trò (`staff-context.js`) | `clinic.user_account` | `UserSummary`, `MeResponse` | `/auth/*`, `GET /me`, `GET /permissions` |
| `patient` (+ `p.crm`: owner, marketingOptOut, recommendationAt, expectedVisitSource, lastContactAt, latestOutcome, nextAction*) | `clinic.patient` | `PatientOut/Create/Update` | `/patients`, `/patients/{id}` |
| Hồ sơ 360 (`PemaCRM.timeline`, `profile`) | read model từ nhiều bảng | `Patient360`, `CrmProfile`, `TimelineEvent` | `GET /patients/{id}/360` |
| Đợt điều trị / kế hoạch / buổi (`servicePlans`, `sessions`; `protocolId`='laser-co2') | `episode`, `treatment_plan`, `treatment_session` | `EpisodeOut`, `TreatmentPlanOut`, `TreatmentSessionOut` | nằm trong 360 (ghi buổi: B1 thêm route) |
| `operations.appointments` (booked…missed) | `clinic.appointment` | `AppointmentOut/Create/Update/Transition` | `/appointments`, `.../check-in\|start\|complete\|cancel\|miss` |
| `crmAutomationRules` (10 rule d1…birthday) | `clinic.crm_rule` | `CrmRuleOut/Update`, `RuleKey`, `RuleSendMode` | `GET /admin/rules`, `PATCH /admin/rules/{rule_key}` |
| `crmTasks` (key = rule+patient+source) | `clinic.crm_task` (`task_key` UNIQUE) | `CrmTaskOut`, `CrmTaskResolve` | `GET /crm/tasks`, `POST /crm/tasks/{id}/resolve` |
| `crmActivities` + `outcomes` (10 kết quả) + kênh Gọi điện/Zalo/SMS/Ghi chú | `clinic.crm_activity` | `CrmActivityOut/Create`, `CrmOutcome`, `CrmChannel` | `/crm/activities` |
| Hội thoại Zalo | `clinic.conversation`, `clinic.channel_identity` | `ConversationSummary/Out/Update` | `/conversations` |
| Tin nhắn (đến/đi, nháp AI, tin hệ thống) | `clinic.message` (`update_id` chống trùng, `proactive`) | `MessageOut/Create` | `/conversations/{id}/messages` |
| Hàng đợi duyệt (nháp AI, tóm tắt intake, cảnh báo triage) | `clinic.review_item` | `ReviewItemOut/Create/Approve/Reject/Escalate`, `SourceCitation` | `/review-items`, `POST /agent/review-items` |
| Consent (messaging, marketing, media, data_processing) | `clinic.consent` | `ConsentOut/Create` | `/patients/{id}/consents` |
| Audit | `clinic.audit_log` (append-only) | `AuditRecord`, `AuditLogOut` | `GET /admin/logs/audit` |
| Cài đặt kênh (kill switch, hạn mức, giờ gửi, giãn cách, bridge) | `clinic.channel_setting` | `ChannelSettingsOut/Update`, `KillSwitchRequest`, `BridgeState` | `/admin/channels`, `POST .../kill-switch` |
| Tài liệu KB, chunk + vector | `ai.kb_document`, `ai.kb_chunk` | `KbDocumentOut/Update`, `KbSearch*` | `/kb/documents`, `/kb/search` (BE proxy sang AI) |
| Job BE→AI, lần chạy | `ai.job`, `ai.run` | `AiJobPayload`, `AgentRunOut` | `GET /admin/logs/agent-runs` |

Ghi chú ánh xạ rule (B2 dùng): `RuleKey` = `d1,d3,d7,due,overdue,no_show,abandoned,dormant90,dormant180,birthday,manual`. Cột `crm_rule.send_mode` ∈ `staff_task` (mặc định, giống JS `actionType`), `auto_reminder`, `draft_for_review`. CHECK trong DB: rule `birthday` luôn `staff_task` (sinh nhật không tự gửi). `marketingOptOut` nằm ở `patient.marketing_opt_out`; `crm_rule.conditions.marketing` quyết định rule có bị chặn bởi opt-out hay không (giữ nguyên logic JS).

## 3. `ChannelPort` (`pema_contracts.channel`)

```python
class ChannelPort(Protocol):
    @property
    def kind(self) -> ChannelKind: ...                      # zalo_bot | zalo_personal | zalo_oa
    def capabilities(self) -> ChannelCapabilities: ...
    def verify_webhook(self, headers: Mapping[str, str], body: bytes) -> bool: ...
    def parse_inbound(self, update: Mapping[str, object]) -> InboundMessage | None: ...
    async def send_text(self, conversation_ref: str, text: str, *, proactive: bool = False) -> SendResult: ...
```

- `capabilities()` mô tả kênh: `can_send_proactive`, `daily_cap` (None = kênh không đặt hạn mức), `requires_friend`, `max_text_length` (2000), `min_gap_seconds/max_gap_seconds`, `send_window_start/end` (HH:MM, +07:00), `supports_inbound`, `supports_templates`.
- **Zalo personal là kênh chủ động chính (PLAN mục 8.0):** `can_send_proactive=True`, `daily_cap=60` (hằng `ZALO_PERSONAL_DEFAULT_DAILY_CAP`), `requires_friend=True`, gap 20–90 giây, giờ làm việc. Zalo Bot API: `can_send_proactive=False` (chỉ trả lời khách đã nhắn bot). OA: stub, ném `NotImplementedError`.
- `send_text(proactive=True)` đánh dấu tin không do tin đến gần đây kích hoạt. Adapter tự áp hạn mức/ngày, cửa sổ giờ, giãn cách, kill switch và **trả `SendResult(status=rejected, error_code=...)`** thay vì ném lỗi (`channel_daily_cap_reached`, `channel_kill_switch_on`, `channel_outside_send_window`, `channel_recipient_not_reachable`). Khi bridge lỗi/bị khóa, task chuyển về "gửi tay" (hành vi của B2/C2).
- `parse_inbound` trả `None` cho update không phải tin của khách (sự kiện follow, v.v.). `InboundMessage.update_id` dùng chống trùng (DB: unique `(clinic_id, channel, update_id)` trên `clinic.message`). Ảnh/sticker/voice → `kind=unsupported`, không xử lý.
- Batcher, khóa theo hội thoại, cắt 2000 ký tự, rate limiter nằm ở middleware adapter (C1/C2), không ở contract.

## 4. Job payload BE→AI và endpoint của agent

`AiJobPayload`: `job_id, clinic_id, patient_ref, conversation_ref, masked_text, care_context_minimal, flow (intake|followup|triage), deadline` (+ tùy chọn `masking_version, trigger_message_id, crm_task_id, enqueued_at, request_id`). `care_context_minimal` chỉ có mã và số: `lifecycle_stage, days_since_last_visit, last_protocol_id, days_since_last_session, remaining_sessions, days_to_next_appointment, followup_milestone (d1|d3|d7), marketing_opt_out, intake_missing_fields (7 trường IntakeField), recent_turns (đã che, tối đa 10)`. Không có tên, SĐT, địa chỉ, CCCD, ghi chú lâm sàng. `deadline` quá hạn → worker bỏ job (`expired`). 7 trường intake: `chief_complaint, onset_duration, affected_area, previous_treatments, allergies, current_medications, patient_goal` (tên trường cố định; câu hỏi mẫu do bác sĩ duyệt sau).

Agent chỉ đi qua hai endpoint (service token, quyền `agent.submit`, chạy cùng `actions/` với UI):

| Endpoint | Việc |
|---|---|
| `POST /agent/review-items` | tạo `review_item` (reply_draft, followup_draft, intake_summary, triage_alert); idempotent theo `job_id`; red flag ⇒ `requires_doctor=true` (CHECK trong DB) |
| `GET /agent/patients/{patient_ref}/care-context?clinic_id=` | lấy lại `CareContextMinimal` |

AI không có endpoint gửi tin: gửi chỉ xảy ra sau `POST /review-items/{id}/approve` do người duyệt. Nháp AI phải kèm `sources` (trích dẫn KB).

## 5. Database

**Chạy migration** (Postgres 15+ có pgvector, ví dụ `pgvector/pgvector:pg17`):

```
export PEMA_MIGRATION_DATABASE_URL=postgresql+psycopg://postgres:<pw>@host:5432/pema
export PEMA_BE_APP_PASSWORD=...  PEMA_AI_SERVICE_PASSWORD=...   # tùy chọn: cho role đăng nhập
cd pema-agent/backend
uv run alembic -c apps/api/alembic.ini upgrade head        # schema clinic.*
uv run alembic -c apps/ai_worker/alembic.ini upgrade head  # schema ai.*
```

Mỗi service có lịch sử riêng, bảng version nằm ở `public.alembic_version_clinic` / `public.alembic_version_ai` (không role runtime nào có quyền). Hai migration đều tạo role còn thiếu (idempotent), nên chạy thứ tự nào cũng được. Role mặc định `NOLOGIN`; đặt `PEMA_BE_APP_PASSWORD` / `PEMA_AI_SERVICE_PASSWORD` thì migration cấp `LOGIN PASSWORD` (gói F có thể làm bằng script riêng thay vì biến môi trường).

**Role và grant**

| Role | clinic.* | ai.* |
|---|---|---|
| `be_app` (API, scheduler) | SELECT/INSERT/UPDATE/DELETE; `audit_log` chỉ SELECT/INSERT; không sở hữu bảng nên RLS có hiệu lực | chỉ SELECT `ai.job`, `ai.run` |
| `ai_service` (AI worker) | **không có gì** (không cả USAGE schema) | toàn quyền DML trên `ai.*` |
| owner/migration (`postgres`) | sở hữu bảng, bỏ qua RLS | sở hữu |

Bảng mới trong migration sau tự được cấp DML cho `be_app` (default privileges): migration nào cần hẹp hơn phải `REVOKE`.

**RLS theo `clinic_id`** (mọi bảng `clinic.*`, kể cả `clinic.clinic` theo `id`): chính sách `clinic_id = clinic.current_clinic_id()`. Mỗi transaction của API phải gọi trước:

```sql
SELECT set_config('app.clinic_id', '<clinic uuid>', true);   -- is_local = true
```

Không đặt ⇒ không thấy dòng nào (fail closed); ghi sang clinic khác bị `row-level security` chặn. Trước khi biết clinic (login, webhook, scheduler) dùng hai hàm SECURITY DEFINER: `clinic.resolve_clinic(slug) → uuid` và `clinic.list_active_clinic_ids()`; chỉ `be_app` có EXECUTE.

**Toàn vẹn**: khóa ngoại ghép `(clinic_id, id)` giữa mọi bảng con–cha (không thể trỏ sang dòng của clinic khác); `audit_log` append-only (cấp quyền + trigger chặn UPDATE/DELETE/TRUNCATE kể cả owner); `review_item` red_flag bắt buộc `requires_doctor`; `crm_rule` birthday bắt buộc `staff_task`; `crm_task.task_key` UNIQUE (chống sinh lại); `review_item (clinic_id, job_id)` UNIQUE.

**Chưa có trong DDL (cố ý, để gói sau quyết)**: ràng buộc chống trùng lịch bác sĩ (B1 xác nhận quy tắc rồi mới thêm), tài khoản người bệnh liên kết `patient`, bảng đồng bộ Vitech/MISA (chưa đụng theo mục 8.3), ma trận role→permission (B1).

Kiểm thử đã chạy trên Postgres 17 + pgvector: `backend/tests/test_database.py` (16 test: bảng, RLS bật, `ai_service` không đọc được `clinic.*`, cách ly clinic, ghi chéo clinic bị chặn, audit append-only, FK ghép, CHECK birthday/red flag, chống trùng `update_id`, vector + tsvector, downgrade/upgrade).

## 6. Ràng buộc import (import-linter, `make lint`)

- Lớp BE: `app.bootstrap` > `app.api | app.workers | app.adapters` > `app.actions` > `app.domain` > `app.core`.
- `app.domain` và `app.actions` không import `app.adapters`, `app.api`, `app.workers`, `ai_worker`, `langgraph`, `langchain*`, `openai`, `ollama`. Gửi tin trong actions đi qua `ChannelPort` do `app.bootstrap` tiêm vào.
- `ai_worker` không import `app`; chỉ nói chuyện với BE bằng HTTP trong `ai_worker/tools.py`. `app` không import `ai_worker`. `pema_contracts` không import cả hai.
- Chỗ gắn (composition root) duy nhất là `app/bootstrap.py`.

## 7. Bố cục code để các gói không đạp lên nhau

| Gói | Sở hữu |
|---|---|
| B1 | `app/api/routers/{auth,patients,appointments,conversations,review_items,agent}.py` (thay thân 501), `app/actions/`, `app/core/`, `alembic` (migration mới) |
| B2 | `app/domain/crm/`, `app/workers/`, `routers/crm.py` + `routers/admin.py` phần rules |
| C1, C2 | `app/adapters/zalo/`, `routers/webhooks.py`, `bridges/zalo-personal/` |
| D | `apps/ai_worker/**`, `routers/kb.py` phần proxy, `kb-samples/` |
| E | `frontend/**` (giữ script `gen:types`) |
| F | `infra/**`, `docs/` còn lại, `README.md` |

Thêm endpoint/DTO mới: sửa `pema_contracts/*` + router, chạy `make openapi`, commit cả `openapi.json` và `frontend/src/lib/api/schema.d.ts`.

## 8. Thay đổi sau stage A

(chưa có)
