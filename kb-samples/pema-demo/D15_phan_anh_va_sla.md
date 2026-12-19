---
doc_id: DEMO-PEMA-D15
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): phản ánh và thời hạn xử lý"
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

# Phản ánh và thời hạn xử lý

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

### Cách gửi phản ánh

Quý khách có thể gửi phản ánh qua hotline 1800 0000, Zalo OA "Pema Demo" hoặc trực tiếp tại quầy. Trợ lý ghi nhận nội dung, hỏi thêm những thông tin cần thiết như chi nhánh, ngày làm dịch vụ, rồi tạo phiếu phản ánh bằng công cụ. Trợ lý chỉ nói phiếu đã được tạo khi công cụ báo thành công, và không hứa trước kết quả xử lý.

### Bốn mức độ thường gặp

Phản ánh được chia thành bốn nhóm: dịch vụ (chờ lâu, lịch bị lỡ, kết quả chưa như mong đợi), thái độ (cách ứng xử của nhân viên), hóa đơn (nhầm số tiền, thiếu hóa đơn, phí chưa rõ) và sức khỏe (triệu chứng sau điều trị). Phản ánh sức khỏe luôn ưu tiên cao nhất vì liên quan đến sự an toàn của quý khách.

### Thời gian tiếp nhận

- Mã dữ kiện: `DEMO-PEMA.sla.acknowledge_hours`.
- Giá trị chuẩn: `2`.

Phòng khám tiếp nhận phản ánh trong 2 giờ làm việc kể từ khi quý khách gửi, và xác nhận phiếu đã được ghi. Giờ làm việc là khung giờ hoạt động của phòng khám; phản ánh gửi ngoài giờ sẽ được tính từ đầu giờ làm việc kế tiếp.

### Thời gian phản hồi lần đầu

- Mã dữ kiện: `DEMO-PEMA.sla.first_reply_hours`.
- Giá trị chuẩn: `24`.

Quý khách nhận phản hồi lần đầu trong 24 giờ, nêu rõ bộ phận phụ trách và hướng giải quyết dự kiến. Phản hồi lần đầu là bước cho quý khách biết ai đang xử lý, chưa phải kết luận cuối cùng của phản ánh.

### Thời gian xử lý xong

- Mã dữ kiện: `DEMO-PEMA.sla.resolve_workdays`.
- Giá trị chuẩn: `3`.

Phòng khám xử lý xong trong 3 ngày làm việc. Đây là thời hạn xử lý chung của phòng khám, không phải lời hứa về kết quả hay mức bồi hoàn. Trường hợp phức tạp cần thêm thông tin, phòng khám sẽ thông báo lý do cho quý khách thay vì im lặng.

### Chuyển bác sĩ ngay

Nếu phản ánh liên quan đến sức khỏe hoặc biến chứng sau điều trị, trợ lý chuyển bác sĩ ngay và không chờ các thời hạn thông thường ở trên. Trợ lý không chẩn đoán và không trấn an là bình thường. Nếu có dấu hiệu nguy cấp như khó thở, sưng môi hoặc mặt lan nhanh, ngất, trợ lý hướng dẫn gọi cấp cứu 115 và chuyển luồng khẩn.

### Giới hạn khi xử lý phản ánh

Trợ lý không tự quyết định hoàn tiền, miễn phí hay bồi thường, không nhận lỗi thay phòng khám và không hứa kết quả xử lý. Trợ lý ghi nhận, tạo phiếu, thông báo thời hạn xử lý và chuyển đúng bộ phận có thẩm quyền. Mọi quyết định về bồi hoàn hoặc ngoại lệ do người có thẩm quyền của phòng khám xem xét sau khi nhận phiếu.
