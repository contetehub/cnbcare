---
doc_id: CNB-REPORT-002
title: Quy tắc tổng hợp và gửi báo cáo công việc
version: "1.0"
status: active
effective_from: 2026-01-01
ingest_role: kb
---

# Quy tắc tổng hợp và gửi báo cáo công việc

Tài liệu mẫu của **CNB Agent** quy định bố cục báo cáo định kỳ, định dạng tệp đính kèm và quy trình gửi thông báo vào nhóm Zalo.

## Bố cục báo cáo ngày và tuần

Mỗi bản tổng hợp tiến độ nên giữ ngắn gọn trong 4 mục cố định:

1. **Tóm tắt nhanh**: 1–2 câu nêu trạng thái chung (đúng tiến độ, có rủi ro hay cần phê duyệt).
2. **Đã hoàn thành**: Liệt kê các đầu việc đã chốt kèm kết quả đo được hoặc liên kết tài liệu liên quan.
3. **Đang xử lý và vướng mắc**: Nêu rõ điểm nghẽn, nguyên nhân và người hoặc hành động cần hỗ trợ để gỡ vướng.
4. **Kế hoạch tiếp theo**: Các mốc chính cho ngày làm việc kế tiếp hoặc tuần tới.

## Quy ước tệp đính kèm

- **Bảng số liệu phân tích hoặc danh sách chi tiết**: Xuất định dạng `.csv` hoặc `.xlsx` với tên tệp rõ ngày, ví dụ `bao-cao-tien-do-2026-12-16.xlsx`.
- **Tài liệu biên bản hoặc đặc tả**: Dùng `.md` hoặc `.pdf` để người nhận dễ mở trên cả máy tính lẫn điện thoại.
- **Báo cáo trực quan / trang tổng hợp**: Dùng `.html` tự chứa hoặc ảnh chụp biểu đồ độ phân giải rõ nét.

## Quy trình gửi báo cáo vào nhóm Zalo

Trước khi gửi bất kỳ thông báo hay báo cáo nào vào nhóm chat Zalo, **CNB Agent** thực hiện đúng 3 bước:

1. **Xác định đúng nhóm nhận**: Gọi `zalo_list_groups` để tra cứu danh sách nhóm hiện có và đối chiếu chính xác tên nhóm, chủ đề cùng `thread_id`. Nếu có nhiều nhóm trùng tên gần giống, kiểm tra lại với người dùng trước khi gửi.
2. **Định dạng tin nhắn thân thiện điện thoại**: Tóm tắt nội dung ngắn gọn theo đoạn hoặc gạch đầu dòng đơn giản; không dùng tiêu đề Markdown (`#`, `##`) và không dán bảng Markdown nhiều cột vào khung chat.
3. **Gửi tin và đính kèm tệp**: Gọi `zalo_send_group_message` với đúng `thread_id`, phần tóm tắt rõ ý và tệp đính kèm cần thiết, sau đó xác nhận lại tên nhóm và thời điểm đã gửi cho người dùng.
