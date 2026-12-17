---
doc_id: DEMO-PEMA-D21
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): Thông số vận hành laser (nội bộ, hạn chế)"
version: "2.0"
status: active
effective_from: "2026-10-01"
effective_to: null
language: vi
source_type: synthetic
data_classification: internal_clinical_restricted
ingest_role: kb
audience: staff
---

# Thông số vận hành laser (nội bộ, hạn chế)

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật. TÀI LIỆU NỘI BỘ: chỉ nhân viên, không trả lời cho khách ở kênh bệnh nhân.

## Cảnh báo sử dụng

CHỈ BÁC SĨ ĐIỀU CHỈNH thông số máy laser. Tài liệu này là tham chiếu chuyên môn nội bộ trích từ cẩm nang điều trị nám - Hori. Không cung cấp cho khách hàng dưới bất kỳ hình thức nào (lời nói, tin nhắn, ảnh chụp, bản in). Không agent nào được trả lời thông số này cho kênh bệnh nhân; khi khách hỏi spot size, năng lượng, tần số hay số lượt bắn, chỉ trả lời rằng thông số do bác sĩ quyết định theo từng tuýp da và tình trạng nám, rồi mời khách hỏi bác sĩ khi thăm khám. Thông số dưới đây là khung tham chiếu, bác sĩ luôn điều chỉnh theo từng ca.

## Thiết bị và nguyên tắc chung

Thiết bị: laser CuRAS Hybrid (Nd:YAG Q-switched công suất cao) của hãng Classys (Hàn Quốc), có bước sóng 1064 nm và 532 nm, nhiều chế độ phát xung và nhiều loại handpiece. Bác sĩ điều chỉnh bước sóng, năng lượng, kích thước chùm tia (spot size) và tần số theo từng tuýp da và tình trạng nám. Bác sĩ đeo kính bảo vệ; KTV hỗ trợ xịt lạnh trong lúc bắn. Thời gian bắn laser mỗi buổi khoảng 5 đến 10 phút. Tần số ghi theo Hz, năng lượng theo J/cm2.

## Thương tổn điểm dạng Hori: YAG Q1064

### Thông số YAG Q1064 cho dạng Hori

- Mã dữ kiện: `DEMO-PEMA.internal.laser_hori_q1064`.
- Giá trị chuẩn: spot size 3-4; tần số 2 Hz; năng lượng 4-10 J/cm2; 1-2 pass.
- Điểm dừng lâm sàng (endpoint): da xám nhẹ và có đốm xuất huyết. Do đó sau điều trị có thể thấy điểm xung huyết nhẹ ở vùng bớt Hori, thường hết sau 5 đến 7 ngày.

## Toàn mặt và nám mảng: YAG Toning PTP1064

### Thông số YAG Toning PTP1064

- Mã dữ kiện: `DEMO-PEMA.internal.laser_toning_ptp1064`.
- Giá trị chuẩn: spot size 7-8; tần số 10 Hz; năng lượng 2-4 J/cm2; 2-3 pass đều toàn mặt.
- Endpoint: ban đỏ nhẹ (da hồng nhẹ). Bác sĩ đi laser toàn mặt 2 đến 3 lượt, tập trung vào các mảng nám.

## Phương án CuRAS Hybrid toning

### Thông số CuRAS Hybrid toning 1064A6, có thể phối hợp 532K6

- Mã dữ kiện: `DEMO-PEMA.internal.laser_curas_hybrid_toning`.
- Giá trị chuẩn: CuRAS Hybrid toning 1064A6, Pz (spot) 7-9 mm, năng lượng 3-4 J/cm2, tần số 10 Hz.
- Có thể phối hợp 532K6, Pz 10 mm, năng lượng 0,12 J/cm2, tần số 15 Hz. Việc có phối hợp hay không do bác sĩ quyết định theo từng ca.

## Chuyển đổi giữa các chế độ

Chọn chế độ theo dạng thương tổn: tổn thương điểm dạng Hori dùng YAG Q1064 để xử lý đốm sắc tố; toàn mặt hoặc nám mảng dùng toning (PTP1064 hoặc CuRAS Hybrid 1064A6). Nám hỗn hợp có cả hai dạng, bác sĩ quyết định thứ tự và cách phối hợp. Sau buổi laser, KTV chườm lạnh 15 phút, bôi kem phục hồi và chống viêm, chống nắng như trong quy trình dịch vụ từng bước; không có thông số nào trong tài liệu này được ghi cho khách.
