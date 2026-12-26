# pema-agent — Stack hợp nhất Pema Clinic CRM + Zalo Agent + Hub Connectors

> **Tổng quan:** Kho hợp nhất **Pema Clinic CRM + Zalo Agent + Hub Connectors** trên nhánh `feat/native-hub-connectors`, kết hợp 4 dịch vụ lõi thuần Rust (`pema-crm`, `agent`, `zalo-connector`, `hub-connectors`) với **1 dashboard duy nhất qua cổng `3020`** (TanStack Start + Bun), xác thực **Ed25519 JWKS SSO** giữa CRM và Agent, và **tách riêng 3 database `pema`, `cnb_agent` và `pema_hub_conn`** tuân thủ nghiêm ngặt quy tắc **L1**.

## Mô hình hệ thống

- **Một hệ thống, một phòng khám (single-tenant):** Mỗi bản cài đặt phục vụ đúng **một** phòng khám, với Postgres, Redis và bộ khóa riêng. Bảng `clinic.clinic` luôn chứa đúng một dòng (do `pema-crm migrate` khởi tạo và kiểm tra). Muốn phục vụ phòng khám thứ hai thì dựng một stack độc lập hoàn toàn (xem [infra/README.md](infra/README.md), mục "One system, one clinic").
- **4 thành phần dịch vụ hợp nhất:**
  - **`pema-crm`** (`backend/rust`, 22 crate, gồm thêm 5 crate hub gốc `crm-hub-types`, `crm-feat-hub-ghtk`, `crm-feat-hub-misa`, `crm-feat-hub-rx`, `crm-feat-hub-social`): API CRM phòng khám (lịch hẹn, Patient 360, chăm sóc lâm sàng, thu ngân, đơn thuốc, tài chính PB02, CSKH, SSE trực tiếp, và API `/api/v1/hub/*`, `/api/v1/hub-internal/*` cho GHTK, MISA, Đơn thuốc Quốc gia và liên thông hội thoại).
  - **`agent`** (`backend/agent-rust`, 18 crate gồm `plugin-delegation` và `plugin-hub-tools`, cùng `backend/apps/agent` với **14 plugin**): Lõi Agent đa kênh vận hành **4 nhân sự ảo** — **`le_tan`** (Lễ tân, 12 công cụ gồm báo phí & tra vận đơn GHTK chỉ đọc), **`follow_up`** (Chăm sóc, 5 công cụ), **`dieu_hanh`** (Điều hành, 30 công cụ gồm Zalo, Pancake/Facebook, TikTok, GHTK, MISA, Đơn thuốc Quốc gia), và **`truong_nhom`** (Trưởng nhóm, kênh `http-lead`, 13 công cụ gồm `delegate_task` của plugin `delegation` khai `Internal`, giao việc cho `dieu_hanh` qua kênh `ops-_lead` và `le_tan` qua kênh `http-_lead`) — cùng cơ chế kiểm soát gửi tin **`SendGuard`** (áp cho Zalo, Pancake và TikTok), kho tri thức và skill.
  - **`zalo` connector** (`connectors/zalo/rust`, 9 crate, binary `zalo-connector`, cổng nội bộ `:8089`): Bộ kết nối kênh Zalo (OA / Bot / bridge cá nhân) chuyển tiếp hội thoại hai chiều với `agent`.
  - **`hub-connectors`** (`connectors/hub/rust`, 5 crate: `hub-proto`, `hub-store`, `hub-pancake`, `hub-tiktok`, `hub-server`; binary `hub-server`, cổng nội bộ `:8090`, local `127.0.0.1:18090`): Dịch vụ connector gốc cho 2 kênh **`pancake`** (Pancake/Facebook) và **`tiktok`** trong cùng một tiến trình (`/pancake/*`, `/tiktok/*`, kiểm sẵn sàng `/ready`), nối hai chiều với `agent` qua giao thức connector, phục vụ gọi nội bộ từ `api` qua `/internal/v1/*` và ra internet qua `egress:3128`.
- **1 dashboard duy nhất (`:3020`):** Nhân viên đăng nhập một lần tại `http://localhost:3020` (hoặc qua Caddy `:80/:443` ở profile `proxy`) để thao tác cả phân hệ CRM, phân hệ gốc Kênh & Liên thông (`/hub/*`), bảng điều khiển Agent/Connectors và bong bóng nổi **`ZaloAgentBubble`** (3 vai trò tương tác: **Trưởng nhóm** mặc định, **Điều hành**, **Lễ tân**) trên cùng giao diện.
- **Xác thực Ed25519 JWKS SSO:** `pema-crm` phát hành/cung cấp khóa công khai JWKS Ed25519 để `agent` xác thực phiên đăng nhập nhân viên liền mạch (SSO) mà không cần đăng nhập lại hay chia sẻ mật khẩu CSDL.
- **Tách riêng 3 database `pema`, `cnb_agent` và `pema_hub_conn` (quy tắc L1):** Cùng hạ tầng Postgres nhưng cô lập hoàn toàn theo database và role riêng biệt — `pema-crm` chỉ truy cập DB `pema` (role `be_app`), `agent` chỉ truy cập DB `cnb_agent` (role `agent_rt_app`), còn `hub-connectors` chỉ truy cập DB `pema_hub_conn` (role `hub_conn_app`). Không dịch vụ nào đọc/ghi trực tiếp DB của dịch vụ khác; `agent` gọi CRM qua `/api/v1/agent-gateway/*` hoặc `/api/v1/hub-internal/*` (xác thực `PEMA_HUB_INTERNAL_KEY`).

## Sơ đồ kiến trúc

```text
Nhân viên (Trình duyệt)
   │
   ▼  HTTP :3020 (1 dashboard duy nhất; hoặc qua Caddy :80/:443 ở profile proxy)
frontend (TanStack Start + Nitro / Bun)
   ├──► Same-origin CRM & Hub API (/api/v1/**, /api/v1/hub/**, /healthz)
   │       ▼  HTTP :18020 (nội bộ :8000)
   │    api (Rust `pema-crm`, 22 crate)
   │       ├──► Postgres DB `pema` (schema `ctx.*`, `clinic.*`, role `be_app`)
   │       ├──► Redis (SSE live events, rate limit, khóa & hiện diện)
   │       ├──► Ed25519 JWKS SSO + `/api/v1/agent-gateway/*` + `/api/v1/hub-internal/*`
   │       └──► Nội bộ `/internal/v1/*` tới `hub-connectors:8090` (`PEMA_HUB_INTERNAL_KEY`)
   │
   └──► Same-origin Agent & Connectors UI (/agent/*, /connectors/{zalo,pancake,tiktok}/*, SSO Ed25519 JWKS)
           ▼
        agent (Rust `agent`, 18 crate, 14 plugin — 4 nhân sự ảo: `le_tan`, `follow_up`, `dieu_hanh`, `truong_nhom` + `SendGuard`)
           ├──► Postgres DB `cnb_agent` (role `agent_rt_app`, cô lập theo L1)
           ├──► zalo:8089 (Rust `zalo-connector`, 9 crate — kênh Zalo OA / Bot / cá nhân)
           └──► hub-connectors:8090 (Rust `hub-server`, 5 crate — kênh `pancake` & `tiktok`)
                   └──► Postgres DB `pema_hub_conn` (role `hub_conn_app`, cô lập theo L1)
        (api, agent, zalo, hub-connectors đều ra internet qua Squid `egress:3128`)
```

## Cấu trúc thư mục

| Đường dẫn | Nội dung |
|---|---|
| `backend/rust` | Cargo workspace CRM (22 crate, gồm 5 crate hub gốc GHTK/MISA/Đơn thuốc/Social), biên dịch binary `pema-crm` (API, migrate, bootstrap-roles, seed-demo, retention, healthcheck) |
| `backend/agent-rust` | Cargo workspace Agent (18 crate, gồm `plugin-delegation` và `plugin-hub-tools`), biên dịch binary `agent` (vòng lặp agent, 4 nhân sự ảo, giao việc `delegate_task`, `SendGuard`, kho tri thức, skill, xác thực JWKS SSO) |
| `backend/apps/agent` | Hồ sơ `agents/rag` với **14 plugin** (`web`, `knowledge`, `jev`, `skills`, `conversations`, `follow_up`, `connectors`, `social_tools`, `platform_tools`, `le_tan`, `zalo_tools`, `dieu_hanh`, `delegation`, `truong_nhom`), 4 nhân sự ảo và skill |
| `backend/openapi.json` | Hợp đồng OpenAPI của CRM API (nguồn sinh kiểu TypeScript cho frontend) |
| `connectors/zalo` | Zalo connector: Rust workspace `connectors/zalo/rust` (9 crate, binary `zalo-connector`), `bridge/` và tài liệu kết nối |
| `connectors/hub` | Hub connectors (`pancake` và `tiktok`): Rust workspace `connectors/hub/rust` (5 crate, binary `hub-server`), giao diện quản trị `ui/` và `Dockerfile` |
| `frontend` | Dashboard hợp nhất CRM + Kênh & Liên thông (`/hub/*`) + Agent dùng **TanStack Start + React + Tailwind v4 + Bun** (cổng `3020`) |
| `infra` | `docker-compose.yml`, override (`local`, `dev`, `proxy`), Dockerfile (`api`, `agent`, `frontend`, `egress`), Caddy, `.env.example`, script sao lưu/khôi phục |
| `kb-samples` | Tài liệu mẫu phục vụ kho tri thức của Agent |
| `docs` | Tài liệu kiến trúc, giao thức connector, hợp đồng cầu nối CRM–Agent, bảo mật và baseline CSDL |
| `demo-assets`, `recipes` | Tài nguyên demo hư cấu và công thức triển khai bổ trợ |

## Cách chạy

Yêu cầu trên máy phát triển: **Docker** (chạy stack đầy đủ), **Rust toolchain (`cargo`)** cho 4 workspace Rust và **Bun** cho frontend. Trên Windows không cài `make`, chạy trực tiếp các lệnh `docker compose`, `cargo`, `bun` tương ứng trong `Makefile`.

### 1. Chạy nhanh toàn bộ stack demo bằng Docker Compose (từ thư mục gốc repo)

```sh
docker compose up --build
```

Stack nạp cấu hình demo cục bộ (các cổng backend chỉ lắng nghe `127.0.0.1`, tự động chạy migration cho cả 3 DB và nạp dữ liệu mẫu):

- **Dashboard hợp nhất (CRM + `/hub/*` + Agent):** `http://localhost:3020`
- **API CRM (`pema-crm`):** `http://localhost:18020/healthz`
- **Agent / Zalo / Hub Connectors (local override, chỉ `127.0.0.1`):** `:18088`, `:18089`, `:18090` (`/ready` trên `hub-connectors`)
- **Tài khoản demo mặc định (dữ liệu hư cấu):** `admin@gmail.com` / `Admin@123` (trong `infra/.env.local-demo`; nếu để trống mật khẩu, `seed` sinh mật khẩu ngẫu nhiên và in một lần qua `docker compose logs seed`).
- Dừng stack: `docker compose down` (thêm `-v` nếu muốn xóa dữ liệu Postgres/Redis).

### 2. Vận hành stack bằng `Makefile` (từ `pema-agent/`)

```sh
make infra-secrets      # Tạo infra/.env với bí mật ngẫu nhiên (từ chối ghi đè)
make infra-config       # Kiểm tra cú pháp Docker Compose (default+app và proxy)
make up                 # Khởi chạy postgres, redis, migrate, agent-migrate, hub-migrate, egress, api, agent, zalo, hub-connectors
make up-app             # Khởi chạy toàn bộ stack kèm dashboard hợp nhất (:3020)
make up-proxy           # Khởi chạy sau Caddy reverse proxy (TLS, cổng 80/443)
make db-migrate         # Chạy migration CRM vào DB `pema` (one-shot `migrate`)
make agent-migrate      # Chạy migration Agent vào DB `cnb_agent` (one-shot `agent-migrate`)
make hub-migrate        # Chạy migration Hub Connectors vào DB `pema_hub_conn` (one-shot `hub-migrate`)
make ps                 # Xem trạng thái container
make down               # Dừng stack (dùng `make down-proxy` cho profile proxy)
```

### 3. Phát triển & kiểm tra tĩnh trên host (Rust + Bun)

Từ thư mục `pema-agent/`:

```sh
make setup              # cargo fetch cả 4 workspace (CRM, agent, zalo, hub) + bun install (frontend)
make format             # cargo fmt cả 4 workspace + prettier cho frontend
make lint               # cargo fmt --check + clippy (-D warnings) cả 4 workspace + eslint/prettier frontend
make typecheck          # cargo check cả 4 workspace + tsc --noEmit (frontend)
make types              # Sinh lại kiểu TypeScript từ backend/openapi.json và kiểm tra kiểu
```

Một số lệnh CLI thường dùng của `pema-crm` (`cargo run -p crm-server --bin pema-crm -- <lệnh>`): `migrate`, `bootstrap-roles`, `serve`, `seed-demo`, `retention --dry-run`, `healthcheck`. Binary `hub-server` trong `connectors/hub/rust` hỗ trợ: `serve`, `migrate`, `healthcheck [--url <url>]`.

## Các phân hệ chính trên Dashboard (`:3020`)

- **Pema Clinic CRM:** Tổng quan (`/dashboard`), Việc hôm nay (`/today`), Điều phối lịch (`/schedule`), Patient 360 (`/patients`), Dịch vụ & nguồn lực (`/services`, `/resources`, `/studio`), Thu ngân & đơn thuốc (`/cashier`, `/orders/:id`), Tài chính PB02 (`/finance/*`), cập nhật trực tiếp qua SSE (`GET /api/v1/events`).
- **Agent đa kênh & Connector (14 plugin, 4 nhân sự ảo):** Quản trị **4 nhân sự ảo**, kiểm soát gửi tin **`SendGuard`** (Zalo, Pancake/Facebook, TikTok), hộp thư hội thoại, kho tri thức và quản lý kết nối kênh (`/agent/*`, `/admin/agent/*`, `/connectors/{zalo,pancake,tiktok}/*`):
  - **`le_tan`** (Lễ tân, **12 công cụ**): tư vấn, tiếp nhận, đặt lịch cho khách (10 công cụ cơ bản + 2 công cụ chỉ đọc `ghtk_estimate_fee` và `ghtk_track_order` từ `platform_tools`).
  - **`follow_up`** (Chăm sóc, **5 công cụ**): chăm sóc sau thủ thuật và nhắc lịch chủ động qua case engine (`get_datetime`, `kb_search`, `kb_read`, `case_done`, `case_wait_until`).
  - **`dieu_hanh`** (Điều hành, **30 công cụ**, kênh `http-ops` và `ops-*`): 12 công cụ của Lễ tân + 6 công cụ `zalo_tools` + 6 công cụ `social_tools` (`social_list_accounts`, `social_list_threads`, `social_get_messages`, `social_send_message`, `social_reply_comment`, `social_push_clinical_photo` cho Pancake/Facebook và TikTok) + 6 công cụ nội bộ `platform_tools` (`ghtk_create_order`, `ghtk_cancel_order`, `misa_sync_voucher`, `misa_reconcile`, `rx_validate`, `rx_submit`).
  - **`truong_nhom`** (Trưởng nhóm, **13 công cụ**, kênh `http-lead`): 12 công cụ của Lễ tân + `delegate_task` (plugin `delegation`, khai `Internal`) giao việc cho `dieu_hanh` (`ops-_lead`) và `le_tan` (`http-_lead`).
- **Bong bóng nổi `ZaloAgentBubble`:** Gắn trực tiếp trên giao diện CRM với đủ **3 vai trò tương tác**: **Trưởng nhóm** (mặc định), **Điều hành**, **Lễ tân**.

## Kênh & Liên thông (`/hub/*` — dịch vụ gốc `hub-connectors`)

Phân hệ **Kênh & Liên thông** được tích hợp gốc ngay trong stack CRM + `hub-connectors` (không còn gọi ứng dụng PemaHub ngoài hay gắn mạng Docker ngoài `pema_vttech_bridge`):

- **Màn hình gốc (`/hub/*`, `/hub` chuyển hướng sang `/hub/inbox`):**
  - `/hub/inbox`: Hộp thư đa kênh (Pancake/Facebook, TikTok, FB Sandbox).
  - `/hub/channels`: Kết nối và quản lý kênh tin nhắn.
  - `/hub/shipping`: Vận chuyển & COD (báo phí, tạo/tra/hủy vận đơn, in nhãn PDF, webhook GHTK).
  - `/hub/prescriptions`: Đơn thuốc Quốc gia (tra mã ICD-10, kiểm tra và gửi đơn thuốc).
  - `/hub/misa`: Kế toán MISA (cấu hình, đồng bộ chứng từ, đối soát; có nút mở từ `/finance`).
  - Hồ sơ bệnh nhân 360 có tab liên kết hội thoại và thao tác đẩy ảnh lâm sàng vào hội thoại đã gắn với bệnh nhân.
- **Đường API & proxy nội bộ:**
  - Trình duyệt gọi same-origin `/api/v1/hub/**` qua `api` (`pema-crm`) bằng cookie phiên CRM và phân quyền CRM (không có mật khẩu kho riêng).
  - Quản trị connector kênh đi qua proxy `/connectors/pancake/*` và `/connectors/tiktok/*` tới `hub-connectors:8090/{pancake,tiktok}` (khai trong `PEMA_CONNECTOR_URLS`).
  - `api` gọi `hub-connectors:8090` qua `PEMA_HUB_CONNECTOR_INTERNAL_URL`; `agent` gọi API hub nội bộ của CRM (`/api/v1/hub-internal/**`) qua `HUB_API_INTERNAL_URL`; cả ba dịch vụ (`api`, `agent`, `hub-connectors`) dùng chung khóa nội bộ `PEMA_HUB_INTERNAL_KEY`.
- **Dịch vụ & CSDL riêng (`pema_hub_conn`):**
  - `hub-connectors` (`connectors/hub/rust`, binary `hub-server`, cổng nội bộ `:8090`, chỉ mạng `default`, không gắn `edge`) dùng DB riêng `pema_hub_conn` (role `hub_conn_app`), khởi tạo và migrate bởi dịch vụ one-shot `hub-migrate` (`make hub-migrate`).
  - Các biến cấu hình chính (không đặt giá trị bí mật vào kho git): `PEMA_HUB_CONN_APP_PASSWORD`, `PEMA_HUB_SECRET_KEY` (64 ký tự hex niêm phong token nền tảng), `PEMA_HUB_INTERNAL_KEY`, `PANCAKE_CONNECTOR_KEY`, `TIKTOK_CONNECTOR_KEY` (khóa cấp từ trang Connectors, ở local đặt trong `infra/.env.local`), `PEMA_HUB_PUBLIC_URL`.
  - Volume `pemahub-bridge-data` từ cầu nối cũ vẫn giữ khai báo trong compose để không mất dữ liệu lịch sử nhưng không còn dịch vụ nào gắn.

Chi tiết bảng cổng, đường nội bộ và biến cấu hình: [docs/PORT-MAP.md](docs/PORT-MAP.md), mục "Kênh & Liên thông (dịch vụ gốc `hub-connectors`)".

## Bất biến cầu nối Agent ↔ CRM (L1–L5) và quy tắc vận hành

Mọi thay đổi trong mã nguồn và hạ tầng phải tuân thủ 5 bất biến cầu nối (chi tiết tại [../.claude/rules/agent-crm-boundary.md](../.claude/rules/agent-crm-boundary.md) và [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md)):

- **L1 — Tách biệt 3 database `pema`, `cnb_agent` và `pema_hub_conn`:** Không thành phần nào được kết nối, đọc hoặc ghi trực tiếp DB của thành phần khác. Trên DB `pema`, `PUBLIC` bị thu hồi `CONNECT`, chỉ role `be_app` được truy cập; không cài `dblink`/`postgres_fdw`, không tạo role/schema/view riêng cho agent. Dữ liệu runtime của Agent nằm riêng trong DB `cnb_agent` (role `agent_rt_app`), và dữ liệu connector Pancake/TikTok nằm riêng trong DB `pema_hub_conn` (role `hub_conn_app`).
- **L2 — Một cổng duy nhất `/api/v1/agent-gateway`:** Giới hạn 8 route, xác thực bằng JWT Ed25519 sống ngắn với quyền `agent.*` theo từng route; API CRM không bao giờ chấp nhận token `aud = pema-agent` làm phiên nhân viên.
- **L3 — Sự kiện ra ngoài có kiểm soát:** CRM ký sự kiện bằng khóa riêng Ed25519 (`aud = pema-agent-events`) và chỉ gửi tới `PEMA_AGENT_EVENTS_URL`; payload không chứa tên, số điện thoại, bác sĩ hay ghi chú lâm sàng.
- **L4 — Dữ liệu thuộc CRM:** `clinic.patient_channel` và `clinic.agent_event` là dữ liệu thuộc CRM, độc lập với trạng thái bật/tắt của cầu nối.
- **L5 — Kiểm soát mở rộng cổng:** Mọi bổ sung route, quyền, loại sự kiện hoặc trường dữ liệu giữa CRM và Agent phải được duyệt theo hợp đồng [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md).

Quy tắc vận hành chung:

- Thời gian trên dây dùng ISO 8601 múi giờ `+07:00`; giao diện và thông báo lỗi dùng tiếng Việt.
- Không commit `.env`, khóa bí mật, token hay dữ liệu cá nhân thật; không ghi PII vào log.
- Mọi cổng dịch vụ mặc định chỉ lắng nghe `127.0.0.1` (`PEMA_*_BIND`), chỉ công khai qua Caddy khi bật profile `proxy`.

## Tài liệu tham khảo

| Tài liệu | Nội dung |
|---|---|
| [infra/README.md](infra/README.md) | Chi tiết Docker Compose, single-tenant, Caddy proxy, role DB, sao lưu & khôi phục |
| [infra/ubuntu/HUONG-DAN-UBUNTU.md](infra/ubuntu/HUONG-DAN-UBUNTU.md) | Hướng dẫn vận hành trên Ubuntu và backup định kỳ |
| [frontend/README.md](frontend/README.md) | Kiến trúc frontend TanStack Start + Bun, mock server, same-origin proxy |
| [connectors/zalo/README.md](connectors/zalo/README.md) | Kiến trúc và vận hành Zalo connector (`zalo-connector`) |
| [docs/CONNECTOR-PROTOCOL.md](docs/CONNECTOR-PROTOCOL.md) | Giao thức trao đổi giữa `agent` và connector |
| [docs/PLAN-rust-agent-core.md](docs/PLAN-rust-agent-core.md) | Kiến trúc lõi Rust Agent (`backend/agent-rust`) |
| [../.claude/rules/agent-crm-boundary.md](../.claude/rules/agent-crm-boundary.md) | Luật bất biến L1–L5 giữa CRM và Agent |
| [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md) | Hợp đồng cầu nối `/api/v1/agent-gateway` và sự kiện ra ngoài |
| [docs/PLAN-db-baseline.md](docs/PLAN-db-baseline.md) | Baseline CSDL CRM `pema` (`ctx`, `clinic`) |
| [docs/SECURITY-REVIEW-AI01.md](docs/SECURITY-REVIEW-AI01.md) | Rà soát bảo mật và phân quyền |
| [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) | Thông báo giấy phép bên thứ ba |
