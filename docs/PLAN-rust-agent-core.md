# Kế hoạch: viết lại toàn bộ lõi & dịch vụ Agent bằng Rust thuần

Trạng thái: **Đã chốt ("go" 2026-12-15): đi thẳng Rust thuần 100% (bỏ hẳn Python, giữ nạp plugin động tại `/data/installed`), chia nhỏ 8 cụm crate chạy song song trên đội chuyên gia Gemini 4 Neon (High), bỏ toàn bộ unit test — chỉ kiểm 1–2 lượt End-to-End cuối.**

Nhánh: `feat/rust-agent-core` (tách từ nhánh nền @ `5c81e17b`).
Luật áp bắt buộc: H1–H11 ([`.claude/rules/agent-harness.md`](../.claude/rules/agent-harness.md)), L1–L7 ([`.claude/rules/agent-boundary.md`](../.claude/rules/agent-boundary.md)).

---

## 1. Quyết định đã chốt từ chủ hệ thống (2026-12-15)

1. **Đi thẳng Pha 1 + Pha 2 (Rust thuần 100%, bỏ hẳn Python):** Viết lại toàn bộ `agent-core`, `secret-cipher`, `agent_app` và 7 plugin (`web`, `connectors`, `follow_up`, `jev`, `skills`, `conversations`, `knowledge`) sang Rust; bỏ Python/`uv` khỏi container `agent`.
2. **Giữ cơ chế nạp plugin động:** Tiếp tục hỗ trợ `/data/installed`, đọc `plugin.toml` / `plugin.yaml`, cài đặt từ thư mục / zip / git HTTPS, chạy SQL migration riêng theo prefix (`agent_plugin_migration`), phục vụ static UI `/ui/<plugin>/...`, và mở rộng hỗ trợ nạp động không cần Python qua:
   - `runtime = "declarative"` (khai báo tool HTTP/prompt/UI/migration thuần trong `plugin.toml`);
   - `runtime = "exec"` (nạp tiến trình con bất kỳ trong thư mục plugin giao tiếp JSON-RPC qua `stdin`/`stdout` cho `register`, `call_tool`, `handle_http`).
3. **Lưu tài liệu kiến trúc lõi Rust:** [`docs/PLAN-rust-agent-core.md`](PLAN-rust-agent-core.md) lưu lại kiến trúc 15 crate của hệ thống **CNB Agent**.
4. **Chia nhỏ tối đa để chạy song song nhanh + chỉ test End-to-End 1–2 lần cuối:** Tách Cargo workspace thành nền dùng chung đóng băng trước (`secret-cipher` + `agent-proto`) và **8 micro-crate độc lập** giao song song cho **8 nhân sự chuyên trách trên model `Gemini 4 Neon` (mức `high`)**; không viết unit test hay mock test ở các crate thành phần — chỉ chạy `cargo check` theo `--target-dir` riêng để tránh khóa file, rồi kiểm chứng thực tế qua 1–2 lần chạy End-to-End sau khi ghép `agent-server`.

---

## 2. Hiện trạng & hợp đồng bất biến

- Môi trường máy: `rustc 1.97.1`, `cargo 1.97.1`, Visual Studio Build Tools sẵn sàng.
- Database `cnb_agent` (schema `agent_rt`, 27 bảng, role `agent_rt_app`) giữ nguyên 100%, không cần đổi dữ liệu hay nhập lại khóa.
- Mã hóa `secret-cipher`: giữ nguyên AES-256-GCM wire format `base64(iv_12B | tag_16B | ciphertext)` với `/data/secret.key` (64 hex).
- Xác thực `web`: giữ nguyên hash `scrypt$<N>$<r>$<p>$<salt_b64>$<digest_b64>` và JWT `HS256` (`iss = "contete-agent"`) trong `agent_plugin_record`.
- Giao thức connector Zalo: giữ nguyên HMAC-SHA256 `X-Connector`, `X-Timestamp`, `X-Signature` ([`docs/CONNECTOR-PROTOCOL.md`](CONNECTOR-PROTOCOL.md)), `egress` proxy (`HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`), và hardening container (`read_only`, `cap_drop: [ALL]`, `no-new-privileges`).
- Giữ nguyên toàn bộ luật H1–H11 & L1–L7: tách lớp crate theo phụ thuộc một chiều (H1), `check_graph` kiểm lúc khởi tạo (H3), `netguard` kiểm DNS + redirect không chạm IP nội bộ/metadata (L6), quét `regex`/`aho-corasick` tuyến tính `O(n)`.

---

## 3. Kiến trúc 15 crate trong `backend/rust/`

```text
backend/rust/
├── Cargo.toml
└── crates/
    ├── secret-cipher/           # [M0 Nền] AES-256-GCM tương thích Python 100%
    ├── agent-proto/             # [M0 Nền] Kiểu dữ liệu & trait đóng băng cho toàn workspace
    ├── core-context/            # [Wave 1] Prompt, Context Compaction, Guards, Graph Rules, Memory
    ├── core-llm-tools/          # [Wave 1] OpenAI/DeepSeek & Anthropic SSE, ToolExecutor, netguard, web, hooks
    ├── core-loop/               # [Wave 1] run_turn, TurnGraphSpec walker, LoopGuard, RetryPolicy, repair, cases rules/tools
    ├── runtime-store/           # [Wave 1] Postgres agent_rt store, bootstrap-role/migrate-plugins, Home, Profile, ModelSettings
    ├── runtime-dispatch/        # [Wave 2] ChannelHub, Dispatcher (debounce zalo- 5s/20s), Proactive, Live/SSE
    ├── runtime-cases-plugins/   # [Wave 2] CaseEngine, PluginInstaller (zip/git), host động (declarative/exec), plugin UI
    ├── plugins-auth-conn/       # [Wave 2] Plugin web (scrypt+JWT+API keys) & connectors (HMAC-SHA256)
    ├── plugins-care-jev/        # [Wave 2] Plugin follow_up & jev (TypeSafe JudgeService)
    ├── plugin-skills/           # [Wave 2] Plugin skills (sk_*, Skill Studio)
    ├── plugins-conv-skills/     # [Wave 2] Plugin conversations (cv_*, scenario search)
    ├── plugin-knowledge/        # [Wave 2] Plugin knowledge (hybrid tsvector+pgvector, embedder, kb_search/read, TurnGraph)
    ├── plugin-knowledge-admin/  # [Wave 2] Plugin knowledge admin (Markdown splitter, ingest, CRUD API)
    └── agent-server/            # [Ghép cuối] Binary `contete-agent` (axum /v1/* + CLI) & pure-Rust agent.Dockerfile
```

---

## 4. Trình tự triển khai & kiểm chứng End-to-End

1. **M0 — Khởi tạo & đóng băng nền (`secret-cipher` + `agent-proto`):** Dựng `backend/rust/Cargo.toml`, hoàn thiện `secret-cipher` và `agent-proto`, tạo sẵn khung `Cargo.toml` + stub biên dịch được cho 9 crate còn lại, chạy `cargo check` pass 0 lỗi.
2. **Tuyển 8 nhân sự `Gemini 4 Neon` (`high`) & chạy song song 8 shard:** Giao mỗi nhân sự 1 micro-crate độc lập; chỉ sửa trong thư mục crate của mình, dùng `--target-dir backend/rust/target/<crate>` riêng, không viết unit test, đảm bảo `cargo check -p <crate>` pass 0 lỗi.
3. **Ghép `crates/agent-server` & đóng gói Docker Rust thuần:** Nối toàn bộ 8 shard vào `axum` gateway (`/v1/*`, `/ui/*`, `/health`, `/ready`), CLI (`serve`, `db bootstrap-role`, `db migrate-plugins`), cập nhật `infra/docker/agent.Dockerfile` sang multi-stage Rust thuần (bỏ Python/`uv`) và gỡ mã Python cũ khi hoàn tất cắt chuyển.
4. **Kiểm chứng End-to-End (1–2 lượt cuối):**
   - `cargo build --release` thành công và `docker compose up -d --build agent` khởi động khỏe trên DB `cnb_agent` hiện hữu (giữ nguyên tài khoản `admin@contete.local`, khóa DeepSeek đã mã hóa, và `connector:zalo`).
   - Kiểm tra 1–2 luồng thật qua dashboard `http://localhost:3010` và tin nhắn bot Zalo `testagentzalo2` (và/hoặc `bun run e2e` qua UI).
