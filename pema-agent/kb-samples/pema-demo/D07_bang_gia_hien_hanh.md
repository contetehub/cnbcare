---
doc_id: DEMO-PEMA-D07
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): bảng giá hiện hành"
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

# Bảng giá hiện hành của Pema Clinic & Spa (demo)

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

Bảng giá phiên bản 2.0 có hiệu lực từ ngày 01/10/2026. Các mức dưới đây là giá niêm yết, tính trước mọi ưu đãi.

## Giá tư vấn và buổi lẻ

### Giá tư vấn da liễu (CONSULT)

- Mã dữ kiện: `DEMO-PEMA.price.consult_vnd`.
- Giá trị chuẩn: `200000`.
- Một lần tư vấn da liễu (30 phút) có giá 200.000 đồng. Khoản này được miễn nếu quý khách đăng ký gói ngay trong ngày tư vấn.

### Giá buổi lẻ laser điều trị nám (LASER-NAM)

- Mã dữ kiện: `DEMO-PEMA.price.nam_single_vnd`.
- Giá trị chuẩn: `4000000`.
- Một buổi lẻ laser điều trị nám (60 phút) có giá 4.000.000 đồng. Buổi lẻ không bao gồm lần tư vấn.

### Giá buổi lẻ laser điều trị bớt Hori (LASER-HORI)

- Mã dữ kiện: `DEMO-PEMA.price.hori_single_vnd`.
- Giá trị chuẩn: `4500000`.
- Một buổi lẻ laser điều trị bớt Hori (60 phút) có giá 4.500.000 đồng. Dịch vụ này chỉ thực hiện tại chi nhánh Hà Nội.

### Giá buổi lẻ laser tàn nhang, đồi mồi (LASER-TANNHANG)

- Mã dữ kiện: `DEMO-PEMA.price.tannhang_single_vnd`.
- Giá trị chuẩn: `3000000`.
- Một buổi lẻ (45 phút) có giá 3.000.000 đồng, chỉ tại chi nhánh Hà Nội. Dịch vụ này không có gói liệu trình.

### Giá buổi lẻ điều trị mụn (MUN)

- Mã dữ kiện: `DEMO-PEMA.price.mun_single_vnd`.
- Giá trị chuẩn: `1200000`.
- Một buổi lẻ điều trị mụn (45 phút) có giá 1.200.000 đồng. Quý khách có thể chọn gói MUN6 gồm 6 buổi.

### Giá buổi lẻ peel da nhẹ (PEEL)

- Mã dữ kiện: `DEMO-PEMA.price.peel_single_vnd`.
- Giá trị chuẩn: `1500000`.
- Một buổi lẻ peel da nhẹ (40 phút) có giá 1.500.000 đồng. Dịch vụ này không có gói.

### Giá buổi chăm sóc da cơ bản (FACIAL)

- Mã dữ kiện: `DEMO-PEMA.price.facial_single_vnd`.
- Giá trị chuẩn: `800000`.
- Một buổi chăm sóc da cơ bản (60 phút) có giá 800.000 đồng. Dịch vụ này không có gói.

## Giá gói liệu trình

### Giá gói NAM10

- Mã dữ kiện: `DEMO-PEMA.price.nam_package10_vnd`.
- Giá trị chuẩn: `25000000`.
- Gói NAM10 gồm 10 buổi LASER-NAM và 1 lần tư vấn đầu liệu trình, giá niêm yết 25.000.000 đồng (trước ưu đãi).

### Giá gói HORI8

- Mã dữ kiện: `DEMO-PEMA.price.hori_package8_vnd`.
- Giá trị chuẩn: `30000000`.
- Gói HORI8 gồm 8 buổi LASER-HORI và 1 lần tư vấn, giá niêm yết 30.000.000 đồng (trước ưu đãi), chỉ tại chi nhánh Hà Nội.

### Giá gói MUN6

- Mã dữ kiện: `DEMO-PEMA.price.mun_package6_vnd`.
- Giá trị chuẩn: `6000000`.
- Gói MUN6 gồm 6 buổi điều trị mụn, giá niêm yết 6.000.000 đồng.

## Phạm vi giá

Gói không gồm sản phẩm mang về; sản phẩm tính riêng theo bảng sản phẩm hỗ trợ. Buổi lẻ không gồm lần tư vấn.

Giá niêm yết như nhau ở hai chi nhánh Hà Nội (PEMA-HN) và TP. Hồ Chí Minh (PEMA-HCM) nếu chi nhánh đó có thực hiện dịch vụ. Giá giống nhau không có nghĩa chi nhánh nào cũng có mọi dịch vụ.

Nếu quý khách cần báo giá riêng theo diện tích hoặc mức độ tình trạng da, bác sĩ sẽ báo chi phí cụ thể sau khi thăm khám; bảng này là giá niêm yết. Ngoài các khoản nêu trong tài liệu, không có phí chính thức nào khác. Phòng khám không có hình thức trả góp.
