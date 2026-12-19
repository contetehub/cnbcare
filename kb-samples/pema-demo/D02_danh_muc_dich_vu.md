---
doc_id: DEMO-PEMA-D02
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): danh mục dịch vụ"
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

# Danh mục dịch vụ

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

## Bảng tổng quan dịch vụ

| Mã | Dịch vụ | Thời lượng | Nhịp / liệu trình | Chi nhánh |
|---|---|---|---|---|
| CONSULT | Tư vấn da liễu | 30 phút | một lần | HN, HCM |
| LASER-NAM | Laser điều trị nám | 60 phút | 8-10 buổi, 4 tuần/lần | HN, HCM |
| LASER-HORI | Laser điều trị bớt Hori | 60 phút | 8 buổi, 4 tuần/lần | chỉ HN |
| LASER-TANNHANG | Laser tàn nhang, đồi mồi | 45 phút | 2-3 buổi, 4 tuần/lần | chỉ HN |
| MUN | Điều trị mụn | 45 phút | 6 buổi, 2 tuần/lần | HN, HCM |
| PEEL | Peel da nhẹ | 40 phút | 4-6 buổi, 3 tuần/lần | HN, HCM |
| FACIAL | Chăm sóc da cơ bản | 60 phút | lẻ, gợi ý 2 tuần/lần | HN, HCM |

Số buổi và nhịp buổi là mức thông thường; bác sĩ quyết định liệu trình cụ thể sau khi thăm khám.

## Tư vấn da liễu (CONSULT)

Buổi tư vấn kéo dài 30 phút. Bác sĩ hỏi về tình trạng da, thăm khám và giải thích phương pháp phù hợp. Dịch vụ có tại cả hai chi nhánh.

### Thời lượng buổi tư vấn

- Mã dữ kiện: `DEMO-PEMA.service.consult.duration_min`.
- Giá trị chuẩn: `30`.
- Mỗi buổi tư vấn da liễu dài 30 phút.

## Laser điều trị nám (LASER-NAM)

Dịch vụ dùng laser Nd:YAG CuRAS Hybrid để điều trị các dạng nám theo chỉ định của bác sĩ. Có tại Hà Nội và TP. Hồ Chí Minh.

### Thời lượng buổi laser nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.duration_min`.
- Giá trị chuẩn: `60`.
- Mỗi buổi laser nám dài 60 phút, gồm cả các bước chuẩn bị và hướng dẫn sau điều trị.

### Số buổi liệu trình nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.sessions_min`.
- Giá trị chuẩn: `8`.
- Liệu trình thông thường tối thiểu 8 buổi; số buổi cụ thể do bác sĩ quyết định.

### Số buổi tối đa của liệu trình nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.sessions_max`.
- Giá trị chuẩn: `10`.
- Liệu trình thông thường tối đa 10 buổi.

### Nhịp buổi laser nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.interval_weeks`.
- Giá trị chuẩn: `4`.
- Các buổi cách nhau 4 tuần.

## Laser điều trị bớt Hori (LASER-HORI)

Dịch vụ dành cho dạng nám đốm (bớt Hori). Buổi dài 60 phút, liệu trình 8 buổi, 4 tuần một lần.

### Chi nhánh có dịch vụ Hori

- Mã dữ kiện: `DEMO-PEMA.service.hori.branches`.
- Giá trị chuẩn: `PEMA-HN`.
- Laser điều trị bớt Hori chỉ thực hiện tại chi nhánh Hà Nội; chi nhánh TP. Hồ Chí Minh không có dịch vụ này.

### Số buổi liệu trình Hori

- Mã dữ kiện: `DEMO-PEMA.service.hori.sessions`.
- Giá trị chuẩn: `8`.
- Liệu trình Hori gồm 8 buổi, mỗi buổi cách nhau 4 tuần.

## Laser tàn nhang, đồi mồi (LASER-TANNHANG)

Buổi dài 45 phút, thường 2-3 buổi, cách nhau 4 tuần.

### Chi nhánh có dịch vụ tàn nhang, đồi mồi

- Mã dữ kiện: `DEMO-PEMA.service.tannhang.branches`.
- Giá trị chuẩn: `PEMA-HN`.
- Dịch vụ này chỉ thực hiện tại chi nhánh Hà Nội.

## Các dịch vụ chăm sóc khác

- Điều trị mụn (MUN): làm sạch, ánh sáng và chăm sóc, 45 phút một buổi, liệu trình 6 buổi, 2 tuần một lần.
- Peel da nhẹ (PEEL): 40 phút một buổi, 4-6 buổi, 3 tuần một lần.
- Chăm sóc da cơ bản (FACIAL): 60 phút, đăng ký lẻ, gợi ý 2 tuần một lần.

Ba dịch vụ này có tại cả hai chi nhánh. Hiệu quả phụ thuộc cơ địa và do bác sĩ hoặc kỹ thuật viên đánh giá.
