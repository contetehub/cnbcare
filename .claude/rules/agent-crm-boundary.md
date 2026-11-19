# Cổng cho agent bên ngoài — luật bất biến (phía CRM)

Nhánh này là CRM không có agent. Agent là sản phẩm riêng (nhánh `split/agent`, tách từ tag `split-base` ngày 2026-11-18).
CRM vẫn giữ **cầu nối** để sau này nối lại được, nhưng **tắt** cho tới khi chủ đặt biến môi trường. Áp cho mọi thay đổi
trong `pema-agent/backend/apps/api` (và bản Rust thay nó), kể cả do subagent làm. Agent nói chuyện với người ngoài nên
**coi như có ngày bị jailbreak**: CRM không bao giờ tin nó hơn mức cổng cho phép.

- **L1. Không agent nào đọc ghi được DB `pema`.** `bootstrap-roles.sh` thu CONNECT của PUBLIC, chỉ `be_app` vào được.
  Không cài `dblink`, `postgres_fdw`; không tạo role, schema, view hay hàm SQL riêng cho agent.
- **L2. Cổng `/api/v1/agent-gateway` là đường duy nhất agent vào CRM.** Chỉ 8 route; chỉ nhận JWT Ed25519 sống ngắn của
  `crm-signer` (bên agent), mỗi token đúng một quyền `agent.*` của route đó. CRM chỉ giữ khóa công khai
  (`PEMA_AGENT_GATEWAY_PUBLIC_KEYS`; **không đặt thì cổng trả 404**, đó là trạng thái mặc định). Sáu quyền `agent.*` không
  vai trò nhân viên nào có. API không bao giờ nhận token `aud = pema-agent` làm phiên.
- **L3. Sự kiện ra ngoài:** CRM ký bằng khóa riêng của mình (`aud = pema-agent-events`) và chỉ gửi tới
  `PEMA_AGENT_EVENTS_URL` (**không đặt thì không ghi sự kiện, không chạy worker**). Sự kiện chỉ mang mã lịch, kênh, ID trên
  kênh, giờ, thời lượng, trạng thái, phiên bản, đồng ý nhận nhắc, ai đổi và lúc đổi; không tên, số điện thoại, bác sĩ
  hay ghi chú.
- **L4. `clinic.patient_channel` và `clinic.agent_event` là dữ liệu CRM**, giữ nguyên dù cầu nối tắt.
- **L5. Mở rộng cổng là việc của chủ:** thêm route, quyền, loại sự kiện hay trường dữ liệu cho agent phải có kế hoạch được
  chủ duyệt bằng văn bản. Hợp đồng hiện có: `pema-agent/docs/PLAN-crm-plugin.md`.
- **Viết lại API sang Rust** phải giữ đúng L1–L4: 8 route, quyền, `aud`, 404 khi chưa có khóa, không sự kiện khi chưa có
  địa chỉ.

Không có test tự động cho các luật này: khi đụng tới cổng, sự kiện, quyền hay role DB thì tự đối chiếu trước khi báo xong.
