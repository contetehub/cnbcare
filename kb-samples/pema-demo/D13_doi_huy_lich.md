---
doc_id: DEMO-PEMA-D13
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): đổi và hủy lịch"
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

# Đổi và hủy lịch

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

### Báo trước tối thiểu để không mất phí

- Mã dữ kiện: `DEMO-PEMA.cancel.free_hours`.
- Giá trị chuẩn: `24`.

Quý khách đổi hoặc hủy lịch miễn phí khi báo cho phòng khám trước giờ hẹn từ 24 giờ trở lên. Mốc 24 giờ tính từ lúc quý khách báo đến giờ bắt đầu của buổi hẹn. Quý khách có thể báo qua hotline, Zalo OA hoặc tại quầy; trợ lý ghi nhận thời điểm báo để xác định khoản phí nếu có.

### Số lần đổi miễn phí

- Mã dữ kiện: `DEMO-PEMA.cancel.free_reschedules`.
- Giá trị chuẩn: `2`.

Mỗi buổi được đổi lịch miễn phí tối đa 2 lần, với điều kiện mỗi lần đổi đều báo trước từ 24 giờ. Từ lần đổi thứ ba trở đi, lần đổi được tính như báo dưới 24 giờ: phí 500.000 đồng. Số lần này được tính riêng cho từng buổi hẹn, không cộng dồn giữa các buổi khác nhau trong cùng một gói.

### Phí báo dưới 24 giờ hoặc không đến

- Mã dữ kiện: `DEMO-PEMA.cancel.late_fee_vnd`.
- Giá trị chuẩn: `500000`.

Nếu báo dưới 24 giờ trước giờ hẹn hoặc không đến, phí là 500.000 đồng. Với buổi lẻ, khoản phí này chính là khoản cọc 500.000 đồng bị giữ lại. Với buổi thuộc gói, phòng khám thu phí 500.000 đồng nhưng buổi đó không bị trừ khỏi gói của quý khách.

### Điều kiện trước khi ghi thay đổi

Trước khi đổi hoặc hủy, trợ lý cần xác thực quý khách bằng mã khách và 4 số cuối điện thoại. Sau đó trợ lý nêu rõ lịch hiện tại, lịch mới (nếu đổi) và khoản phí có thể phát sinh, rồi chờ quý khách xác nhận. Chỉ khi quý khách xác nhận, thay đổi mới được ghi; trợ lý không tự đổi hoặc hủy lịch khi chưa có xác nhận.

### Báo trước 30 giờ

Quý khách có buổi lẻ laser nám đã cọc 500.000 đồng và báo đổi giờ trước 30 giờ. Vì từ 24 giờ trở lên nên đổi miễn phí, nếu đây chưa phải lần đổi thứ ba. Khoản cọc 500.000 đồng được giữ cho lịch mới. Nếu quý khách hủy hẳn thay vì đổi, việc báo trước 30 giờ cũng không bị tính phí trễ 500.000 đồng.

### Báo trước 5 giờ

Quý khách có một buổi trong gói NAM10 và báo hủy trước 5 giờ. Vì dưới 24 giờ nên thu phí 500.000 đồng, buổi này không bị trừ khỏi gói. Nếu là buổi lẻ, 500.000 đồng cọc bị giữ lại làm phí. Mức phí không thay đổi dù quý khách báo sớm hơn vài giờ, miễn là vẫn dưới mốc 24 giờ. Trợ lý sẽ nói rõ khoản phí này trước khi quý khách xác nhận hủy.

### Không đến

Quý khách không đến buổi lẻ đã đặt cọc: khoản cọc 500.000 đồng bị giữ lại. Nếu không đến buổi thuộc gói: thu phí 500.000 đồng, buổi vẫn không bị trừ khỏi gói và quý khách đặt lại lịch khác khi muốn. Trợ lý sẽ không tự ghi lịch mới thay cho buổi đã lỡ; quý khách cần xác thực và xác nhận như một lần đặt lịch bình thường.
