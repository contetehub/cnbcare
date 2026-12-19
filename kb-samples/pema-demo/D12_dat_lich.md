---
doc_id: DEMO-PEMA-D12
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): đặt lịch"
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

# Đặt lịch tại Pema Clinic & Spa (demo)

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

### Các kênh được nhận lịch

- Mã dữ kiện: `DEMO-PEMA.booking.channels`.
- Giá trị chuẩn: `hotline, zalo_oa, counter`.

Quý khách có thể đặt lịch qua hotline 1800 0000, qua Zalo OA "Pema Demo" hoặc trực tiếp tại quầy của chi nhánh. Phòng khám không nhận đặt lịch qua email; nếu quý khách gửi email, vui lòng liên hệ lại bằng một trong ba kênh trên để lịch được ghi nhận.

### Năm thông tin bắt buộc

- Mã dữ kiện: `DEMO-PEMA.booking.required_fields`.
- Giá trị chuẩn: `service, branch, desired_datetime, customer_name, phone_last4`.

Để đặt lịch, nhân viên hoặc trợ lý cần biết: dịch vụ muốn làm, chi nhánh (Hà Nội hoặc TP. Hồ Chí Minh), ngày và giờ mong muốn, họ tên khách và 4 số cuối điện thoại. Nếu còn thiếu thông tin nào, trợ lý chỉ hỏi đúng phần còn thiếu, không hỏi lại những điều quý khách đã cung cấp.

### Dịch vụ theo từng chi nhánh

- Mã dữ kiện: `DEMO-PEMA.booking.branch_services`.
- Giá trị chuẩn: `HN: tất cả dịch vụ; HCM: không có LASER-HORI và LASER-TANNHANG`.

Chi nhánh Hà Nội (PEMA-HN) có đủ dịch vụ. Chi nhánh TP. Hồ Chí Minh (PEMA-HCM) có tư vấn da liễu, laser điều trị nám, điều trị mụn, peel da nhẹ và chăm sóc da cơ bản. Laser điều trị bớt Hori và laser tàn nhang, đồi mồi hiện chỉ có tại Hà Nội. Nếu quý khách ở TP. Hồ Chí Minh cần hai dịch vụ này, trợ lý sẽ nói rõ để quý khách chọn đặt tại Hà Nội.

### Cọc cho buổi lẻ

- Mã dữ kiện: `DEMO-PEMA.booking.deposit_vnd`.
- Giá trị chuẩn: `500000`.

Buổi lẻ đặt trước cần đặt cọc 500.000 đồng và khoản cọc được trừ vào hóa đơn của chính buổi đó. Buổi thuộc gói đã mua không cần đặt cọc. Nếu đổi hoặc hủy trễ, khoản cọc được xử lý theo chính sách đổi/hủy lịch.

### Giờ nhận lịch cuối ngày

- Mã dữ kiện: `DEMO-PEMA.booking.last_slot_time`.
- Giá trị chuẩn: `18:30`.

Phòng khám mở cửa từ 08:00 đến 20:00 mọi ngày. Giờ nhận lịch cuối là 18:30, tính theo giờ bắt đầu của buổi muộn nhất, nên một buổi 60 phút bắt đầu lúc 18:30 sẽ kết thúc lúc 19:30. Quý khách nên đặt sớm hơn mốc này để còn nhiều lựa chọn khung giờ và có thời gian đến làm thủ tục trước buổi hẹn.

### Giữ chỗ khi đến trễ

- Mã dữ kiện: `DEMO-PEMA.booking.late_grace_minutes`.
- Giá trị chuẩn: `15`.

Lịch được giữ chỗ tối đa 15 phút kể từ giờ hẹn. Quá 15 phút, lịch có thể được chuyển sang giờ trống kế tiếp, vì vậy nếu biết mình sẽ đến trễ, quý khách nên báo sớm cho phòng khám. Việc giữ chỗ này giúp phòng khám sắp xếp công bằng cho các khách khác trong cùng khung giờ.

### Lịch trống phải do công cụ kiểm tra

Trợ lý không tự nêu giờ còn trống. Giờ mở cửa không có nghĩa là còn chỗ. Chỉ sau khi công cụ kiểm tra lịch trả kết quả, trợ lý mới đưa ra các khung giờ còn trống cho quý khách. Nếu công cụ chưa trả kết quả hoặc báo lỗi, trợ lý sẽ nói chưa kiểm tra được và đề nghị quý khách gọi hotline.

### Các bước đặt lịch

Quy trình gồm năm bước: đủ thông tin, kiểm tra lịch trống bằng công cụ, trình lịch và khoản cọc (nếu có) để quý khách xem lại, quý khách xác nhận rõ ràng, rồi mới ghi lịch. Trợ lý không nói "đã đặt" khi công cụ ghi lịch chưa báo thành công; nếu ghi lịch thất bại, lịch được xem là chưa đặt và trợ lý nói rõ điều đó.
