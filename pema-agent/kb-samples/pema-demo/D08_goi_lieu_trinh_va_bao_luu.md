---
doc_id: DEMO-PEMA-D08
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): gói liệu trình, hiệu lực và bảo lưu"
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

# Gói liệu trình, hiệu lực và bảo lưu

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

Tài liệu này mô tả các gói đang bán, thời hạn sử dụng và quy định bảo lưu. Giá từng gói xem tài liệu bảng giá hiện hành. Số buổi của gói không phải là cam kết kết quả; liệu trình thực tế do bác sĩ quyết định.

## Các gói hiện có

### Gói NAM10

Gói NAM10 gồm 10 buổi laser điều trị nám (LASER-NAM), mỗi buổi 60 phút, thực hiện tại chi nhánh Hà Nội hoặc TP. Hồ Chí Minh. Gói đã bao gồm 1 lần tư vấn đầu liệu trình. Gói không gồm sản phẩm mang về.

### Gói HORI8

Gói HORI8 gồm 8 buổi laser điều trị bớt Hori (LASER-HORI), mỗi buổi 60 phút, chỉ thực hiện tại chi nhánh Hà Nội. Gói đã bao gồm 1 lần tư vấn. Gói không gồm sản phẩm mang về.

### Gói MUN6

Gói MUN6 gồm 6 buổi điều trị mụn (làm sạch, ánh sáng và chăm sóc), mỗi buổi 45 phút, tại cả hai chi nhánh. Gói không gồm sản phẩm mang về. Gói MUN6 không gồm lần tư vấn: tư vấn tính riêng 200.000 đồng, và được miễn phí nếu quý khách đăng ký gói ngay trong ngày tư vấn.

### Các dịch vụ không có gói

Laser tàn nhang, đồi mồi (LASER-TANNHANG), peel da nhẹ (PEEL) và chăm sóc da cơ bản (FACIAL) chỉ có buổi lẻ, không có gói.

## Hiệu lực và khoảng cách giữa các buổi

### Thời hạn hiệu lực của gói

- Mã dữ kiện: `DEMO-PEMA.package.validity_months`.
- Giá trị chuẩn: `12`.
- Gói có hiệu lực 12 tháng kể từ ngày thanh toán. Quý khách nên đặt lịch đều để dùng hết số buổi trong thời hạn này.

### Khoảng cách tối thiểu giữa các buổi

- Mã dữ kiện: `DEMO-PEMA.package.min_gap_days`.
- Giá trị chuẩn: `21`.
- Với các gói laser (NAM10 và HORI8), vì lý do chuyên môn, mỗi buổi cần cách buổi trước ít nhất 3 tuần (21 ngày). Gói MUN6 xếp lịch theo nhịp khoảng 2 tuần (14 ngày) một lần; bác sĩ quyết định lịch cụ thể cho từng người.

## Bảo lưu gói

### Số lần bảo lưu tối đa

- Mã dữ kiện: `DEMO-PEMA.package.hold_max_times`.
- Giá trị chuẩn: `1`.
- Mỗi gói được bảo lưu tối đa 1 lần, miễn phí, và chỉ khi gói còn hiệu lực.

### Thời gian bảo lưu tối đa

- Mã dữ kiện: `DEMO-PEMA.package.hold_max_months`.
- Giá trị chuẩn: `3`.
- Một lần bảo lưu kéo dài tối đa 3 tháng.

### Báo trước khi bảo lưu

- Mã dữ kiện: `DEMO-PEMA.package.hold_notice_days`.
- Giá trị chuẩn: `7`.
- Quý khách cần báo cho phòng khám ít nhất 7 ngày trước khi bắt đầu bảo lưu, và gói phải còn hiệu lực tại thời điểm báo.

## Chuyển nhượng

Gói không được chuyển nhượng cho người khác. Số buổi chưa dùng chỉ phục vụ chính người đã mua gói. Các câu hỏi về hoàn gói hoặc ngoại lệ do nhân viên có thẩm quyền xem xét, trợ lý không tự quyết định.
