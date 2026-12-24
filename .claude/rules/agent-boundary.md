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
  Ngoại lệ hẹp là giao việc: nhân sự có khai danh sách cấp dưới (`role.delegates`) được nêu tên một cấp dưới trong danh
  sách đó; code kiểm lại ngay trước khi chạy và tự gắn kênh của lượt con. Kênh của lượt con (`ops-_lead`, `http-_lead`) là
  dữ liệu khai sẵn, không mở được từ cổng hay connector.
  Kênh connector đăng ký với `require_role = true` (Zalo quét QR, Zalo OA) chỉ hoạt động khi quản trị viên đã gán vai trên bảng
  điều khiển; chưa gán, hoặc vai không còn bật, thì mã của plugin `connectors` bỏ tin trước khi tới model. Vai Điều hành
  chỉ mở cho tin nhắn riêng từ người trong danh sách của kênh; người khác không được trả lời. Model và connector không
  đặt được vai.
  Kênh `http-<tên>` do cổng HTTP đặt theo yêu cầu của quản trị viên đã đăng nhập, không do model.
  Cổng chỉ nhận kênh phụ `http-<tên>` (trường `sub_channel`) khi có nhân sự khai đúng tên kênh đó (so bằng, không so
  tiền tố); kênh không nhân sự nào khai thì trả 404. Cổng kiểm theo thứ tự: dạng (400), quyền (403), rồi mới tới kênh (404).
  Không tool nào tra người khác.
  Tin nhắn riêng (không phải nhóm) tới một kênh connector, từ mã người dùng nằm trong danh sách chủ của kênh đó, được mã
  của plugin `connectors` đưa sang kênh `ops-<kênh gốc>` và do Điều hành phục vụ. Danh sách chủ chỉ đặt trên bảng điều
  khiển, mặc định trống (tắt). Model và connector không chọn được kênh `ops-*`; không connector nào được mang tên `ops`
  hay tên bắt đầu bằng `ops-`.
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
  `web`, `knowledge`, `jev`, `skills`, `conversations`, `follow_up`, `connectors`, `le_tan`, `zalo_tools`, `dieu_hanh`,
  `delegation`, `truong_nhom` (hai plugin cuối chưa được chủ duyệt chi tiết: xem ngày 24/12/2026).
  Công cụ theo nhân sự: Lễ tân
  `get_datetime`, `memory`, `web_search`, `web_fetch`, `kb_search`, `kb_read`, `scenario_search`, `skill_list`, `skill_view`,
  `skill_search`; Chăm sóc `get_datetime`, `kb_search`, `kb_read`, `case_done`, `case_wait_until` (chủ duyệt ngày
  21/12/2026); Điều hành 16 công cụ: `get_datetime`, `memory`, `web_search`, `web_fetch`, `kb_search`, `kb_read`,
  `scenario_search`, `skill_list`, `skill_view`, `skill_search`, `zalo_list_groups`, `zalo_get_group_messages`,
  `zalo_send_group_message`, `zalo_list_capabilities`, `zalo_call_api`, `zalo_recent_events` (chủ duyệt ngày
  22/12/2026). Điều hành phục vụ kênh nội bộ `http-ops` của bảng điều khiển (chỉ quản trị viên đã đăng nhập mở được) và
  kênh `ops-*` (chủ nhắn riêng từ Zalo, chủ duyệt ngày 22/12/2026), kể cả `ops-_lead` cho việc Trưởng nhóm giao.
  Trưởng nhóm 11 công cụ: 10 công cụ của Lễ tân và `delegate_task`; phục vụ kênh nội bộ `http-lead` của bảng điều khiển
  (chỉ quản trị viên đã đăng nhập mở được).
  Khách trên Zalo quét QR và Zalo OA ra Lễ tân chỉ khi tài khoản đó được gán vai Lễ tân. Khách trên kênh Zalo Bot
  và các kênh `qc-*`, `http`, `cli` vẫn ra Lễ tân. Chăm sóc bật tắt theo từng kênh connector, mặc định tắt (chủ duyệt
  ngày 22/12/2026).
  Hồ sơ `rag` đặt `[agent] require_roles = true`: thiếu nhân sự thì agent không khởi động. Thêm nhân sự,
  thêm công cụ cho một nhân sự, ghi đè `[plugins.<nhân sự>.role]`, thêm tiến trình con hay biến môi trường cho agent là
  đổi kế hoạch, chủ duyệt. Không bao giờ có tool đọc file, chạy lệnh hay chạy mã trong tiến trình agent.
  **Bản thể theo liên hệ** (plugin `skills`, chủ yêu cầu đưa vào ngày 22/12/2026). Quy tắc, giọng điệu và kỹ năng gắn
  theo 5 bậc phạm vi, từ chung đến riêng: agent, plugin, kênh, nhóm quan hệ, từng liên hệ. Bản thể chỉ có hiệu lực khi
  quản trị viên đã cấu hình liên hệ đó hoặc đã sửa chính sách của nhóm; chưa cấu hình thì không chèn lời nhắc, không
  chặn công cụ, không giữ tin. Kênh nội bộ (`http`, `cli`, `http-*`, `cli-*`, `ops-*`) không áp bản thể. Bản thể chỉ bớt
  công cụ của vai, không bao giờ thêm. Học giọng tự động (`auto_persona`) mặc định tắt ở hồ sơ `rag`.
  Vách ngăn: plugin điền tên công cụ phải bớt vào `PersonaFacetDecision.blocked_tools`, lõi bớt đúng các tên đó khỏi
  lượt; lõi không ghi tên công cụ của plugin nào.
  Câu trả lời bị bản thể giữ lại (quyết định `Hold`) nằm ở danh sách riêng `sk_persona_draft`, tách khỏi nháp của phanh
  gửi tin ở (d). Quản trị viên duyệt thì tin đi qua kênh connector, `check_may_reply` vẫn kiểm vai lúc gửi. Tin chủ động
  của Chăm sóc và kênh nội bộ không bị giữ.
  Chủ quyết ngày 22/12/2026: giữ lệnh cấm tự nhận là AI ở nhóm bạn bè, gia đình (`friend`, `family`). Khối
  `Bản thể giao tiếp đang kích hoạt (Persona Override)` chỉ có khi đã cấu hình; khi đó nó đứng trên phần danh tính trong
  prompt hồ sơ, không đứng trên quy tắc an toàn, vách ngăn và quyền công cụ.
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
  6 công cụ này khai `Internal`: agent không khởi động nếu nhân sự mặc định hay chủ động được cấp một trong số chúng.
  Bỏ 5 tool lớn cũ; thao tác của chúng gọi qua `zalo_call_api`. Thay vế "profile `rag` không bật" của quyết định (1)
  ngày 21/12.
  (c) Bộ chặn công cụ theo kênh do `zalo_tools` đăng ký; `connectors` chỉ làm kênh.
  (d) Phanh gửi tin. Mọi thao tác Zalo loại `send` đi qua cửa Kết nối nhanh (`/connect/v1/zalo/send`,
  `/connect/v1/zalo/call`) hoặc qua công cụ của agent (`zalo_send_group_message`, `zalo_call_api`) phải qua
  `SendGuard` (`plugins-auth-conn::send_guard`): trần theo người nhận mỗi ngày (mặc định 5 tin tới một người, 20 tin
  tới một nhóm, không rõ loại thì tính là người; đếm chung mọi nguồn theo cặp tài khoản Zalo và người nhận, ngày theo
  giờ Việt Nam), vượt trần thì từ chối; mỗi lần gửi ghi một dòng sổ gửi, giữ 30 ngày. Sổ không lưu nội dung tin.
  Công cụ của agent không tự gửi: tạo nháp, chủ duyệt trên bảng điều khiển hoặc bằng câu lệnh trong cuộc chat `ops-*`
  (xem (e)) mới gửi (công tắc `agent_requires_approval`,
  mặc định bật). Việc duyệt do mã xử lý, model không tự duyệt được. Nháp hết hạn sau 24 giờ; nội dung nháp bị xóa khi
  nháp đã xử lý. Cửa Kết nối nhanh không tạo nháp, chỉ chịu trần và sổ. Không lấy được `SendGuard` thì từ chối gửi
  (giữ quyền hẹp nhất), không gửi bỏ qua phanh. Ngoài phạm vi: câu trả lời của Lễ tân cho khách trên kênh Zalo và tin
  của Chăm sóc (có trần riêng). Không thêm bảng: dữ liệu nằm trong kho ghi của plugin `web`, khóa tiền tố `sg:`.
  Ba thao tác tín hiệu `sendTypingEvent`, `sendSeenEvent`, `sendDeliveredEvent` được miễn phanh (không nháp, không
  trần, không sổ).
  (e) Chủ duyệt nháp ngay trên Zalo bằng tin `duyệt <mã>` hoặc `hủy <mã>` trong cuộc chat `ops-*`. Mã của plugin
  `connectors` nhận câu lệnh trước khi tới model, chỉ cho nháp do chính kênh đó tạo, và đi cùng đường với nút Gửi (vẫn
  qua trần, sổ, tạm dừng toàn cục). Thông báo nháp và câu trả lời câu lệnh do mã soạn, gửi lại đúng cuộc chat đó, không
  tính vào trần. Trên kênh `ops-*`, `zalo_call_api` chỉ chạy thao tác đọc và gửi; thao tác sửa bị từ chối, chỉ làm được
  trên bảng điều khiển.
  **Ngày 24/12/2026: chủ yêu cầu có leader. Các chi tiết dưới đây là phương án mặc định, chờ chủ xem.**
  (a) Trưởng nhóm là nhân sự thứ tư, plugin `truong_nhom`; công cụ `delegate_task` ở plugin `delegation`, khai `Internal`.
  (b) Trưởng nhóm chỉ giao cho Điều hành (kênh `ops-_lead`) và Lễ tân (kênh `http-_lead`). Chưa giao được cho Chăm sóc.
  (c) Người nhận việc chạy với đúng công cụ và lời dặn của mình, không giao tiếp cho ai. Mỗi lượt giao tối đa 3 việc, mỗi
  việc tối đa 90 giây, tính vào trần token chung.
  (d) Điều hành nhận việc có quyền như kênh `ops-*`: chỉ đọc và gửi, thao tác sửa bị từ chối, tin gửi qua `SendGuard`. Nháp
  từ `ops-_lead` chỉ duyệt được trên bảng điều khiển.
  (e) Không giao việc được từ nhóm chat, tin chủ động hay lượt của ca.
  **Kênh chat ngoài (Zalo…) là connector, dịch vụ riêng ngoài agent** (`connectors/<tên>`, giao thức
  `docs/CONNECTOR-PROTOCOL.md`): plugin `connectors` của agent chỉ làm kênh, không biết nền tảng nào; tool Zalo nằm ở
  plugin `zalo_tools` (6 công cụ, chỉ Điều hành dùng); connector không có DB agent, chỉ có khóa riêng của nó do
  trang Connectors cấp (thu hồi được). Trang quản trị của connector chỉ mở cho đăng nhập dashboard của agent, do agent kiểm. Thêm connector mới là cấp khóa mới, không phải thêm tool; kênh của nó chịu L4
  như mọi kênh.

**Không có test tự động cho các luật này.** Chủ quyết (2026-10-23) bỏ hết unit test. Các luật **vẫn bắt buộc**; không còn
gì tự báo đỏ khi vi phạm, nên khi đụng tới plugin, tool, route, biến môi trường, role DB hay quyền thì tự đối chiếu với
L1–L7 trước khi làm xong.
