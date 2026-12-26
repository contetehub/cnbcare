# Triết lý agent và harness — luật bất biến

Áp cho mọi thay đổi trong `backend/rust` (các crate nền `agent-proto`, `secret-cipher`, lõi `core-*`, runtime `runtime-*`,
các crate plugin `plugin-*`/`plugins-*`, máy chủ `agent-server`) và `backend/apps/agent` (hồ sơ, manifest/UI plugin),
kể cả do subagent làm. Chủ hệ thống chốt (2026-10-22); kiến trúc Rust thuần: `docs/PLAN-rust-agent-core.md`.
Luật ranh giới của agent (L1–L7) ở `agent-boundary.md` vẫn áp song song.

## Công thức

**Agent = Model + Harness.** **Harness = Context + Tool interfaces + Constraints + Verification + Correction.**
**Agent ↔ Environment** (khách, kho tri thức, đồng hồ). Model là một nút trong đồ thị do harness chạy, không phải bộ não ra lệnh
cho harness. Mọi tính năng (RAG, kỹ năng, chăm sóc lại…) là **plugin**; harness không biết plugin nào tồn tại.

## Luật

- **H1. Ba lớp, phụ thuộc crate một chiều.** Hình & giao ước (`agent-proto`, `core-context`, `core-loop`: thuần Rust +
  `serde`, không DB, không model, không plugin) ← Chạy (`runtime-store`, `runtime-dispatch`, `runtime-cases-plugins`:
  động cơ, store) ← Nội dung (các crate `plugin-*`, `plugins-*` và plugin động tại `/data/installed`: đăng ký ca qua
  registry của runtime, mở hay đánh thức ca qua giao diện ca). Lõi và động cơ không bao giờ phụ thuộc crate plugin,
  không bao giờ có nhánh theo tên plugin cụ thể (`match kind { "..." => ... }`), không đọc bảng của plugin. Plugin
  không bao giờ sửa con trỏ, trạng thái hay bản ghi ca của động cơ, chỉ đi qua giao diện ca của runtime. **Plugin không
  phụ thuộc chéo plugin khác**: hợp đồng dịch vụ nhiều plugin cùng dùng nằm ở crate nền `agent-proto`, không phụ thuộc
  vào `runtime-*` hay plugin cụ thể. Ngoại lệ duy nhất: **plugin nhân sự** (gói đăng ký có `role`) được ghi tên công cụ
  của plugin khác trong `role.tools`, tên nhân sự khác trong `role.delegates` và lời dặn của mình, và tên các plugin đó
  trong `requires` của `plugin.toml`. Đây là phụ thuộc theo tên,
  không phụ thuộc crate. Tên không có công cụ, hoặc plugin trong `requires` chưa bật, thì agent không khởi động. Lõi và
  động cơ chỉ đọc `role` như dữ liệu, không biết tên nhân sự nào. Harness không mang hợp đồng của một tính năng cụ thể,
  không gọi tên plugin nào (kể cả trong cảnh báo).
- **H2. Vòng và đồ thị là dữ liệu.** Trigger, điều kiện dừng, state, cạnh, bộ đếm, trần là dữ liệu khai báo trong
  `CaseSpec`, không viết cứng trong vòng lặp. Chủ sẽ tự làm graph engineering sau: không chốt cứng thứ gì ngăn việc đổi
  điều kiện cạnh (`Edge`) và nút mã (`CodeNode`) thành biểu thức dữ liệu.
- **H3. Mọi vòng phải dừng được.** Cạnh quay lui (kể cả cạnh lỗi) phải mang bộ đếm có trần trong `StopRules.counters`;
  ca có `max_turns`, `max_proactive`, `max_age`; động cơ có `max_nodes_per_pass`. `CaseSpec` sai luật thì không dựng
  được: giữ các kiểm tra trong `check_graph` lúc khởi tạo, không nới.
- **H4. Code quyết cái gì kiểm được bằng dữ liệu; model chỉ làm phần cần ngôn ngữ.** Gửi hay không, lúc nào, cho ai,
  bao nhiêu, đúng giờ ngày nào: code (`CodeNode`, hàm quyết định thuần, kiểm tra chặn). Model (`TurnNode`): viết câu chữ,
  đọc ngữ cảnh cuộc chat mà code không đọc được, và chỉ có quyền **từ chối** (`SKIP`) hoặc điều khiển ca qua tool điều khiển
  (`case_done`, `case_wait_until`) khi đúng lượt của ca. Giờ, ngày, mã, số tiền do code viết vào lời dặn; model không
  được đổi.
- **H5. Kiểm ngay trước khi làm.** Một bước có tác động ra ngoài (nhắn khách) phải có bước kiểm bằng code chạy liền
  trước nó trong cùng lượt quét, kể cả lần thử lại sau lỗi: nút lỗi phải đi theo cạnh lỗi (`on = "error"`) về
  bước kiểm, không thử lại thẳng ở nút gửi. Ca đang đợi được sự kiện đánh thức thì chạy bước kiểm trước.
- **H6. Ràng buộc chung nằm ở harness, plugin hỏi chứ không đếm riêng.** Trần tin mỗi người mỗi ngày tính chung cho
  mọi ca (động cơ đếm, plugin hỏi qua giao diện `room_today`); trần token mỗi phiên và mỗi agent mỗi ngày
  (`TokenBudget`, kiểm trước `run_turn`); công tắc khẩn `cases_enabled`. Không plugin nào tự đếm một trần trùng với trần
  của harness theo cách khác, vì hai cách đếm lệch nhau sẽ làm ca kẹt ở nút gửi.
  Phanh gửi tin `SendGuard` (L7 (d)) không trùng trần của harness vì nó đếm tin Zalo gửi qua Kết nối nhanh và công cụ
  của agent, còn tin của ca (Chăm sóc) và câu trả lời của Lễ tân nằm ngoài phạm vi (chủ duyệt ngày 22/12/2026).
- **H7. Trạng thái bền nằm trong DB, không trong RAM.** Ca, quyết định của tool điều khiển (`agent_case.pending`, theo
  mã lượt `case:<id>:<lượt>`), nhật ký (`agent_case_event`). Khởi động lại hay tiến trình khác vớt lượt thì không mất
  gì, không gửi hai lần (mã tin là khóa chống trùng của hàng đợi).
- **H8. Lượt của ca tách khỏi lượt của khách.** Tin chủ động (ca, nhắc lịch, chăm sóc lại) không bao giờ gộp lượt
  với tin khách; lượt của khách không điều khiển được ca. Động cơ không giữ khóa phiên (lượt giữ).
- **H9. Prompt và cache không đổi khi không cần.** Tool điều khiển chỉ có trong registry khi một plugin đang bật khai
  báo ca. Thêm gì vào prompt hay danh sách tool là đổi vân tay cache: cân nhắc và ghi lý do.
  Mô tả một công cụ không quá `MAX_TOOL_DESCRIPTION_CHARS` (300 ký tự Unicode); vượt thì agent cảnh báo lúc khởi động.
  Mô tả viết cho model và ngắn; hướng dẫn dài để trong kết quả công cụ hoặc lời dặn của nhân sự (chủ duyệt ngày
  22/12/2026).
- **H10. Khái niệm mới ở lõi phải chung.** Chỉ thêm vào lõi (`agent-proto`, `core-loop`) hay động cơ (`runtime-cases-plugins`)
  một khái niệm dùng được cho mọi ca (cạnh lỗi, `room_today`, **nhân sự theo kênh `RoleSpec`**…), không phải một ngoại
  lệ cho một plugin. Một nhu cầu riêng của plugin thì giải ở plugin (nút mã, state, cách đặt khóa ca). Nhân sự chọn theo
  tiền tố kênh và theo làn (trả lời khách / chủ động), dùng chung cho mọi kênh và mọi plugin. Không thêm cách chọn riêng
  cho một kênh hay một plugin. Giao việc giữa nhân sự dùng một khái niệm chung: `RoleSpec.delegates` khai cặp (nhân sự,
  kênh con), cổng `RoleDelegator` chạy lượt con; lúc dựng bảng, `check_delegates` từ chối khi cấp dưới không tồn tại, là
  chính mình, lại có cấp dưới, hoặc kênh con không ra đúng nhân sự đó (chủ yêu cầu có leader ngày 24/12/2026; chi tiết
  là phương án mặc định chờ chủ xem).
  Gán vai cho kênh không đổi cách chọn nhân sự: nó chỉ quyết định tin nào được vào kênh nào.
  Công cụ khai đối tượng dùng bằng `ToolHandler::audience()`: mặc định `Anyone`, `Internal` cho công cụ chỉ dành nội
  bộ. Lúc dựng bảng nhân sự, `check_tool_audience` từ chối khi nhân sự mặc định, chủ động hoặc không khai kênh được cấp
  công cụ `Internal`, hoặc khi có công cụ `Internal` mà một làn chưa có nhân sự. Luật chỉ đọc dữ liệu nhân sự, không
  biết tên nhân sự hay plugin (chủ duyệt ngày 22/12/2026).
- **H11. Plan trước, code sau.** Thay đổi lớn (khái niệm lõi, động cơ, đổi hành vi cho khách) viết vào kế hoạch, chờ chủ
  nói "go". Tool mới cho profile `rag` là đổi L7: chủ duyệt bằng văn bản.

## Vi phạm đang biết (sửa xong thì xóa dòng)

Rà toàn bộ code theo H1–H11 ngày 2026-10-22. Agent sau gặp chỗ này thì không bắt chước, và không thêm chỗ mới.

| Chỗ | Luật | Vì sao chưa sửa | Sửa ở đâu |
|---|---|---|---|
| (không còn: chăm sóc lại thành plugin `follow_up` trên động cơ ngày 2026-10-23) | | | |

## Khi viết một ca mới (checklist)

1. State là struct Rust có `serde::Serialize` / `serde::Deserialize`; khóa ca (`key`) xác định "một lần" theo nghĩa nghiệp vụ (ví dụ một mốc của một lịch).
2. Đồ thị: nút kiểm (`CodeNode`) trước mỗi nút gửi (`TurnNode`); cạnh lỗi từ nút gửi về nút kiểm, có bộ đếm.
3. Mọi lý do bỏ qua là hàm thuần; nút kiểm đọc lại dữ liệu mới nhất, không tin state cũ.
4. `StopRules`, `Budget` đặt chặt nhất có thể; chống trùng sau khi ca đã đóng phải có chốt riêng (động cơ chỉ chống
   trùng ca còn sống).
5. Kiểm trên stack thật bằng e2e qua màn Ca (`frontend/e2e/agent-cases.spec.ts`): "Chạy ngay", "Gửi thử ngay", nhật ký ca.

## Test giữ luật

**Không còn.** Chủ quyết (2026-10-23) bỏ hết unit test, kể cả test của H1–H11 (harness không phụ thuộc plugin, plugin không
phụ thuộc plugin, spec ca sai luật bị từ chối, động cơ ca, tin chủ động không gộp lượt, trần token, ca nhắc lịch, ca chăm sóc
lại). Các luật **vẫn bắt buộc** nhưng không còn gì tự báo đỏ: khi đụng tới harness, động cơ, plugin hay ca thì tự đối chiếu
với H1–H11, đặc biệt H1 (phụ thuộc crate một chiều) và H3 (mọi vòng dừng được, kiểm `check_graph` của `CaseSpec` còn nguyên).
Lịch sử các test: trong git trước commit xóa test của ngày 2026-10-23.
