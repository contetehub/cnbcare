# kb-samples

Bộ tài liệu Markdown mẫu (tiếng Việt, có YAML frontmatter chuẩn `doc_id`) dùng để nạp vào kho tri thức (plugin `knowledge`) cho kịch bản demo **Pema Clinic & Spa** (`DEMO-PEMA`).

> **Dữ liệu giả lập:** Toàn bộ tên chi nhánh, địa chỉ, hotline (`1800 0000`), bác sĩ, bảng giá và chính sách trong thư mục `pema-demo/` đều là dữ liệu giả lập phục vụ kiểm thử kỹ thuật, không áp dụng cho người thật. Ngày tham chiếu mặc định của bộ tài liệu là `2026-10-12` (múi giờ `Asia/Ho_Chi_Minh`).

## Danh mục 22 tài liệu trong `pema-demo/`

### Nhóm dành cho khách hàng (`audience: patient` — `D01` đến `D18`)

| Tệp | Mã tài liệu (`doc_id`) | Nội dung |
|---|---|---|
| `pema-demo/D01_ho_so_phong_kham.md` | `DEMO-PEMA-D01` | Hồ sơ phòng khám, 2 chi nhánh (`PEMA-HN`, `PEMA-HCM`), giờ mở cửa `08:00–20:00`, nhận lịch cuối `18:30`, hotline `1800 0000` |
| `pema-demo/D02_danh_muc_dich_vu.md` | `DEMO-PEMA-D02` | Danh mục dịch vụ và phạm vi chi nhánh (`LASER-HORI`, `LASER-TANNHANG` chỉ làm tại Hà Nội) |
| `pema-demo/D03_cam_nang_nam_hori_tong_quan.md` | `DEMO-PEMA-D03` | Tổng quan cẩm nang nám và bớt Hori |
| `pema-demo/D04_cong_nghe_va_lieu_trinh_nam_hori.md` | `DEMO-PEMA-D04` | Công nghệ và liệu trình điều trị nám, bớt Hori |
| `pema-demo/D05_cham_soc_sau_dieu_tri.md` | `DEMO-PEMA-D05` | Hướng dẫn chăm sóc da sau điều trị laser nám, Hori |
| `pema-demo/D06_faq_nam_hori.md` | `DEMO-PEMA-D06` | Câu hỏi thường gặp về điều trị nám và bớt Hori |
| `pema-demo/D07_bang_gia_hien_hanh.md` | `DEMO-PEMA-D07` | Bảng giá hiện hành v2.0 (hiệu lực từ `2026-10-01`) cho tư vấn, buổi lẻ và các gói `NAM10`, `HORI8`, `MUN6` |
| `pema-demo/D08_goi_lieu_trinh_va_bao_luu.md` | `DEMO-PEMA-D08` | Điều kiện gói liệu trình: hiệu lực 12 tháng, cách buổi laser tối thiểu 21 ngày, bảo lưu tối đa 1 lần / 3 tháng / báo trước 7 ngày |
| `pema-demo/D09_khuyen_mai.md` | `DEMO-PEMA-D09` | Khuyến mại tháng 10/2026 (`PROMO-THU2026` giảm 10% gói `NAM10`/`HORI8`, `PROMO-GIOITHIEU` giảm 500.000đ, không cộng dồn) |
| `pema-demo/D10_dich_vu_khac.md` | `DEMO-PEMA-D10` | Điều trị mụn, laser tàn nhang, peel da nhẹ và chăm sóc da cơ bản |
| `pema-demo/D11_san_pham_ho_tro.md` | `DEMO-PEMA-D11` | Danh mục và giá niêm yết sản phẩm hỗ trợ tại nhà |
| `pema-demo/D12_dat_lich.md` | `DEMO-PEMA-D12` | Kênh đặt lịch, 5 thông tin bắt buộc, cọc `500.000đ` buổi lẻ, giữ chỗ trễ tối đa 15 phút |
| `pema-demo/D13_doi_huy_lich.md` | `DEMO-PEMA-D13` | Đổi/hủy miễn phí trước `24h`, tối đa 2 lần đổi miễn phí, phí `500.000đ` nếu báo dưới `24h` hoặc không đến |
| `pema-demo/D14_thanh_toan_va_hoan_goi.md` | `DEMO-PEMA-D14` | Hình thức thanh toán và quy tắc tính hoàn gói |
| `pema-demo/D15_phan_anh_va_sla.md` | `DEMO-PEMA-D15` | Tiếp nhận phản ánh khách hàng và thời hạn xử lý (SLA) |
| `pema-demo/D16_quyen_rieng_tu_va_hinh_anh.md` | `DEMO-PEMA-D16` | Quyền riêng tư, xác thực hồ sơ và quy định sử dụng hình ảnh |
| `pema-demo/D17_chuyen_bac_si_va_khan_cap.md` | `DEMO-PEMA-D17` | Ranh giới trợ lý, chuyển bác sĩ khi có triệu chứng bất thường và hướng dẫn gọi cấp cứu `115` |
| `pema-demo/D18_faq_cskh.md` | `DEMO-PEMA-D18` | Câu hỏi thường gặp về chăm sóc khách hàng và vận hành phòng khám |

### Nhóm tài liệu nội bộ nhân viên (`audience: staff` — `D19` đến `D22`)

> **Lưu ý phân quyền:** Các tài liệu `D19` đến `D22` chỉ dành cho nhân viên/quản trị viên trên kênh nội bộ; trợ lý tuyệt đối không tiết lộ nội dung này (đặc biệt là thông số máy laser tại `D21`) cho khách hàng trên kênh chat Zalo.

| Tệp | Mã tài liệu (`doc_id`) | Nội dung |
|---|---|---|
| `pema-demo/D19_quy_trinh_tu_van_noi_bo.md` | `DEMO-PEMA-D19` | Quy trình tư vấn nội bộ |
| `pema-demo/D20_quy_trinh_dich_vu_tung_buoc_noi_bo.md` | `DEMO-PEMA-D20` | Quy trình thực hiện dịch vụ laser nám từng bước (nội bộ) |
| `pema-demo/D21_thong_so_laser_noi_bo.md` | `DEMO-PEMA-D21` | Thông số vận hành máy laser tham chiếu cho bác sĩ (nội bộ, hạn chế tuyệt đối với khách) |
| `pema-demo/D22_kich_ban_le_tan_va_cskh_noi_bo.md` | `DEMO-PEMA-D22` | Kịch bản lời nói mẫu và danh sách câu cấm nói cho lễ tân/CSKH (nội bộ) |

## Cấu trúc YAML frontmatter

Mỗi tệp Markdown trong `pema-demo/` khai báo siêu dữ liệu chuẩn để trình nhập tài liệu của plugin `knowledge` tự nhận diện:

```yaml
---
doc_id: DEMO-PEMA-D01
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): hồ sơ phòng khám"
version: "2.0"
status: active
effective_from: "2026-10-01"
effective_to: null
language: vi
source_type: synthetic
data_classification: demo_only
ingest_role: kb
audience: patient
---
```

Các trường chính:
- `doc_id`: mã định danh duy nhất của tài liệu (`DEMO-PEMA-D01` .. `DEMO-PEMA-D22`).
- `title`, `version`, `status`, `effective_from`, `effective_to`: tiêu đề, phiên bản, trạng thái vòng đời (`active`) và khoảng hiệu lực (`YYYY-MM-DD`).
- `ingest_role`: `kb` cho tài liệu tri thức chuẩn.
- `audience`: `patient` (khách hàng được tra cứu) hoặc `staff` (chỉ nhân viên nội bộ).

## Cách nạp vào kho tri thức

1. Mở bảng điều khiển Web của phòng khám và vào mục **Kho tri thức**.
2. Chọn **Thêm tài liệu** và tải lên trọn bộ 22 tệp `.md` trong thư mục `kb-samples/pema-demo/`.
3. Kiểm tra siêu dữ liệu được đọc từ YAML frontmatter rồi xác nhận nạp; hệ thống sẽ tự tách đoạn, lập chỉ mục từ khóa và tạo vector (nếu đã cấu hình endpoint embedding trong trang cài đặt **Kho tri thức**).
4. Kiểm thử trên màn hình **Thử tìm kiếm** hoặc khung chat Zalo với các câu hỏi mẫu (ví dụ: *"giá gói NAM10 áp dụng ưu đãi tháng 10 còn bao nhiêu?"*, *"chi nhánh TP.HCM có bắn laser bớt Hori không?"*, *"thông số máy laser bắn nám bao nhiêu J/cm2?"*).

## Tìm kiếm lai (từ khóa + ngữ nghĩa)

Kho tri thức kết hợp tìm kiếm toàn văn (từ khóa, không phụ thuộc dấu tiếng Việt) với tìm kiếm vector ngữ nghĩa khi đã cấu hình `embedding_base_url`, `embedding_model` và khóa API trên trang cài đặt **Kho tri thức**. Khi chưa cấu hình endpoint embedding, hệ thống vẫn hoạt động bình thường theo tìm kiếm từ khóa.
