# Lõi Agent Harness Thuần Khiết 100% (`agent-harness-core`)

Tài liệu này mô tả kiến trúc, cách nhúng SDK Rust, ma trận biên dịch Cargo Features và quy trình đóng gói Docker thuần Rust cho Lõi Agent Harness. Lõi được thiết kế hoàn toàn độc lập với giao diện trình duyệt và mọi kênh nhắn tin cụ thể, sẵn sàng nhúng làm thư viện hoặc chạy độc lập dưới dạng dịch vụ HTTP/SSE.

---

## 1. Kiến trúc 8 tầng của Lõi Agent Harness thuần khiết 100%

Lõi được phân tầng chặt chẽ từ dưới lên trên; tầng dưới không phụ thuộc tầng trên và không chứa bất kỳ mã nguồn giao diện trình duyệt hay kênh trò chuyện cụ thể nào:

| Tầng | Crate | Alias trong SDK | Trách nhiệm chính |
| --- | --- | --- | --- |
| 1 | `secret-cipher` | `secret_cipher` | Mã hóa/giải mã bí mật bằng AES-256-GCM và che ký tự khi hiển thị. |
| 2 | `agent-proto` | `proto` | Hợp đồng miền dùng chung, mô hình `Message`/`Block` và các async port trait tách rời lõi khỏi plugin. |
| 3 | `core-context` | `context` | Lắp ráp prompt, đăng ký section, nén ngữ cảnh, bộ quét an toàn/che bí mật tuyến tính và bộ nhớ xuyên phiên. |
| 4 | `core-llm-tools` | `llm_tools` | Client LLM dạng streaming (OpenAI-compatible, Anthropic, Echo/Scripted/Replay), đường ống pre/post hook và kho đăng ký/thực thi tool có bảo vệ SSRF (`NetguardFetcher`). |
| 5 | `core-loop` | `turn_loop` | Động cơ vòng lặp lượt đa bước (`TurnRunner`), bộ duyệt đồ thị lượt, chống lặp vô hạn (`LoopGuard`), sửa lịch sử, chính sách thử lại (`RetryPolicy`) và luật xử lý case thuần túy. |
| 6 | `runtime-store` | `store` | Kho lưu trữ PostgreSQL schema `agent_rt`, khởi tạo role/schema (`bootstrap_role`, `apply_baseline_schema`), nạp hồ sơ profile, lưu cấu hình và bộ định tuyến model động (`DynamicModelRouter`). |
| 7 | `runtime-dispatch` | `dispatch` | Trung tâm kênh (`ChannelHub`), bộ điều phối tin nhắn (`Dispatcher`), dịch vụ gửi chủ động (`ProactiveService`), luồng SSE trực tiếp (`LiveAgent`, `build_chat_sse_stream`) và truy vấn hoạt động gần đây. |
| 8 | `runtime-cases-plugins` | `plugins` | Động cơ quản lý case (`CaseEngine`), manifest & trình cài đặt plugin (`PluginInstaller`), máy chủ plugin động (`builtin`, `declarative`, `exec`) và quản lý vòng đời plugin (`PluginManager`). |

---

## 2. Nhúng làm thư viện SDK Rust

Crate facade `agent-harness-core` xuất lại toàn bộ 8 tầng lõi dưới các module alias rõ ràng cùng `prelude` đã lọc sạch xung đột tên.

### Khai báo trong `Cargo.toml`

```toml
[dependencies]
agent-harness-core = { path = "crates/agent-harness-core" }
tokio = { version = "1", features = ["full"] }
anyhow = "1"
```

### Ví dụ sử dụng `agent_harness_core::prelude::*`

```rust
use std::sync::Arc;
use agent_harness_core::prelude::*;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Tầng 3: bộ nhớ nội bộ và ngữ cảnh prompt
    let memory_backend = Arc::new(InMemoryMemoryBackend::new());
    let _memory = MemoryService::new(memory_backend);
    let _prompt_builder = PromptBuilder::new(SectionRegistry::new());

    // Tầng 4: client LLM (có thể đổi sang OpenAICompatModel hoặc AnthropicModel) và kho tool
    let model = Arc::new(EchoModel::default());
    let tools = Arc::new(ToolRegistry::new());
    let hooks = Arc::new(HookPipeline::new(HookSet::default()));
    let _executor = ToolExecutor::new(tools, hooks);

    // Tầng 5: chính sách chống lặp và thử lại cho vòng lặp lượt
    let _loop_guard = LoopGuard::new(LoopGuardPolicy::default());
    let _retry = RetryPolicy::default();

    // Có thể gọi trực tiếp các tầng cụ thể qua module alias khi cần:
    // agent_harness_core::secret_cipher, ::proto, ::context, ::llm_tools,
    // ::turn_loop, ::store, ::dispatch, ::plugins
    let _ = model;
    Ok(())
}
```

---

## 3. Ma trận Cargo Features của `agent-server`

Binary `agent` (trong crate `agent-server`) hỗ trợ biên dịch linh hoạt theo 3 cấu hình chính:

| Chế độ | Cờ biên dịch Cargo | Phạm vi tính năng |
| --- | --- | --- |
| Lõi thuần khiết 100% | `--no-default-features` | Chỉ gồm 8 tầng lõi, cổng HTTP/SSE và CLI quản trị cơ bản. Không kèm plugin mở rộng, không kèm giao diện trình duyệt hay kênh trò chuyện. |
| Headless mở rộng | `--no-default-features --features "plugin-skills,plugin-knowledge,connectors"` | Bổ sung plugin kỹ năng, kho tri thức và giao thức kết nối chuẩn cho dịch vụ ngoài; vẫn hoàn toàn headless, không kèm giao diện trình duyệt. |
| Đầy đủ (mặc định) | *(không cần cờ, mặc định `full`)* | Bật toàn bộ tập plugin tích hợp sẵn của `agent-server`. |

### Chạy cổng HTTP/SSE với xác thực Bearer Token

Lưu ý: mỗi token phải có tối thiểu **32 ký tự** và `admin-token` phải khác `token` (có thể truyền qua cờ CLI hoặc biến môi trường `AGENT_TOKEN`, `AGENT_ADMIN_TOKEN`):

```bash
export AGENT_DATABASE_URL="postgresql://agent_rt_app:<MAT_KHAU_APP>@127.0.0.1:15443/agent_core"

agent serve \
  --profile /app/agents/core \
  --home /data \
  --host 127.0.0.1 \
  --port 8088 \
  --token "<CHAT_TOKEN_TOI_THIEU_32_KY_TU>" \
  --admin-token "<ADMIN_TOKEN_TOI_THIEU_32_KY_TU>"
```

### Cấu hình model bằng CLI `agent model set`

```bash
export OPENAI_API_KEY="<API_KEY_CUA_BAN>"

agent model set \
  --profile /app/agents/core \
  --home /data \
  --provider openai \
  --model gpt-4o-mini \
  --api-key-env OPENAI_API_KEY
```

### Gọi API hội thoại `POST /v1/chat`

```bash
curl -sS -X POST "http://127.0.0.1:8088/v1/chat" \
  -H "Authorization: Bearer <CHAT_TOKEN_TOI_THIEU_32_KY_TU>" \
  -H "Content-Type: application/json" \
  -d '{
    "message_id": "msg-001",
    "user_id": "user-001",
    "conversation_id": "conv-001",
    "text": "Xin chào, hãy giới thiệu ngắn gọn về các khả năng hiện có."
  }'
```

### Gọi API hội thoại luồng `POST /v1/chat/stream` (SSE)

```bash
curl -N -sS -X POST "http://127.0.0.1:8088/v1/chat/stream" \
  -H "Authorization: Bearer <CHAT_TOKEN_TOI_THIEU_32_KY_TU>" \
  -H "Content-Type: application/json" \
  -H "Accept: text/event-stream" \
  -d '{
    "message_id": "msg-002",
    "user_id": "user-001",
    "conversation_id": "conv-001",
    "text": "Tóm tắt quy trình xử lý một lượt hội thoại trong 3 gạch đầu dòng."
  }'
```

---

## 4. Đóng gói Docker thuần Rust

Ảnh Docker lõi (`infra/docker/agent-core.Dockerfile`) hoàn toàn thuần Rust, không chứa frontend/UI hay runtime JavaScript, chỉ gồm hai stage: biên dịch nhị phân `agent` từ `rust:1-bookworm` và đóng gói chạy non-root trên `debian:bookworm-slim`.

### Build ảnh Docker độc lập

Mặc định build ở chế độ lõi thuần khiết 100% (`--no-default-features`):

```bash
docker build \
  -f infra/docker/agent-core.Dockerfile \
  -t agent-harness-core:local \
  .
```

Biên dịch chế độ headless mở rộng bằng `--build-arg CARGO_FEATURES`:

```bash
docker build \
  -f infra/docker/agent-core.Dockerfile \
  --build-arg CARGO_FEATURES='--no-default-features --features plugin-skills,plugin-knowledge,connectors' \
  -t agent-harness-core:headless \
  .
```

### Khởi chạy cụm dịch vụ lõi với Docker Compose

Tệp `infra/docker-compose.core.yml` khai báo dự án độc lập `agent-harness-core` gồm đúng 3 dịch vụ: `postgres` (pgvector), `agent-migrate` (khởi tạo role & schema `agent_rt`) và `agent-core` (cổng HTTP/SSE mặc định ở `127.0.0.1:18090`).

```bash
docker compose -f infra/docker-compose.core.yml up -d --build
```

Khi triển khai môi trường thực tế, cần thiết lập các biến môi trường sau trước khi khởi chạy để thay thế giá trị mặc định cục bộ:

- `AGENT_CORE_PG_PASSWORD`: mật khẩu quản trị PostgreSQL.
- `AGENT_RT_APP_PASSWORD`: mật khẩu role ứng dụng `agent_rt_app`.
- `AGENT_TOKEN` và `AGENT_ADMIN_TOKEN`: hai Bearer token khác nhau, mỗi chuỗi tối thiểu 32 ký tự.
- `AGENT_CORE_CARGO_FEATURES` *(tùy chọn)*: mặc định `--no-default-features`.
