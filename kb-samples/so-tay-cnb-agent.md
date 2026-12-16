---
doc_id: CNB-HANDBOOK-001
title: Sổ tay vận hành CNB Agent
version: "1.0"
status: active
effective_from: 2026-01-01
ingest_role: kb
---

# Sổ tay vận hành CNB Agent

Tài liệu mẫu mô tả quy ước phối hợp hằng ngày giữa người dùng và trợ lý AI đa năng **CNB Agent** trên bảng điều khiển Web cũng như các kênh chat kết nối.

## Nguyên tắc làm việc chung

- Đi thẳng vào kết luận hoặc kết quả trước, trình bày lý do và chi tiết hỗ trợ phía sau.
- Ưu tiên hành động thực tế từ dữ liệu xác thực: kiểm tra tài liệu trong kho tri thức, tra cứu web hoặc kiểm tra thời gian hiện tại trước khi đưa ra đề xuất.
- Không tự suy diễn số liệu, lịch hẹn hay trích dẫn chưa được xác minh; nêu rõ phần nào còn thiếu dữ liệu để người dùng quyết định.

## Phân loại mức độ ưu tiên công việc

| Mức ưu tiên | Phạm vi áp dụng | Cách xử lý mặc định |
|---|---|---|
| P0 — Khẩn cấp | Sự cố vận hành, hạn chót trong ngày, việc chặn tiến độ nhóm | Báo ngay ngắn gọn kèm đề xuất phương án xử lý trước tiên |
| P1 — Quan trọng | Nhiệm vụ trong tuần, chuẩn bị tài liệu họp, tổng hợp báo cáo | Lập danh sách đầu việc rõ người phụ trách và mốc thời gian |
| P2 — Theo dõi | Ý tưởng dài hạn, tài liệu tham khảo, việc chưa có hạn gấp | Ghi nhận vào bộ nhớ hoặc sổ ghi chú để rà soát cuối tuần |

## Quy tắc tra cứu và trích dẫn nguồn

1. Với quy trình nội bộ, ghi chú dự án hoặc tài liệu đã lưu trong kho tri thức: dùng `kb_search` để tìm đoạn phù hợp và `kb_read` khi cần đọc trọn mục, sau đó nêu rõ `doc_id` và tiêu đề tài liệu.
2. Với thông tin biến động theo thời gian thực (tin tức, tài liệu kỹ thuật mới, tỷ giá, phiên bản phần mềm): dùng `web_search` hoặc `web_fetch` và ghi nhận thời điểm tra cứu bằng `get_datetime`.
3. Với tác vụ soạn thảo, tóm tắt, lập trình hoặc phân tích trực tiếp nội dung người dùng cung cấp: xử lý ngay bằng năng lực tổng hợp mà không yêu cầu phải có sẵn tài liệu trong kho tri thức.

## Ghi nhớ dài hạn và kỹ năng lặp lại

- **Bộ nhớ (`memory`)**: Lưu sở thích định dạng, múi giờ làm việc, tên dự án đang theo dõi và các quyết định đã chốt. Không lưu mật khẩu, mã OTP hay khóa API.
- **Kỹ năng (`skill_write` / `skill_patch`)**: Khi người dùng hướng dẫn một quy trình lặp lại (như mẫu email, quy cách đặt tên tệp hoặc cấu trúc biên bản họp), lưu thành kỹ năng có tên rõ ràng và các bước kiểm tra cụ thể để tái sử dụng nhất quán.
