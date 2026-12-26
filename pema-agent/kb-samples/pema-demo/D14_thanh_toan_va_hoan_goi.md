---
doc_id: DEMO-PEMA-D14
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): thanh toán và hoàn gói"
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

# Thanh toán và hoàn gói

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

### Phương thức thanh toán

- Mã dữ kiện: `DEMO-PEMA.payment.methods`.
- Giá trị chuẩn: `cash, bank_transfer, card`.

Phòng khám nhận thanh toán bằng tiền mặt, chuyển khoản và thẻ ngân hàng. Phòng khám không có hình thức trả góp. Quý khách có thể chọn hình thức thuận tiện nhất tại quầy khi thanh toán buổi lẻ hoặc gói; phòng khám không chia nhỏ gói thành nhiều lần thanh toán.

### Hóa đơn

Quý khách có thể yêu cầu xuất hóa đơn, và hóa đơn được xuất theo yêu cầu trong ngày thanh toán. Vì vậy, nếu cần hóa đơn, quý khách nên báo ngay khi thanh toán để không bị lỡ. Trợ lý có thể hướng dẫn quý khách cách yêu cầu hóa đơn nhưng không tự xuất hóa đơn; việc xuất hóa đơn do nhân viên quầy thực hiện.

### Hoàn trong 7 ngày khi chưa dùng buổi nào

- Mã dữ kiện: `DEMO-PEMA.refund.window_days`.
- Giá trị chuẩn: `7`.

Nếu yêu cầu hoàn gói trong 7 ngày kể từ ngày thanh toán và quý khách chưa dùng buổi nào, phòng khám hoàn 90% số tiền đã trả. Mốc 7 ngày tính từ ngày thanh toán. Nếu đã dùng dù chỉ một buổi, trường hợp được xử lý theo mục đề nghị rà soát bên dưới.

### Phí xử lý khi hoàn gói

- Mã dữ kiện: `DEMO-PEMA.refund.fee_percent`.
- Giá trị chuẩn: `10`.

Phí xử lý là 10% nên số tiền hoàn là 90%. Ví dụ gói MUN6 đã trả 6.000.000 đồng, chưa dùng buổi nào, hoàn trong 7 ngày: phí 600.000 đồng, hoàn 5.400.000 đồng. Phí này áp dụng cho cả hoàn trong 7 ngày và hoàn theo đề nghị rà soát, được tính trên số tiền xét hoàn.

### Đề nghị rà soát hoàn gói

Gói đã dùng từ 1 buổi không được hoàn ngay. Trợ lý lập một "đề nghị rà soát hoàn gói" cho bộ phận kế toán xem xét. Công thức: giá trị còn lại bằng giá gói đã trả trừ số buổi đã dùng nhân giá buổi lẻ hiện hành; hoàn đề xuất bằng giá trị còn lại trừ 10% phí xử lý của giá trị còn lại. Nếu giá trị còn lại không dương thì không hoàn.

### Ví dụ NAM10 đã dùng 2 buổi

NAM10 đã trả 25.000.000 đồng, dùng 2 buổi, giá buổi lẻ nám 4.000.000 đồng. Còn lại: 25.000.000 - 2 x 4.000.000 = 17.000.000 đồng. Phí 10% = 1.700.000 đồng. Hoàn đề xuất: 17.000.000 - 1.700.000 = 15.300.000 đồng. Đây chỉ là đề nghị, chưa phải khoản hoàn tiền. Con số này chỉ minh họa cách tính theo giá buổi lẻ hiện hành.

### Ví dụ HORI8 đã dùng 3 buổi

HORI8 đã trả 30.000.000 đồng, dùng 3 buổi, giá buổi lẻ Hori 4.500.000 đồng. Còn lại: 30.000.000 - 3 x 4.500.000 = 16.500.000 đồng. Phí 10% = 1.650.000 đồng. Hoàn đề xuất: 16.500.000 - 1.650.000 = 14.850.000 đồng. Kết quả cuối cùng do kế toán duyệt. Gói HORI8 chỉ dùng tại chi nhánh Hà Nội, nơi có dịch vụ laser bớt Hori.

### Thời gian hoàn tiền sau khi duyệt

- Mã dữ kiện: `DEMO-PEMA.refund.processing_days`.
- Giá trị chuẩn: `10`.

Sau khi kế toán duyệt, tiền được hoàn trong 10 ngày làm việc. Trợ lý không tự hoàn tiền và không hứa chắc số tiền hay ngày nhận; trợ lý chỉ tạo đề nghị rà soát và thông báo cho quý khách rằng kế toán sẽ xem xét.
