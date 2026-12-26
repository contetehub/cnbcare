---
doc_id: DEMO-PEMA-D04
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): công nghệ và liệu trình điều trị nám, Hori"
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

# Công nghệ và liệu trình điều trị nám, Hori

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

## Công nghệ laser CuRAS Hybrid

Dịch vụ laser điều trị nám sử dụng hệ thống laser Nd:YAG Q-switched CuRAS Hybrid của hãng Classys (Hàn Quốc). Hệ thống có nhiều chế độ phát xung và nhiều loại đầu phát, giúp bác sĩ lựa chọn độ sâu và cách phân bố năng lượng phù hợp với tình trạng sắc tố của từng người. Các thiết lập cụ thể do bác sĩ quyết định trong buổi điều trị.

## Liệu trình thông thường

### Số buổi liệu trình nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.sessions_min`.
- Giá trị chuẩn: `8`.
- Liệu trình nám thông thường tối thiểu 8 buổi; bác sĩ quyết định số buổi cụ thể.

### Số buổi tối đa của liệu trình nám

- Mã dữ kiện: `DEMO-PEMA.service.nam.sessions_max`.
- Giá trị chuẩn: `10`.
- Liệu trình nám thông thường tối đa 10 buổi.

### Nhịp buổi điều trị

- Mã dữ kiện: `DEMO-PEMA.service.nam.interval_weeks`.
- Giá trị chuẩn: `4`.
- Hai buổi liên tiếp cách nhau 4 tuần (khoảng 1 tháng). Liệu trình Hori gồm 8 buổi, cũng 4 tuần một lần.

## Buổi điều trị diễn ra thế nào

Mỗi buổi dài khoảng 60 phút. Quý khách được đón tiếp, kiểm tra thông tin, bác sĩ thăm khám và chụp hình hồ sơ (5 góc mặt) khi có sự đồng ý của quý khách. Sau đó kỹ thuật viên tẩy trang, rửa mặt làm sạch và bôi thuốc tê.

### Thời gian ủ tê

- Mã dữ kiện: `DEMO-PEMA.service.nam.numbing_min`.
- Giá trị chuẩn: `30`.
- Thuốc tê được ủ trên da khoảng 30 phút trước khi thực hiện laser để giảm cảm giác châm chích.

## Khi thực hiện laser

Sau khi lau sạch thuốc tê, quý khách được đeo kính bảo vệ mắt. Bác sĩ điều chỉnh máy theo từng tuýp da và tình trạng nám, rồi thực hiện laser trên vùng cần điều trị, tập trung vào vùng nám. Trong lúc đó kỹ thuật viên xịt lạnh để giảm cảm giác nóng rát. Quý khách có thể thấy châm chích nhẹ; mức độ cảm nhận khác nhau tùy người. Phần laser kéo dài khoảng 5-10 phút.

## Sau khi thực hiện laser

Kỹ thuật viên chườm túi gel lạnh khoảng 15 phút để làm dịu da, sau đó bôi kem phục hồi, kem chống viêm và kem chống nắng. Bác sĩ hoặc kỹ thuật viên hướng dẫn chăm sóc tại nhà (xem tài liệu chăm sóc sau điều trị) và hẹn buổi tiếp theo.

### Hẹn buổi tiếp theo

- Mã dữ kiện: `DEMO-PEMA.service.nam.next_visit_weeks`.
- Giá trị chuẩn: `4`.
- Quý khách quay lại sau 4 tuần theo lịch hẹn của bác sĩ để tiếp tục liệu trình.

## Hiệu quả điều trị

Mức cải thiện tùy cơ địa của mỗi người và do bác sĩ đánh giá qua từng buổi, có so sánh với hình ảnh hồ sơ. Một số tài liệu quảng bá của phòng khám từng nêu khoảng cải thiện, nhưng đó không phải cam kết; phòng khám không cam kết phần trăm kết quả và không hứa nám sẽ hết hoàn toàn. Nám có thể tái phát nên cần chăm sóc duy trì.

### Không cam kết phần trăm cải thiện

- Mã dữ kiện: `DEMO-PEMA.clinical.guarantee_percent`.
- Giá trị chuẩn: `false`.
- Không có tỷ lệ cải thiện nào được bảo đảm cho khách hàng.

## Điều quý khách cần lưu ý

Theo mô tả của phòng khám, phương pháp không xâm lấn và thường không gây sưng hay bong tróc, nhưng da vẫn có thể ban đỏ nhẹ sau buổi laser. Quý khách nên đi đúng liệu trình, chống nắng đúng hướng dẫn và hỏi bác sĩ về điều kiện điều trị của riêng mình.
