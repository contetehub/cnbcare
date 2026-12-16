# kb-samples

Tài liệu Markdown mẫu (tiếng Việt, có YAML frontmatter chuẩn `doc_id`) dùng để nạp thử và kiểm chứng kho tri thức (plugin `knowledge`) của trợ lý AI cá nhân Contete Agent.

| Tệp | Mã tài liệu (`doc_id`) | Nội dung |
|---|---|---|
| `so-tay-tro-ly-ca-nhan.md` | `PA-HANDBOOK-001` | Nguyên tắc phối hợp, phân loại ưu tiên công việc, quy tắc tra cứu và ghi nhớ của trợ lý cá nhân |
| `quy-tac-bao-cao-cong-viec.md` | `PA-REPORT-002` | Khuôn mẫu tổng hợp báo cáo ngày/tuần, quy ước tệp đính kèm và quy trình gửi vào nhóm Zalo |

## Cấu trúc YAML frontmatter

Mỗi tệp Markdown có thể khai báo phần đầu `--- ... ---` để trình nhập tài liệu của plugin `knowledge` tự điền siêu dữ liệu:

```yaml
---
doc_id: PA-HANDBOOK-001
title: Sổ tay vận hành trợ lý AI cá nhân
version: "1.0"
status: active
effective_from: 2026-01-01
ingest_role: kb
---
```

Các trường thường dùng:
- `doc_id`: mã định danh tài liệu (hiển thị trong mục lục kho tri thức và trích dẫn).
- `title`: tiêu đề tài liệu.
- `version`: phiên bản nội dung.
- `status`: trạng thái vòng đời (`active`, `draft`, `superseded`).
- `effective_from` / `effective_to`: khoảng ngày hiệu lực (`YYYY-MM-DD`).
- `ingest_role`: `kb` cho tài liệu tri thức thông thường.

## Cách nạp vào kho tri thức

1. Mở bảng điều khiển Web của Contete Agent và vào mục **Kho tri thức**.
2. Chọn **Thêm tài liệu** và tải lên một hoặc cả hai tệp `.md` trong thư mục này.
3. Kiểm tra siêu dữ liệu được đọc từ YAML frontmatter rồi xác nhận nạp; hệ thống sẽ tự tách đoạn (chunk), lập chỉ mục từ khóa và tạo vector (nếu đã cấu hình endpoint embedding trong phần cài đặt của **Kho tri thức**).
4. Dùng màn hình **Thử tìm kiếm** hoặc hỏi trực tiếp trên khung chat (ví dụ: *"quy trình gửi báo cáo vào nhóm Zalo như thế nào?"*) để kiểm tra `kb_search` và `kb_read`.

## Tìm kiếm lai (từ khóa + ngữ nghĩa)

Kho tri thức kết hợp tìm kiếm toàn văn (từ khóa, không phụ thuộc dấu tiếng Việt) với tìm kiếm vector ngữ nghĩa khi đã cấu hình `embedding_base_url`, `embedding_model` và khóa API trên trang cài đặt **Kho tri thức**. Khi chưa cấu hình endpoint embedding, hệ thống vẫn hoạt động bình thường theo tìm kiếm từ khóa.
