# PLAN-AI01 — Agent CSKH cho Pema: cách làm và phân gói việc

Trạng thái: kế hoạch, chưa có code. Nhánh: `feat/ai-agent-backend`.

**Mọi thứ mới (code, tài liệu, hạ tầng) nằm trong một thư mục duy nhất `pema-agent/` để không ảnh hưởng đến code cũ** (`prototype/`, `pema-kmp/`, `finance_server.py`, `docs/` PB01/PB02 giữ nguyên). Tài liệu SCOPE/SPEC/MODULEMAP/ARCH cho AI01 viết trong `pema-agent/docs/`; ở gốc repo chỉ thêm một dòng trỏ sang trong `README.md` và một checkpoint trong `SECTION_PROGRESS.md` khi hoàn tất.

Cách chạy: sau một lệnh "go" duy nhất, làm **toàn bộ** các gói A → (B1, B2, C1, C2, D, E song song) → F → G, không dừng chờ duyệt giữa các stage. Người chỉ nhận báo cáo tổng hợp cuối cùng và danh sách việc mở.

Tài liệu này là brief chung cho người và cho các subagent thực thi. Mọi subagent phải đọc file này và `AGENT.md` trước khi làm.

---

## 1. Mục tiêu

Biến `cnbphongkham` thành **một app duy nhất cho nhân viên: CRM + dashboard agent**, với **Zalo** là kênh ra khách. Giai đoạn này chỉ làm **CSKH bằng chữ**: hỏi bệnh theo câu mẫu, theo dõi sau điều trị theo mốc ngày, xử lý khách báo triệu chứng, nhắc lịch. Chưa xử lý ảnh, chưa ghép ảnh trước/sau.

Nguyên tắc không đổi:

1. **Hệ thống trước, AI sau.** Mốc chăm sóc, hồ sơ, nhắc việc chạy bằng quy tắc xác định (port từ `prototype/shared/crm-automation.js`). LLM chỉ làm phần ngôn ngữ.
2. **Agent đi qua cùng lớp action với UI.** Tool của agent = chính hàm mà REST route gọi. Không có đường riêng cho AI.
3. **Dữ liệu bệnh nhân không vào vector store, không ra khỏi hạ tầng.** Che PII trước mọi lời gọi LLM. AI service không có quyền đọc bảng `clinic.*`.
4. **AI chỉ soạn nháp; người duyệt rồi hệ thống gửi.** Dấu hiệu nguy hiểm chuyển bác sĩ ngay, không gọi LLM.
5. **Tuân `AGENT.md`:** dữ liệu trong repo là giả lập; AI draft kèm nguồn; không chẩn đoán tự động; sinh nhật không gửi tự động; `marketingOptOut` chặn tin marketing.

## 2. Phạm vi

| Làm trong AI01 | Không làm |
|---|---|
| BE FastAPI: auth/RBAC, audit, Patient/Session/Appointment/CRM/Conversation/ReviewItem | Thanh toán, hóa đơn (giữ PB02 như hiện tại) |
| Port quy tắc CRM sang Python + scheduler + test tương đương với bản JS | Xử lý/phân tích ảnh, ghép trước/sau |
| Zalo adapter: Bot API (mặc định), tài khoản cá nhân (tùy chọn, tắt mặc định), OA/ZNS (khung, nối sau) | Fine-tune model |
| AI service: LLM gateway (OpenAI-compatible), che PII, RAG trên tài liệu quy trình, 3 luồng LangGraph, hàng đợi duyệt | Bot tự gửi không qua duyệt |
| Next.js FE: đăng nhập, Việc hôm nay, Inbox, Hàng đợi duyệt, Patient 360 (đọc), Quản trị agent | Port lại toàn bộ Clinic Web cũ (chỉ port màn cần cho CSKH) |
| Hạ tầng: docker-compose, Ollama/llama-server, .env.example, hướng dẫn Tailscale | Triển khai cloud thật |

## 3. Kiến trúc (chốt)

```
Khách (Zalo) ──► Zalo Bot API / OA ──webhook──► BE FastAPI (server, 1 nhân CPU)
                 (tuỳ chọn) Node bridge zca-js ──►   ├─ adapters/zalo  (ChannelPort)
                                                     ├─ domain / actions / api / workers(scheduler)
                                                     ├─ Postgres schema clinic.*  (role be_app)
                                                     └─ Redis queue ──► job (đã che PII)
                                                                          │
Nhân viên ──► Next.js FE ──► BE API                                       ▼
                                             AI service (PC Linux, RTX 3060 12GB)
                                             ├─ llm/ (OpenAI-compatible → Ollama / llama-server)
                                             ├─ privacy/ (che PII)   rag/ (pgvector + BM25, schema ai.*)
                                             ├─ graphs/ intake · followup · triage (LangGraph)
                                             └─ tools.py → gọi BE actions qua HTTP (service token)
```

- **Một repo, nhiều tiến trình:** `api`, `scheduler`, `ai-worker`, (tuỳ chọn) `zalo-personal-bridge`.
- **Một Postgres server, hai schema, hai role.** `ai_service` không có grant trên `clinic.*`. Migration của mỗi schema do service sở hữu quản lý.
- **FE chỉ là UI.** Toàn bộ nghiệp vụ và phân quyền ở `actions/`. FE sinh kiểu TypeScript từ OpenAPI của BE.
- **Chế độ tài khoản cá nhân Zalo:** thư viện `zca-js` là Node, nên chạy thành một **bridge Node nhỏ** (nhận tin → POST vào BE; BE gọi bridge để gửi). Sau cùng `ChannelPort`, bật bằng cờ, mặc định tắt, dùng tài khoản phụ, có hạn mức tin chủ động/ngày và nút ngắt. Rủi ro khóa tài khoản ghi rõ trong README.
- **Không chép code từ zalo-agent.** Chỉ đọc để hiểu hành vi (API, gộp tin, hạn mức), rồi viết bản riêng. Không cần file license hay ghi nguồn.

## 4. Cấu trúc thư mục mới trong repo

Tất cả nằm dưới `pema-agent/`. Không tạo hay sửa file nào ngoài thư mục này (ngoại lệ: một dòng trỏ trong `README.md` gốc và checkpoint trong `SECTION_PROGRESS.md`, do gói F làm sau cùng).

```
pema-agent/
  README.md                   cách chạy toàn bộ, sơ đồ, liên kết tới docs
  Makefile                    lệnh chung: setup, lint, test, up, down
  backend/
    pyproject.toml            uv workspace, Python 3.12+ (3.14 nếu thư viện đủ)
    packages/contracts/       pydantic DTO dùng chung (action I/O, ChannelPort, job payload)
    apps/api/                 BE: app/{core,domain,actions,api,workers,adapters/zalo}, alembic (clinic.*)
    apps/ai_worker/           AI: {llm,privacy,rag,graphs,tools,eval}, alembic (ai.*)
    bridges/zalo-personal/    Node sidecar zca-js (tuỳ chọn, cờ tắt)
  frontend/                   Next.js (App Router, TS, Tailwind), openapi-typescript
  infra/                      docker-compose.yml, .env.example, ollama/, hướng dẫn Linux + Tailscale
  kb-samples/                 tài liệu da liễu HƯ CẤU để demo RAG
  docs/                       PLAN-AI01 (file này), SCOPE/SPEC/MODULEMAP/ARCH-AI01
```

Ràng buộc import (kiểm bằng import-linter): `domain/`, `actions/` không import `adapters/`, `api/`, hay AI; `ai_worker` chỉ gọi BE qua HTTP client trong `tools.py`.

## 5. Hợp đồng dùng chung (Stage A phải xong trước khi fan-out)

1. **OpenAPI skeleton** của BE: endpoint + DTO cho auth, patients/360, appointments, crm tasks/activities, conversations/messages, review_items, kb (proxy sang AI), admin (rules, channel settings, logs). Chưa cần logic, nhưng schema phải ổn định để FE và AI sinh kiểu.
2. **DDL Postgres**: schema `clinic.*` (tenant/clinic, user+role, patient, episode/plan/session, appointment, crm_rule/task/activity, conversation/message, review_item, consent, audit_log), schema `ai.*` (kb_document, kb_chunk+vector, job, run), hai role và grant.
3. **`ChannelPort`** (contracts): `parse_inbound(update) -> InboundMessage`, `send_text(conversation_ref, text)`, `verify_webhook(headers, body)`, `capabilities()`.
4. **Job payload** BE → AI: `job_id, clinic_id, patient_ref (mã), conversation_ref, masked_text, care_context_minimal, flow (intake|followup|triage), deadline`.
5. **Quy ước chung**: tên role (`owner, manager, doctor, cs_staff, reception, patient`), mã lỗi, định dạng thời gian (ISO 8601, +07:00), ngôn ngữ UI tiếng Việt, token brand (primary #0B4F94, navy #083A6E, sky #3CAAE5, Be Vietnam Pro).

## 6. Gói việc cho subagent

Mỗi gói: một subagent (định nghĩa `.claude/agents/pema-builder.md`, Sonnet 5.5, effort cao), làm trong **worktree riêng** của repo cnbphongkham, chỉ chạm thư mục của mình bên trong `pema-agent/` + test, xong trả về báo cáo ngắn (đã làm gì, test chạy ra sao, còn mở gì). Gói G gộp các worktree về nhánh `feat/ai-agent-backend`.

| Gói | Phạm vi | Đầu vào | Đầu ra / nghiệm thu |
|---|---|---|---|
| **A. Contracts & skeleton** (chạy trước, một mình) | Mục 5 + khung thư mục mục 4, `pyproject`, lint/pyright/ruff/import-linter, Makefile | PLAN-AI01, ARCH-PB01, crm-automation.js (để biết entity) | OpenAPI JSON sinh được; DDL chạy trên Postgres sạch; pytest rỗng pass; FE sinh được types từ OpenAPI |
| **B1. BE core** | auth (JWT, cookie), RBAC theo ma trận ARCH-PB01, audit, actions + routes cho patients/360, appointments, conversations, review_items | A | pytest ≥ hành vi chính; mọi mutation có audit; RLS theo clinic_id |
| **B2. CRM rules + scheduler** | Port 10 rule từ `crm-automation.js`/`crm-data.js` sang `domain/crm`, scheduler sinh `crm_task`, nhắc theo mốc, hạn mức tin chủ động/ngày, `marketingOptOut`, sinh nhật không tự gửi | A, crm-automation.js, crm-data.js | **Test tương đương**: cùng fixture (clock 2026-09-20, các case P025–P032) → cùng tập task như bản JS |
| **C1. Zalo Bot API adapter** | `adapters/zalo/bot_api.py` + middleware (allowlist, rate limiter, batcher gộp tin, khóa theo hội thoại, cắt 2000 ký tự), webhook route, chống trùng update_id; `oa_api.py` chỉ là stub (mục 8.1) | A, docs bot.zapps.me, đọc zalo-agent `src/zalo-bot`, `src/middleware` (chỉ để hiểu) | pytest với payload mẫu; chạy được với bot thử nghiệm; token qua env |
| **C2. Zalo personal bridge** (kênh gửi chủ động chính, mục 8.0) | `bridges/zalo-personal/` Node + `adapters/zalo/personal.py`; QR login, mã hóa credential, hạn mức/ngày, kill switch | A, zca-js docs, zalo-agent `src/zalo` (chỉ để hiểu) | Bật/tắt bằng cờ; README nêu rủi ro; test unit cho adapter Python |
| **D. AI service** | `llm/` gateway OpenAI-compatible; `privacy/` che PII VN (SĐT, CCCD, email, tên→mã) + test; `rag/` ingestion md/docx/pdf → chunk → bge-m3 → pgvector + BM25, hybrid RRF; `graphs/` intake (7 trường), followup (soạn tin theo template), triage (cờ đỏ trước LLM → phân loại → kb.search → nháp có trích dẫn → `review_item.create`); `tools.py` HTTP→BE; `eval/` bộ câu hỏi chuẩn | A, KB mẫu **hư cấu** về da liễu (tự tạo), model Qwen3-8B + bge-m3 qua Ollama | pytest cho privacy/rag/graphs với LLM giả; chạy thật được với Ollama; không có PII trong log |
| **E. Next.js FE** | App Router, TS, Tailwind, types từ OpenAPI; màn: Đăng nhập, Việc hôm nay, Inbox, Hàng đợi duyệt, Patient 360 (đọc), Quản trị (KB, rules, kênh, log); mobile-first cho CSKH; brand token | A (OpenAPI), design-specs/, AGENT.md mục mobile | Build pass, lint pass, chạy với BE mock; kiểm 1920×1020, 1440×900, 1280×720, 1024×768, 390×844 |
| **F. Infra & docs** | `pema-agent/infra/`: docker-compose (postgres+pgvector, redis, api, scheduler, ai-worker, ollama), .env.example, script tạo role/schema, hướng dẫn **Ubuntu native** (không WSL2) + Ollama/llama-server cho RTX 3060, Tailscale; `pema-agent/docs/`: SCOPE/SPEC/MODULEMAP/ARCH-AI01; `pema-agent/README.md`; sau cùng thêm một dòng trỏ trong `README.md` gốc và checkpoint trong `SECTION_PROGRESS.md` | A + kết quả các gói | `docker compose up` lên được; docs khớp hành vi thật |
| **G. Tích hợp & review** (sau cùng) | Gộp worktree, chạy toàn bộ test, vòng khép kín: tin Zalo giả → Inbox → nháp AI → duyệt → gửi; review bảo mật (PII, grant DB, token) | B–F | Báo cáo lỗi + fix nhỏ; danh sách việc còn mở |

Thứ tự: **A** → (B1, B2, C1, C2, D, E song song) → **F** (có thể bắt đầu sớm phần hạ tầng) → **G**. Chạy liền một mạch sau lệnh "go".

## 7. Quy ước cho subagent

- **Chỉ tạo/sửa file bên trong `pema-agent/`.** Code cũ (`prototype/`, `pema-kmp/`, `docs/` PB01/PB02, `finance_server.py`) chỉ được đọc.
- Đọc `AGENT.md`, `pema-agent/docs/PLAN-AI01.md`, và `docs/ARCH-PB01.md` trước. Không đọc/sửa `flutter-template/`. Không chạy grep đệ quy toàn repo (có `node_modules`, `build`); scope vào thư mục mình.
- Dữ liệu test, fixture, KB mẫu đều **hư cấu**. Không SĐT thật, không tên người thật, không chép nội dung ghi âm khách hàng.
- Không commit `.env`, token, DB `.local/`. Mỗi service có `.env.example`.
- Không chép code từ zalo-agent hay repo khác; viết bản riêng.
- Python: uv, ruff, pyright strict, pytest. TS: pnpm, eslint, prettier. Không `console.log`/`print` để debug; dùng logger và không log PII.
- Mỗi gói kết thúc bằng báo cáo ≤ 30 dòng: làm gì, test chạy gì và kết quả, giả định, việc mở. Không dán log dài.
- Không tự mở rộng phạm vi (ảnh, thanh toán, fine-tune). Gặp quyết định sản phẩm thì ghi vào "việc mở", không tự quyết.

## 8. Quyết định đã chốt (chủ dự án trả lời ngày 2026-10-01)

0. **Gửi chủ động tự động (chốt 2026-10-01):** vì chưa có OA/ZNS, gói C2 (tài khoản Zalo cá nhân phụ qua `zca-js`) là kênh gửi chủ động chính, thay cho "gửi tay". Phải có đủ chốt an toàn: tài khoản phụ, hạn mức tin chủ động/ngày (mặc định 60), giãn cách ngẫu nhiên 20–90 giây, chỉ gửi trong giờ làm việc, nút ngắt trên dashboard, credential mã hóa, và khi bridge lỗi/bị khóa thì task tự chuyển về "gửi tay". Cờ `ZALO_PERSONAL_ENABLED` vẫn tồn tại, `.env.example` đặt `true`, nhưng bridge chỉ chạy khi đã quét QR. Tin nhắc lịch đơn giản đi theo rule tự duyệt; tin có nội dung y khoa vẫn qua người duyệt.
1. **Chưa có Zalo OA/ZNS.** Giai đoạn AI01 chỉ làm Bot API (C1) và bridge cá nhân tùy chọn (C2). `oa_api.py` chỉ là stub `ChannelPort` ném `NotImplementedError` kèm TODO; không viết logic OA/ZNS. Nhắc lịch đi qua Bot API với khách đã nhắn bot, còn lại CSKH gửi tay từ dashboard (task "Gọi điện" / "SMS" như CRM hiện tại).
2. **PC chạy Ubuntu cài hẳn, không WSL2.** Gói F viết hướng dẫn cho Ubuntu native: driver NVIDIA, Ollama/llama-server, Docker, Tailscale. Không viết hướng dẫn Windows/WSL2.
3. **Vitech/MISA: chưa đụng.** Không tạo adapter, không tạo bảng đồng bộ. Chỉ để chỗ trong ARCH-AI01 ghi "tích hợp sau".
4. **Giữ cả Zalo và Patient app (web + KMP).** Zalo = hội thoại và nhắc lịch; Patient app = lịch sử, đơn thuốc, ảnh có đồng ý, trước/sau. BE phục vụ cả hai qua cùng `actions/`; AI01 không sửa Patient app, chỉ không được phá API mà nó sẽ dùng sau.
5. **Chuyên môn y khoa:** có bác sĩ chuyên môn trong nhóm duyệt nội dung và nháp AI. Mọi template, KB mẫu và rule triage trong repo vẫn là hư cấu; nội dung thật do bác sĩ đưa vào sau qua màn Quản trị. Tuân thủ pháp lý dữ liệu (Nghị định 13/2023) là trách nhiệm của chủ dự án; code vẫn giữ các biện pháp đã nêu (che PII, consent, audit, RLS).
