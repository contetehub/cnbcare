# pema-agent (Pema CRM — nhánh `split/crm`)

> **Hiện trạng:** Nhánh `split/crm` là sản phẩm **Pema CRM thuần** (không chứa agent — agent đã tách thành sản phẩm riêng ở nhánh `split/agent` từ tag `split-base`). Toàn bộ hệ thống chạy thuần **Rust (`backend/rust`, binary `pema-crm`, 17 crate) + TanStack Start & Bun (`frontend`) + Postgres `pema` + Redis + Docker Compose (`infra/`)**.

## Mô hình hệ thống

**Một hệ thống, một phòng khám (single-tenant):** mỗi bản cài đặt phục vụ đúng **một** phòng khám, với Postgres, Redis và bộ khóa mã hóa riêng. Không dùng RLS, không có mã phòng khám khi đăng nhập; bảng `clinic.clinic` luôn chứa đúng một dòng (do `pema-crm migrate` khởi tạo và kiểm tra). Muốn phục vụ phòng khám thứ hai thì dựng một stack độc lập hoàn toàn (xem [infra/README.md](infra/README.md), mục "One system, one clinic").

Cổng giao tiếp cho agent bên ngoài (`/api/v1/agent-gateway/*`) và bộ gửi sự kiện ra ngoài được giữ sẵn nhưng **tắt mặc định** cho tới khi cấu hình `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` và `PEMA_AGENT_EVENTS_URL`.

## Sơ đồ kiến trúc

```text
Nhân viên (Trình duyệt)
   │
   ▼  HTTP :3020 (hoặc qua Caddy :80/:443 ở profile proxy, mạng edge 172.29.81.0/24)
frontend (TanStack Start + Nitro / Bun)
   │  forward same-origin /api/v1/** và /healthz → PEMA_API_INTERNAL_URL
   ▼  HTTP :18020 (nội bộ container :8000)
api (Rust binary `pema-crm`, Axum, 17 crate, hợp đồng backend/openapi.json)
   ├──► Postgres `pema` (schema `ctx.*`, `clinic.*`, runtime role `be_app`, không RLS)
   ├──► Redis (SSE live events `GET /api/v1/events`, rate limit, hiện diện & khóa)
   └──► Cầu nối Agent (TẮT mặc định; chỉ bật khi đặt PEMA_AGENT_GATEWAY_PUBLIC_KEYS / PEMA_AGENT_EVENTS_URL)
```

## Cấu trúc thư mục

| Đường dẫn | Nội dung |
|---|---|
| `backend/rust` | Cargo workspace (17 crate) biên dịch binary duy nhất `pema-crm` (API, migrate, bootstrap-roles, seed-demo, retention, healthcheck) |
| `backend/openapi.json` | Hợp đồng OpenAPI của CRM API (nguồn sinh kiểu TypeScript cho frontend) |
| `frontend` | Ứng dụng web nhân viên dùng **TanStack Start + React + Tailwind v4 + Bun** (Nitro server, mock backend bám `openapi.json`) |
| `infra` | `docker-compose.yml`, các override (`local`, `dev`, `proxy`), Dockerfile đa tầng (Rust + Bun), `.env.example`, `.env.local-demo`, script sao lưu/khôi phục và hướng dẫn Ubuntu |
| `docs` | Tài liệu thiết kế, hợp đồng cầu nối CRM–Agent, bảo mật và baseline CSDL |
| `demo-assets`, `recipes` | Tài nguyên demo hư cấu và công thức triển khai bổ trợ |

### 17 crate trong `backend/rust/crates/`

| Lớp | Danh sách crate |
|---|---|
| **Nền tảng & hạ tầng (8)** | `crm-contracts`, `crm-domain`, `crm-crypto`, `crm-db-core`, `crm-migrate`, `crm-auth-http`, `crm-live`, `crm-rules-data` |
| **Nghiệp vụ CRM (8)** | `crm-feat-patients`, `crm-feat-appointments`, `crm-feat-care`, `crm-feat-cskh`, `crm-feat-finance`, `crm-feat-orders`, `crm-feat-profile-resources`, `crm-feat-agent-gateway` |
| **Máy chủ & CLI (1)** | `crm-server` (sinh binary `pema-crm`) |

## Cách chạy

Yêu cầu trên máy phát triển: **Docker** (chạy stack đầy đủ), **Rust toolchain (`cargo`)** cho backend, và **Bun** cho frontend. Trên Windows không cài `make`, chạy trực tiếp các lệnh `docker compose`, `cargo`, `bun` tương ứng trong `Makefile`.

### 1. Chạy nhanh toàn bộ stack demo bằng Docker Compose (từ thư mục gốc repo)

```sh
docker compose up --build
```

Stack đọc `pema-agent/infra/docker-compose.yml` + `docker-compose.local.yml` + `.env.local-demo` (chỉ lắng nghe `127.0.0.1`, tự động chạy `migrate` và `seed`):

- **Web CRM (TanStack Start + Bun):** `http://localhost:3020`
- **API CRM (Rust `pema-crm`):** `http://localhost:18020/healthz`
- **Tài khoản demo mặc định (dữ liệu hư cấu):** `admin@gmail.com` / `Admin@123` (đặt trong `infra/.env.local-demo`; nếu để trống mật khẩu, `seed` sinh mật khẩu ngẫu nhiên và in một lần qua `docker compose logs seed`).
- Dừng stack: `docker compose down` (thêm `-v` nếu muốn xóa dữ liệu Postgres/Redis).

### 2. Chạy stack bằng Docker Compose trong `pema-agent/` (`infra/`)

Từ thư mục `pema-agent/`:

```sh
make infra-secrets      # Tạo infra/.env với bí mật ngẫu nhiên (từ chối ghi đè)
make infra-config       # Kiểm tra cú pháp compose (default+app và proxy)
make up                 # Khởi chạy postgres, redis, migrate (one-shot), api (:18020)
make up-app             # Khởi chạy cả stack kèm frontend (:3020)
make up-proxy           # Khởi chạy sau Caddy reverse proxy (TLS, cổng 80/443)
make ps                 # Xem trạng thái container
make down               # Dừng stack (dùng `make down-proxy` cho profile proxy)
```

Không dùng `make` (Windows PowerShell / CLI trực tiếp từ `pema-agent/`):

```powershell
docker compose -f infra/docker-compose.yml --env-file infra/.env --profile app up -d --build
docker compose -f infra/docker-compose.yml --env-file infra/.env down
```

### 3. Phát triển trên host (Rust + Bun)

**Backend Rust (`pema-agent/backend/rust`):**

```sh
cargo fetch
cargo check --workspace
cargo fmt --all -- --check
cargo clippy --workspace -- -D warnings
```

Các lệnh CLI chính của binary `pema-crm` (chạy trực tiếp bằng `cargo run -p crm-server --bin pema-crm -- <lệnh>` hoặc trong container `api`):

- `pema-crm migrate` — khởi tạo role `be_app`, áp migration SQL nhúng, tạo và xác nhận bảng `clinic.clinic` có đúng 1 dòng.
- `pema-crm bootstrap-roles` — tạo hoặc xoay mật khẩu role `be_app`, thu hồi `CONNECT` của `PUBLIC` trên DB `pema`.
- `pema-crm serve --host 0.0.0.0 --port 8000` — khởi chạy HTTP API server.
- `pema-crm seed-demo` — nạp dữ liệu demo hư cấu vào DB trống (idempotent).
- `pema-crm retention --dry-run` — đếm bản ghi quá hạn theo chính sách lưu trữ (không xóa).
- `pema-crm healthcheck --url http://127.0.0.1:8000/healthz` — kiểm tra sức khỏe container.

**Frontend TanStack Start + Bun (`pema-agent/frontend`):**

```sh
bun install
bun run dev:mock        # Backend giả (:4010) + Vite dev (:3000), không cần Docker/DB
bun run dev             # Chạy với API thật (PEMA_API_URL, mặc định http://127.0.0.1:8000)
bun run gen:types       # Sinh lại src/lib/api/schema.d.ts từ ../backend/openapi.json
bun run check:types     # Kiểm tra kiểu TypeScript (tsc --noEmit)
bun run lint            # Kiểm tra ESLint
bun run build           # Build Nitro server vào .output/
bun run start           # Chạy server production (`bun .output/server/index.mjs`)
```

Khi chạy `bun run dev:mock`, mở `http://127.0.0.1:3000` và đăng nhập bằng các tài khoản hư cấu (mật khẩu chung `demo1234`): `owner@pema.test`, `manager@pema.test`, `doctor@pema.test`, `cs@pema.test`, `reception@pema.test`.

## Các phân hệ CRM chính

- **Vận hành & Lịch hẹn:** Tổng quan (`/dashboard`), Việc hôm nay (`/today`), Điều phối lịch (`/schedule`), Hồ sơ bệnh nhân Patient 360 (`/patients`).
- **Danh mục & Nguồn lực:** Dịch vụ & phác đồ (`/services`), Bác sĩ & phòng (`/resources`), Studio ảnh trước/sau (`/studio`).
- **Thu ngân & Đơn thuốc:** Thu ngân (`/cashier`), Tách đơn & in phiếu A5 (`/orders/:id`, `/orders/:id/print`).
- **Tài chính PB02 (`/api/v1/finance/*`):** Tổng quan tài chính theo vai trò (`/finance`), Tiền thủ thuật & duyệt/hủy (`/finance/entries`), Chính sách tỷ lệ (`/finance/rates`), Phiếu thu & thông báo (`/finance/payments`), Chốt kỳ 12 tháng (`/finance/periods`), Xuất CSV (`/finance/export`). Tiền tính theo đơn vị VND nguyên, tỷ lệ theo basis points (`bp`), khóa cứng kỳ đã chốt và chống thu trùng.
- **Cập nhật trực tiếp (SSE) & Phân công:**
  - `GET /api/v1/events`: luồng Server-Sent Events phát `{type, id}` (`tasks.changed`, `appointments.changed`, ...) không mang PII; giới hạn luồng theo người dùng và tự động chuyển sang làm mới định kỳ khi Redis gián đoạn.
  - `GET /api/v1/staff/assignable`: trả về danh sách nhân viên đang hoạt động có vai trò phù hợp để phân công; máy chủ luôn kiểm tra lại quyền và trạng thái khi lưu.

## Bất biến cầu nối Agent ↔ CRM (L1–L5) và quy tắc vận hành

Mọi thay đổi trong `backend/rust` và hạ tầng phải tuân thủ 5 bất biến cầu nối (chi tiết tại [../.claude/rules/agent-crm-boundary.md](../.claude/rules/agent-crm-boundary.md) và [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md)):

- **L1 — Cách ly CSDL `pema`:** Không agent nào đọc/ghi trực tiếp DB `pema`. `PUBLIC` bị thu hồi `CONNECT`, chỉ role `be_app` được phép kết nối; không cài `dblink`/`postgres_fdw`, không tạo role/schema/view riêng cho agent.
- **L2 — Một cổng duy nhất `/api/v1/agent-gateway`:** Giới hạn 8 route, xác thực bằng JWT Ed25519 sống ngắn từ `crm-signer` với đúng quyền `agent.*` của từng route. CRM chỉ giữ khóa công khai `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` (**để trống → trả 404 mặc định**). Không vai trò nhân viên nào có quyền `agent.*`; API không bao giờ chấp nhận token `aud = pema-agent` làm phiên đăng nhập.
- **L3 — Sự kiện ra ngoài có kiểm soát:** CRM ký bằng khóa riêng (`aud = pema-agent-events`) và chỉ gửi tới `PEMA_AGENT_EVENTS_URL` (**để trống → không ghi sự kiện, không chạy worker**). Payload không chứa tên, số điện thoại, bác sĩ hay ghi chú lâm sàng.
- **L4 — Dữ liệu thuộc CRM:** `clinic.patient_channel` và `clinic.agent_event` là dữ liệu CRM, giữ nguyên dù cầu nối đang tắt.
- **L5 — Kiểm soát mở rộng cổng:** Mọi bổ sung route, quyền, loại sự kiện hoặc trường dữ liệu cho agent phải được duyệt bằng văn bản theo hợp đồng [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md).

Quy tắc vận hành chung:

- Thời gian trên dây dùng ISO 8601 có múi giờ `+07:00`; giao diện và thông báo lỗi dùng tiếng Việt.
- Không commit `.env`, khóa bí mật, token hay dữ liệu cá nhân thật; không ghi PII vào log.
- Mọi cổng dịch vụ mặc định chỉ lắng nghe `127.0.0.1` (`PEMA_*_BIND`), chỉ công khai qua Caddy khi bật profile `proxy`.

## Tài liệu tham khảo

| Tài liệu | Nội dung |
|---|---|
| [infra/README.md](infra/README.md) | Chi tiết Docker Compose, single-tenant, Caddy proxy, role DB, sao lưu & khôi phục |
| [infra/ubuntu/HUONG-DAN-UBUNTU.md](infra/ubuntu/HUONG-DAN-UBUNTU.md) | Hướng dẫn vận hành trên Ubuntu và backup định kỳ |
| [frontend/README.md](frontend/README.md) | Kiến trúc frontend TanStack Start + Bun, mock server, same-origin proxy |
| [../.claude/rules/agent-crm-boundary.md](../.claude/rules/agent-crm-boundary.md) | Luật bất biến L1–L5 giữa CRM và Agent |
| [docs/PLAN-crm-plugin.md](docs/PLAN-crm-plugin.md) | Hợp đồng cầu nối `/api/v1/agent-gateway` và sự kiện ra ngoài |
| [docs/PLAN-db-baseline.md](docs/PLAN-db-baseline.md) | Baseline CSDL CRM `pema` (`ctx`, `clinic`) |
| [docs/SECURITY-REVIEW-AI01.md](docs/SECURITY-REVIEW-AI01.md) | Rà soát bảo mật và phân quyền |
| [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) | Thông báo giấy phép bên thứ ba |
