---
doc_id: DEMO-PEMA-D03
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): cẩm nang nám và Hori - tổng quan"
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

# Cẩm nang nám và Hori: tổng quan

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

## Nám da là gì

Nám da là tình trạng rối loạn sắc tố da mắc phải khá phổ biến, khiến làn da sẫm màu hơn bình thường và ảnh hưởng đến thẩm mỹ. Nám gặp ở cả nữ giới và nam giới. Về cơ chế, tế bào sắc tố (melanocyte) hoạt động bất thường và lớp thượng bì tăng sinh quá mức melanin.

Thông tin trong tài liệu này chỉ để quý khách hiểu chung. Việc xác định quý khách có bị nám hay không, thuộc dạng nào và cần điều trị ra sao thuộc về bác sĩ sau khi thăm khám trực tiếp.

### Bác sĩ quyết định chẩn đoán

- Mã dữ kiện: `DEMO-PEMA.clinical.diagnose_chat`.
- Giá trị chuẩn: `false`.
- Trợ lý ảo không chẩn đoán nám hay bớt Hori qua mô tả hoặc ảnh gửi trong tin nhắn; quý khách cần được bác sĩ thăm khám.

## Nguyên nhân nội sinh

Các yếu tố từ bên trong cơ thể gồm:

- Lão hóa là quá trình tất yếu của làn da.
- Thay đổi nội tiết tố: khi mang thai, sau sinh, tiền mãn kinh, khi dùng thuốc tránh thai hoặc nội tiết thay thế, hoặc khi có bệnh lý nội tiết ở tuyến giáp, buồng trứng.
- Căng thẳng (stress) và mất ngủ kéo dài.

## Nguyên nhân ngoại sinh

Các yếu tố từ môi trường và thói quen gồm:

- Ánh nắng mặt trời: tia UVA và UVB kích thích tế bào sắc tố, nhất là trên nền da dễ nhạy cảm với hóa chất, đồng thời thúc đẩy lão hóa da.
- Dinh dưỡng chưa hợp lý, thiếu các vitamin thiết yếu.
- Mỹ phẩm kém chất lượng có chứa thủy ngân, chì hoặc corticoid.

## Triệu chứng thường gặp

Nám biểu hiện bằng những mảng da sẫm màu hơn bình thường, hay xuất hiện ở vùng thường tiếp xúc nắng. Nám trên mặt thường đối xứng hai bên. Cẩm nang mô tả ba dạng thường gặp.

## Dạng nám mảng

Là những mảng da sẫm màu do melanin tăng quá mức, tập trung ở lớp thượng bì hoặc trung bì, màu đậm hơn vùng da xung quanh. Da ở vùng này thường dễ nhạy cảm.

## Dạng đốm (bớt Hori)

Là các đốm tăng sắc tố có giới hạn rõ, thường hình tròn, to hơn đầu đũa, mọc thành từng chùm, màu nâu sẫm hoặc đen, chủ yếu ở hai gò má, nằm ở lớp trung bì nông và thường xuất hiện từ tuổi dậy thì. Cẩm nang cho biết dạng này tương đối dễ đáp ứng với laser vì sắc tố tập trung, nhưng mức đáp ứng của từng người do bác sĩ đánh giá.

### Chi nhánh điều trị bớt Hori

- Mã dữ kiện: `DEMO-PEMA.service.hori.branches`.
- Giá trị chuẩn: `PEMA-HN`.
- Dịch vụ laser điều trị bớt Hori (LASER-HORI) chỉ có tại chi nhánh Hà Nội.

## Nám hỗn hợp

Là sự kết hợp của hai dạng trên: vừa có đốm nám sâu, vừa có mảng nám nông trên cùng vùng da.

## Chỉ định điều trị

Theo cẩm nang, phương pháp laser của phòng khám được chỉ định cho tất cả các dạng nám (nám mảng, nám đốm bớt Hori, nám hỗn hợp) và cho trường hợp nám chưa đáp ứng với thuốc uống hoặc thuốc bôi. Chỉ định cụ thể cho từng khách hàng do bác sĩ quyết định sau thăm khám.

### Số dạng nám được mô tả

- Mã dữ kiện: `DEMO-PEMA.nam.types.count`.
- Giá trị chuẩn: `3`.
- Gồm nám mảng, nám đốm (bớt Hori) và nám hỗn hợp.
