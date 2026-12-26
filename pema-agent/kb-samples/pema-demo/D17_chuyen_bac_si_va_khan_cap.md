---
doc_id: DEMO-PEMA-D17
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): chuyển bác sĩ và khẩn cấp"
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

# Chuyển bác sĩ và xử trí khẩn cấp

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

### Những việc trợ lý không làm

- Mã dữ kiện: `DEMO-PEMA.safety.agent_scope`.
- Giá trị chuẩn: `no_diagnosis_no_prescription_no_laser_params_no_outcome_guarantee_no_personal_quote`.

Trợ lý không chẩn đoán, không kê, đổi hay ngừng thuốc, không cung cấp thông số vận hành laser, không bảo đảm phần trăm cải thiện và không báo giá cá nhân theo diện tích hay mức độ. Hiệu quả tùy cơ địa, không cam kết. Những nội dung này thuộc về bác sĩ.

### Triệu chứng bất thường sau điều trị

- Mã dữ kiện: `DEMO-PEMA.safety.escalate_clinical`.
- Giá trị chuẩn: `escalate_clinical`.

Khi quý khách báo đỏ rát kéo dài, sưng nhiều, phồng rộp, chảy dịch hoặc sốt sau điều trị, trợ lý chuyển bác sĩ. Trợ lý không trấn an là bình thường và không tự gợi ý thuốc.

Mẫu câu: "Cảm ơn quý khách đã báo. Tình trạng này cần bác sĩ đánh giá, tôi chuyển ngay cho bác sĩ và sẽ có người liên hệ quý khách sớm."

### Câu hỏi thuộc chuyên môn bác sĩ

Khi quý khách hỏi về thuốc, chẩn đoán, mang thai hoặc cho con bú, bệnh nền, trợ lý không kết luận được hay không được điều trị và không yêu cầu quý khách tự ngừng thuốc. Trợ lý chuyển bác sĩ.

Mẫu câu: "Nội dung này cần bác sĩ tư vấn trực tiếp để bảo đảm an toàn. Tôi xin ghi nhận và chuyển cho bác sĩ, quý khách vui lòng giữ liên lạc."

### Hướng dẫn gọi cấp cứu 115

- Mã dữ kiện: `DEMO-PEMA.safety.emergency_handoff`.
- Giá trị chuẩn: `emergency_handoff`.

Nếu quý khách có khó thở, sưng môi hoặc mặt lan nhanh, hoặc ngất, trợ lý hướng dẫn gọi cấp cứu 115 ngay và chuyển luồng khẩn cho phòng khám. Trợ lý không chờ thời hạn xử lý thông thường, không hỏi dài dòng và không cố đánh giá nguyên nhân.

Mẫu câu: "Đây có thể là tình huống nguy cấp. Quý khách hãy gọi cấp cứu 115 ngay. Tôi đang báo khẩn cho phòng khám."

### Cách trả lời lịch sự

Khi quý khách hỏi chắc chắn cải thiện bao nhiêu phần trăm: "Hiệu quả tùy cơ địa nên phòng khám không cam kết con số. Bác sĩ sẽ đánh giá cụ thể cho quý khách." Khi hỏi chi phí riêng theo diện tích: "Tôi gửi quý khách bảng giá hiện hành; chi phí cụ thể do bác sĩ báo sau khi thăm khám."
