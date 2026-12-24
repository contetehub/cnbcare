# CNB Agent

**CNB Agent** là trợ lý AI thông minh đa năng và điều phối công việc, tích hợp kho tri thức riêng (agentic RAG),
tìm kiếm web, bộ nhớ dài hạn và kỹ năng tự học, hoạt động trên bảng điều khiển Web cũng như các kênh chat kết nối
(Zalo cá nhân, Zalo Bot và nhóm Zalo). Gồm: lõi harness Rust, các plugin, động cơ ca cho tin chủ động và giao diện quản trị Web.

## Chạy

Cần Docker. Từ thư mục gốc của repo, với giá trị demo (cổng chỉ mở ở 127.0.0.1):

    docker compose up --build

Mở http://localhost:3010. Lần đăng nhập đầu tiên tạo tài khoản quản trị của agent. Khóa API của model đặt trên dashboard.

Cài thật (file `infra/.env` với mật khẩu ngẫu nhiên, Caddy, sao lưu): [infra/README.md](infra/README.md).

## Phát triển

Cần Rust (`cargo`) và `bun`.

    make setup                        # tải phụ thuộc Rust và cài gói frontend
    cd frontend && bun run dev:mock   # dashboard với backend giả, không cần dịch vụ nào
    cd frontend && bun run build      # mức kiểm bắt buộc của frontend
    cd backend/rust && cargo run --bin agent -- serve --profile ../apps/agent/agents/rag --home ~/.cnb-agent

Không có `make` (Windows thuần) thì chạy tay các lệnh trong từng công thức của `Makefile`.

## Thư mục

| Đường dẫn | Nội dung |
|---|---|
| `backend/rust` | lõi harness Rust, động cơ ca, các crate plugin và máy chủ `agent-server` |
| `backend/apps/agent` | hồ sơ agent (`agents/rag`, `agents/dev`) và manifest/giao diện plugin trong `plugins/` |
| `backend/apps/agent/plugins` | `web` (đăng nhập, dashboard), `knowledge` (kho tri thức, tìm kiếm), `jev` (chấm bằng chứng), `skills`, `conversations`, `follow_up`, `connectors`, `le_tan`, `zalo_tools`, `dieu_hanh`, `delegation`, `truong_nhom` |
| `connectors/zalo` | connector Zalo (Rust `rust/`, Bun bridge `bridge/`, giao diện `ui/`), nói chuyện với agent qua giao thức có ký ([docs/CONNECTOR-PROTOCOL.md](docs/CONNECTOR-PROTOCOL.md)) |
| `frontend` | dashboard (TanStack Start, bun) và backend giả để phát triển |
| `infra` | compose, Caddy, sao lưu và khôi phục |
| `docs` | kế hoạch và thiết kế |

## Luật làm việc

[AGENT.md](AGENT.md), [luật harness H1–H11](.claude/rules/agent-harness.md), [luật ranh giới L1–L7](.claude/rules/agent-boundary.md).
Test chỉ có e2e qua UI (`frontend/e2e`); mức kiểm là `bun run build` chạy được và backend khởi động được.

## Tài liệu và giấy phép

Các tài liệu thiết kế và ghi chú kỹ thuật nằm trong `docs/`. Thông tin giấy phép mã nguồn bên thứ ba xem tại
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
