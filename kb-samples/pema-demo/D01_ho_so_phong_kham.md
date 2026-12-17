---
doc_id: DEMO-PEMA-D01
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): hồ sơ phòng khám"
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

# Hồ sơ phòng khám Pema Clinic & Spa (demo)

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

## Giới thiệu phòng khám

Pema Clinic & Spa (bản demo giả lập) là phòng khám da liễu và chăm sóc da, cung cấp các dịch vụ tư vấn da liễu, điều trị nám, bớt Hori, tàn nhang và đồi mồi, mụn, peel da nhẹ và chăm sóc da cơ bản. Mọi buổi điều trị đều bắt đầu từ việc bác sĩ thăm khám và giải thích phương pháp, liệu trình cho khách hàng.

## Hai chi nhánh

| Mã | Chi nhánh | Địa chỉ (giả lập) |
|---|---|---|
| PEMA-HN | Hà Nội | Số 100 đường Mẫu, quận Hoàng Mai, Hà Nội |
| PEMA-HCM | TP. Hồ Chí Minh | Số 200 đường Mẫu, TP. Hồ Chí Minh |

Không phải dịch vụ nào cũng có ở cả hai chi nhánh. Laser điều trị bớt Hori và laser tàn nhang, đồi mồi chỉ thực hiện tại chi nhánh Hà Nội. Chi tiết xem danh mục dịch vụ.

## Giờ mở cửa và giờ nhận lịch

### Giờ mở cửa

- Mã dữ kiện: `DEMO-PEMA.hours.open`.
- Giá trị chuẩn: `08:00`.
- Phòng khám mở cửa từ 08:00 mỗi ngày trong tuần, kể cả cuối tuần.

### Giờ đóng cửa

- Mã dữ kiện: `DEMO-PEMA.hours.close`.
- Giá trị chuẩn: `20:00`.
- Phòng khám đóng cửa lúc 20:00 mỗi ngày. Phòng khám nghỉ từ mùng 1 đến mùng 3 Tết Âm lịch.

### Giờ nhận lịch cuối ngày

- Mã dữ kiện: `DEMO-PEMA.hours.last_booking`.
- Giá trị chuẩn: `18:30`.
- Giờ nhận lịch cuối là giờ bắt đầu của buổi muộn nhất trong ngày. Ví dụ buổi 60 phút bắt đầu lúc 18:30 sẽ kết thúc lúc 19:30.

## Kênh liên hệ và đặt lịch

Quý khách có thể đặt lịch qua ba kênh: gọi hotline, nhắn Zalo OA hoặc đến trực tiếp quầy lễ tân. Phòng khám không nhận đặt lịch qua email.

### Hotline

- Mã dữ kiện: `DEMO-PEMA.contact.hotline`.
- Giá trị chuẩn: `1800 0000`.
- Đây là số hotline giả lập của bản demo.

Zalo OA của phòng khám có tên "Pema Demo". Email liên hệ giả lập là demo@pema-demo.invalid, chỉ để liên hệ chung, không dùng để đặt lịch. Phòng khám không có website.

## Đội ngũ bác sĩ

- BS. Lê Minh An: bác sĩ da liễu, trưởng chuyên môn.
- BS. Trần Quốc Bảo: bác sĩ da liễu thẩm mỹ.

Cả hai là nhân vật hư cấu của bộ demo. Bác sĩ là người thăm khám, đánh giá tình trạng da, quyết định phương pháp và điều chỉnh buổi điều trị cho từng khách hàng.

## Nguyên tắc phục vụ

- Bác sĩ chịu trách nhiệm chẩn đoán, chỉ định và điều chỉnh thiết bị. Trợ lý ảo của phòng khám chỉ cung cấp thông tin chung, không chẩn đoán, không kê, đổi hay ngừng thuốc.
- Phòng khám không cam kết phần trăm cải thiện; kết quả phụ thuộc cơ địa và được bác sĩ đánh giá.
- Hồ sơ của khách chỉ được cung cấp cho chính khách sau khi xác thực.
- Ảnh trước và sau điều trị chỉ được sử dụng khi khách đồng ý bằng văn bản.
- Khi có triệu chứng bất thường sau điều trị, vui lòng liên hệ phòng khám để bác sĩ hỗ trợ; trường hợp nguy cấp hãy gọi cấp cứu 115.
