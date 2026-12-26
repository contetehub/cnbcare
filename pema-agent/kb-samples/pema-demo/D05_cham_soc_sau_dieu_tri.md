---
doc_id: DEMO-PEMA-D05
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): chăm sóc sau điều trị laser nám, Hori"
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

# Chăm sóc sau điều trị laser nám, Hori

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

## Phiếu hướng dẫn chăm sóc

Sau mỗi buổi laser, quý khách nhận một phiếu hướng dẫn chăm sóc do bác sĩ hoặc kỹ thuật viên ghi rõ loại kem, cách dùng và ngày bắt đầu dùng. Tài liệu này tóm tắt các nội dung chung của phiếu. Mọi sản phẩm bôi hoặc uống cần dùng theo chỉ định của bác sĩ; trợ lý ảo không kê, đổi hay ngừng thuốc.

## Da sau laser: ban đỏ và điểm xung huyết

### Thời gian ban đỏ giảm

- Mã dữ kiện: `DEMO-PEMA.aftercare.redness_days`.
- Giá trị chuẩn: `1`.
- Ngay sau điều trị da mặt có thể ban đỏ nhẹ, thường giảm sau 1 ngày đầu.

### Thời gian điểm xung huyết hết

- Mã dữ kiện: `DEMO-PEMA.aftercare.hori_spot_days_max`.
- Giá trị chuẩn: `7`.
- Ở vị trí bớt Hori có thể xuất hiện điểm xung huyết nhẹ, màu đỏ, hết hoàn toàn sau 5 đến 7 ngày.

## Vệ sinh da trong ngày đầu

Trong 1 ngày đầu sau điều trị, hạn chế dùng hóa chất tẩy rửa như xà bông, sữa rửa mặt, sữa tắm; chỉ vệ sinh nhẹ nhàng bằng nước sạch. Quý khách có thể trang điểm khi da hết đỏ, thường là từ ngày hôm sau.

## Kem kháng viêm trong 7 ngày đầu

### Số ngày bôi kem kháng khuẩn, kháng viêm

- Mã dữ kiện: `DEMO-PEMA.aftercare.antiinflammatory_days`.
- Giá trị chuẩn: `7`.
- Theo phiếu, bôi một lớp mỏng ngày 2 lần, sáng và tối, trong 7 ngày đầu sau laser, theo đúng chỉ định của bác sĩ.

Kem tái tạo phục hồi và kem đặc trị sắc tố (nếu bác sĩ chỉ định) được bôi theo cách dùng ghi trên phiếu. Các loại kem cần duy trì liên tục trong suốt thời gian điều trị.

## Chống nắng

### Khoảng cách giữa các lần bôi kem chống nắng

- Mã dữ kiện: `DEMO-PEMA.aftercare.sunscreen_interval_hours`.
- Giá trị chuẩn: `2-3`.
- Bôi kem chống nắng mỗi 2 đến 3 giờ một lần, kể cả khi ở trong nhà.

### Lượng kem chống nắng cho vùng mặt

- Mã dữ kiện: `DEMO-PEMA.aftercare.sunscreen_grams_face`.
- Giá trị chuẩn: `2`.
- Dùng khoảng 2 g (tương đương một đồng xu) cho vùng mặt, không bôi quá mỏng, và bôi trước khi ra nắng khoảng 30 phút. Bôi sau lớp kem tái tạo da. Nếu đi biển hoặc ra nắng nhiều, có thể kết hợp viên uống chống nắng theo tư vấn của bác sĩ.

## Dinh dưỡng và sinh hoạt

Uống nước lọc hơn 2 lít mỗi ngày, ngủ đủ giấc, hạn chế tối đa cà phê và các chất kích thích.

## Tái khám

### Hẹn tái khám

- Mã dữ kiện: `DEMO-PEMA.aftercare.revisit_weeks`.
- Giá trị chuẩn: `4`.
- Quý khách quay lại tái khám sau khoảng 1 tháng (4 tuần) theo lịch hẹn.

## Khi nào cần báo phòng khám hoặc bác sĩ

Hãy liên hệ hotline hoặc Zalo OA của phòng khám để chuyển cho bác sĩ nếu quý khách thấy một trong các dấu hiệu sau: đỏ rát kéo dài, sưng nhiều, phồng rộp, chảy dịch, sốt. Trợ lý ảo không chẩn đoán nguyên nhân và không tự đưa ra hướng xử lý thuốc; bác sĩ sẽ đánh giá.

### Số gọi cấp cứu

- Mã dữ kiện: `DEMO-PEMA.safety.emergency_number`.
- Giá trị chuẩn: `115`.
- Nếu có dấu hiệu nguy cấp như khó thở, sưng môi hoặc mặt lan nhanh, ngất, hãy gọi cấp cứu 115 ngay lập tức.
