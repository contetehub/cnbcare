---
doc_id: DEMO-PEMA-D09
tenant_id: DEMO-PEMA
title: "Pema Clinic & Spa (demo): khuyến mại quý 4/2026"
version: "2.0"
status: active
effective_from: "2026-10-01"
effective_to: "2026-12-31"
language: vi
source_type: synthetic
data_classification: demo_only
ingest_role: kb
audience: patient
---

# Khuyến mại quý 4/2026

> DỮ LIỆU GIẢ LẬP. Pema Clinic & Spa (bản demo) là phòng khám giả lập cho thử nghiệm kỹ thuật. Không áp dụng cho người thật.

Hiện có hai chương trình: PROMO-THU2026 (giảm 10% cho hai gói) và PROMO-GIOITHIEU (giới thiệu bạn). Hai chương trình không cộng dồn, quý khách chỉ chọn một.

## PROMO-THU2026

### Nội dung và thời gian của PROMO-THU2026

PROMO-THU2026 giảm 10% giá niêm yết cho gói NAM10 và gói HORI8. Áp dụng cho gói mua từ ngày 01/10/2026 đến hết ngày 31/12/2026. Sang ngày 01/01/2027 chương trình kết thúc và giá quay về giá niêm yết. Chương trình không cộng dồn với ưu đãi khác.

### Giá gói NAM10 sau ưu đãi

- Mã dữ kiện: `DEMO-PEMA.promo.nam_package10_after_vnd`.
- Giá trị chuẩn: `22500000`.
- Giá niêm yết 25.000.000 đồng giảm 10%: 25.000.000 x 0,9 = 22.500.000 đồng.

### Giá gói HORI8 sau ưu đãi

- Mã dữ kiện: `DEMO-PEMA.promo.hori_package8_after_vnd`.
- Giá trị chuẩn: `27000000`.
- Giá niêm yết 30.000.000 đồng giảm 10%: 30.000.000 x 0,9 = 27.000.000 đồng.

### Những gì PROMO-THU2026 không áp dụng

Chương trình không áp dụng cho buổi lẻ (mọi dịch vụ), gói MUN6, lần tư vấn và sản phẩm mang về. Các khoản này tính theo giá niêm yết trong bảng giá hiện hành.

## PROMO-GIOITHIEU

### Giới thiệu bạn

Người giới thiệu và người được giới thiệu mỗi người được giảm 500.000 đồng trên lần mua gói đầu tiên của mình. PROMO-GIOITHIEU không cộng dồn với PROMO-THU2026: khi mua gói NAM10 hoặc HORI8, quý khách chọn một trong hai ưu đãi. PROMO-GIOITHIEU không có ngày kết thúc cố định và áp dụng đến khi phòng khám thông báo ngừng.

## Ví dụ tính một đơn

### Ví dụ mua gói NAM10 kèm một sản phẩm

Quý khách đăng ký gói NAM10 ngày 15/10/2026 ngay trong ngày tư vấn nên không mất phí tư vấn 200.000 đồng. Áp dụng PROMO-THU2026: 25.000.000 x 0,9 = 22.500.000 đồng. Quý khách mua thêm một tuýp Cicaderm Cream 40 ml giá 715.000 đồng; sản phẩm không được giảm. Tổng thanh toán: 22.500.000 + 715.000 = 23.215.000 đồng.

### Ví dụ chọn giữa hai ưu đãi

Với gói NAM10, PROMO-THU2026 giúp tiết kiệm 2.500.000 đồng (còn 22.500.000), còn PROMO-GIOITHIEU giúp tiết kiệm 500.000 đồng (còn 24.500.000). Chỉ được chọn một. Ưu đãi nào còn hiệu lực và phù hợp với đơn hàng sẽ được nhân viên xác nhận khi thanh toán.
