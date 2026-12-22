# Ranh giới của agent — luật bất biến

Áp cho mọi thay đổi trong repo này (`backend/rust`, `backend/apps/agent`, `connectors/`, `infra/`), kể cả do subagent làm. Agent nói chuyện
với người ngoài (Zalo, chat web) nên **coi như có ngày bị jailbreak**: khi đó nó chỉ được phá trong vùng của nó, và chỉ cho
người đang chat với nó.

CNB Agent là sản phẩm trợ lý AI độc lập, không gắn với hệ thống CRM ngoài (các plugin `crm`, `sso` và dịch vụ
`crm-signer` cũ đã bỏ hẳn). Số luật giữ nguyên như trước để các ghi chú trong code còn khớp; L2 và L3 không còn áp dụng.

- **L1. Agent chỉ có database của nó.** Agent dùng database riêng `cnb_agent`; role `agent_rt_app` không có CONNECT vào
  database nào khác và không có USAGE trên schema nào ngoài `agent_rt`, `public`. Không cài `dblink`, `postgres_fdw`.
- **L2, L3.** (Không còn áp dụng.) Tiến trình agent không giữ khóa, mật khẩu hay tài khoản của hệ thống nào khác.
- **L4. Dữ liệu vào agent theo một đường:** tài liệu quản trị viên đã duyệt trong kho tri thức. Người đang chat là kênh và ID
  của cuộc chat do mã gắn, model không chọn được. Nhân sự của một lượt do code chọn theo kênh; model không chọn được.
  Kênh `http-<tên>` do cổng HTTP đặt theo yêu cầu của quản trị viên đã đăng nhập, không do model.
  Không tool nào tra người khác.
- **L5. Muốn mở đường mới thì chủ hệ thống quyết**, bằng văn bản trong kế hoạch riêng; đường mới phải hẹp và có giới hạn.
  Nối agent với một hệ thống ngoài (CRM, lịch, thanh toán…), mở thêm endpoint, quyền hay trường dữ liệu cho agent là đổi kế
  hoạch. Không tự thêm vì "tiện".
- **L6. Tool ra internet chỉ là tool của lõi và chỉ đi qua `netguard`** (`core-llm-tools::netguard` trong `backend/rust/crates/core-llm-tools`): chỉ
  http/https, chỉ nối tới địa chỉ công khai đã kiểm (không máy chủ này, không mạng riêng của stack, không `169.254.169.254`),
  mỗi lần chuyển hướng kiểm lại. Plugin không tự gọi ra internet cho model. Hạ tầng như gọi model, embedding không phải
  tool nên không thuộc luật này. Container agent chỉ đọc (`read_only`, `cap_drop: [ALL]`, `no-new-privileges`), chỉ ghi
  `/data` và `/tmp`. Client HTTP của agent (model, embedding, TypeSafe) và của connector Zalo (Zalo Bot, cầu nối) ra
  internet qua proxy `egress`, giai đoạn 1 chỉ ghi log mọi đích.
  **Chưa làm (giai đoạn 2):** agent chỉ ở mạng nội bộ, `web_*` và connector cũng qua proxy, chỉ cho đích trong danh sách
  chủ duyệt.
- **L7. Danh sách plugin của profile `rag` và danh sách công cụ của từng nhân sự là danh sách chủ đã duyệt.** Plugin:
  `web`, `knowledge`, `jev`, `skills`, `conversations`, `follow_up`, `connectors`, `le_tan`, `zalo_tools`, `dieu_hanh`.
  Công cụ theo nhân sự: Lễ tân
  `get_datetime`, `memory`, `web_search`, `web_fetch`, `kb_search`, `kb_read`, `scenario_search`, `skill_list`, `skill_view`,
  `skill_search`; Chăm sóc `get_datetime`, `kb_search`, `kb_read`, `case_done`, `case_wait_until` (chủ duyệt ngày
  21/12/2026); Điều hành 16 công cụ: `get_datetime`, `memory`, `web_search`, `web_fetch`, `kb_search`, `kb_read`,
  `scenario_search`, `skill_list`, `skill_view`, `skill_search`, `zalo_list_groups`, `zalo_get_group_messages`,
  `zalo_send_group_message`, `zalo_list_capabilities`, `zalo_call_api`, `zalo_recent_events` (chủ duyệt ngày
  22/12/2026). Điều hành chỉ phục vụ kênh nội bộ `http-ops` của bảng điều khiển, chỉ quản trị viên đã đăng nhập mở được.
  Khách trên `zalo*` và các kênh `qc-*`, `http`, `cli` vẫn ra Lễ tân. Hồ sơ `rag` đặt `[agent] require_roles = true`: thiếu nhân sự thì agent không khởi động. Thêm nhân sự,
  thêm công cụ cho một nhân sự, ghi đè `[plugins.<nhân sự>.role]`, thêm tiến trình con hay biến môi trường cho agent là
  đổi kế hoạch, chủ duyệt. Không bao giờ có tool đọc file, chạy lệnh hay chạy mã trong tiến trình agent.
  **Chủ quyết ngày 21/12/2026:**
  (1) 11 tool Zalo tách thành plugin `zalo_tools`; profile `rag` không bật plugin này. *(Vế "profile `rag` không bật"
  và số 11 tool đã thay ngày 22/12/2026, xem (b).)*
  (2) Việc Zalo nội bộ (nhân sự Điều hành) đi ngoài Pema, qua CLI `cnb-zalo`. *(Đã thay ngày 22/12/2026, xem (a).)*
  (3) Theo L5, mở hai đường gọi thẳng trong Kết nối nhanh: tra danh mục hàm và gọi hàm theo tên. Khóa mặc định chỉ đọc;
  quyền sửa và quyền gửi bật riêng cho từng khóa.
  (4) Lễ tân giữ `web_search`, `web_fetch` và `memory` (ghi chú chung và ghi chú riêng từng khách); chỉ bỏ quyền viết
  kỹ năng.
  **Chủ quyết ngày 22/12/2026:**
  (a) Điều hành là nhân sự thứ ba, nằm trong Pema, plugin `dieu_hanh`. Thay quyết định (2) ngày 21/12. Cửa CLI
  `cnb-zalo` vẫn giữ, chạy song song.
  (b) Hồ sơ `rag` bật `zalo_tools`. Plugin này chỉ còn 6 công cụ: `zalo_list_groups`, `zalo_get_group_messages`,
  `zalo_send_group_message`, `zalo_list_capabilities`, `zalo_call_api`, `zalo_recent_events`; chỉ cấp cho Điều hành.
  Bỏ 5 tool lớn cũ; thao tác của chúng gọi qua `zalo_call_api`. Thay vế "profile `rag` không bật" của quyết định (1)
  ngày 21/12.
  (c) Bộ chặn công cụ theo kênh do `zalo_tools` đăng ký; `connectors` chỉ làm kênh.
  **Kênh chat ngoài (Zalo…) là connector, dịch vụ riêng ngoài agent** (`connectors/<tên>`, giao thức
  `docs/CONNECTOR-PROTOCOL.md`): plugin `connectors` của agent chỉ làm kênh, không biết nền tảng nào; tool Zalo nằm ở
  plugin `zalo_tools` (6 công cụ, chỉ Điều hành dùng); connector không có DB agent, chỉ có khóa riêng của nó do
  trang Connectors cấp (thu hồi được). Trang quản trị của connector chỉ mở cho đăng nhập dashboard của agent, do agent kiểm. Thêm connector mới là cấp khóa mới, không phải thêm tool; kênh của nó chịu L4
  như mọi kênh.

**Không có test tự động cho các luật này.** Chủ quyết (2026-10-23) bỏ hết unit test. Các luật **vẫn bắt buộc**; không còn
gì tự báo đỏ khi vi phạm, nên khi đụng tới plugin, tool, route, biến môi trường, role DB hay quyền thì tự đối chiếu với
L1–L7 trước khi làm xong.
