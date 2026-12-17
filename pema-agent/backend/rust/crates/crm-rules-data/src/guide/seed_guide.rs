//! Embedded synthetic staff guide articles and idempotent seeder (`clinic.guide_article`).
//!
//! Ported 1:1 from `pema/clinic/actions/seed_guide.py`.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crm_contracts::guide::GUIDE_TAG;
use crm_contracts::DomainResult;

use crate::audit::{db_error, read_installation_clinic_id};

/// One embedded guide article seeded into `clinic.guide_article`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideSeedArticle {
    pub id: &'static str,
    pub title: &'static str,
    pub topic: &'static str,
    pub body: &'static str,
}

/// The three synthetic demo articles from `seed_guide.py` (verbatim Markdown).
pub const ARTICLES: &[GuideSeedArticle] = &[
    GuideSeedArticle {
        id: "guide-bat-dau-theo-vai-tro",
        title: "Bắt đầu theo vai trò",
        topic: "Tất cả",
        body: "Biết nơi bắt đầu và người nhận bàn giao tiếp theo. Mỗi bộ phận làm việc trên cùng hành trình của người bệnh, với mục tiêu và điểm kiểm tra riêng.\n\n\
## Cách thực hiện\n\n\
1. **Lễ tân:** tìm đúng hồ sơ ở **Tìm bệnh nhân**, xếp lịch phù hợp, xác nhận hoặc check-in khi người bệnh đến.\n\
2. **Bác sĩ:** mở Patient 360, xem lịch sử, cảnh báo và phản hồi, rồi ghi nhận và duyệt hướng dẫn.\n\
3. **Chăm sóc khách hàng:** mở **Hôm nay** để xử lý việc đến hạn, ghi kết quả liên hệ, chuyển bác sĩ khi cần.\n\
4. **Quản lý và chủ phòng khám:** xem **Vòng đời khách hàng** và các màn quản trị agent.\n\n\
## Thông tin đi tiếp như thế nào?\n\n\
Mỗi lần bàn giao cần rõ ba điều: ai phụ trách, việc nào đã xong và bước tiếp theo là gì. Có lịch hẹn không có nghĩa đã điều trị; đã thu tiền không có nghĩa đã hoàn tất chăm sóc.\n\n\
## Điểm cần nhớ\n\n\
- Hệ thống không tự gửi tin cho người bệnh: nhân viên liên hệ và ghi lại kết quả.\n\
- Nội dung này là dữ liệu mẫu; không nhập hồ sơ người bệnh thật khi thử.\n",
    },
    GuideSeedArticle {
        id: "guide-cskh-viec-hom-nay",
        title: "CSKH chủ động: xử lý việc hôm nay",
        topic: "CSKH",
        body: "Đúng người, đúng việc, đúng mốc chăm sóc. Hệ thống tạo việc từ quy tắc chăm sóc; nhân viên là người liên hệ và ghi lại kết quả.\n\n\
## Cách thực hiện\n\n\
1. Mở **Hôm nay**. Lọc theo trạng thái, kênh, nhóm chăm sóc hoặc bật **Của tôi**.\n\
2. Mở một việc, đọc lý do, liệu trình còn lại và ngày dự kiến quay lại trước khi liên hệ.\n\
3. Chọn kênh (gọi điện, Zalo, SMS hoặc ghi chú nội bộ), chọn kết quả và ghi nội dung đã trao đổi.\n\
4. Không nghe máy, gọi lại hoặc đang bận: bắt buộc chọn ngày giờ liên hệ tiếp theo; việc chuyển sang trạng thái hẹn lại.\n\
5. Đồng ý đặt lịch: điền lịch ngay trong cùng bước lưu. Chưa lưu được lịch thì việc chưa hoàn tất.\n\
6. Có phản hồi sau điều trị hoặc khiếu nại: chọn kết quả tương ứng để chuyển sang bác sĩ xem.\n\n\
## Thông tin đi tiếp như thế nào?\n\n\
Kết quả liên hệ là ghi nhận nội bộ. Hệ thống không tự gửi lời khuyên y khoa. Tin nhắn cho khách do nhân viên gửi, rồi ghi lại kết quả.\n\n\
## Điểm cần nhớ\n\n\
- Khách đã từ chối quảng bá thì không nhận tin kết nối lại hoặc quảng bá; sinh nhật không bao giờ tự động gửi.\n\
- Xem nhóm khách theo vòng đời ở **Vòng đời khách hàng**.\n",
    },
    GuideSeedArticle {
        id: "guide-ho-so-patient-360",
        title: "Hồ sơ và Patient 360",
        topic: "Bác sĩ",
        body: "Đọc bối cảnh trước khi ghi thêm một sự kiện. Danh sách giúp tìm đúng người; Patient 360 cho biết người đó đang ở đâu trong quá trình chăm sóc.\n\n\
## Cách thực hiện\n\n\
1. Vào **Tìm bệnh nhân**, tìm bằng tên hoặc mã hồ sơ. Ô tìm kiếm ở thanh trên cũng mở cùng danh sách.\n\
2. Mở hồ sơ để kiểm tra thông tin nhận diện, lần khám gần nhất, ngày dự kiến quay lại và số buổi còn lại.\n\
3. Đọc các việc chăm sóc đang mở, lịch hẹn, liệu trình và dòng thời gian trước khi quyết định bước tiếp theo.\n\
4. Xem hội thoại và các đồng ý của khách; ảnh chỉ được dùng khi khách đã đồng ý.\n\n\
## Thông tin đi tiếp như thế nào?\n\n\
Lịch sử cho biết điều gì đã được ghi nhận và bởi ai. Tiến độ số buổi chỉ là số buổi đã hoàn tất, không phải tỷ lệ cải thiện của da.\n\n\
## Điểm cần nhớ\n\n\
- Bác sĩ chỉ mở hồ sơ mình phụ trách hoặc có lịch hẹn của mình.\n\
- Trợ lý chỉ soạn nháp; bác sĩ xem, sửa và duyệt, không có chẩn đoán tự động.\n",
    },
];

/// Insert the embedded guide articles missing for `clinic_id` inside an open transaction.
pub async fn seed_guide_articles_tx(
    tx: &mut Transaction<'_, Postgres>,
    clinic_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let mut inserted = 0u64;
    for article in ARTICLES {
        let tags = vec![GUIDE_TAG.to_string(), article.topic.to_string()];
        let res = sqlx::query(
            "INSERT INTO clinic.guide_article (clinic_id, id, title, body, tags) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (clinic_id, id) DO NOTHING",
        )
        .bind(clinic_id)
        .bind(article.id)
        .bind(article.title)
        .bind(article.body)
        .bind(&tags)
        .execute(&mut **tx)
        .await?;
        inserted += res.rows_affected();
    }
    Ok(inserted)
}

/// Insert embedded guide articles missing for a specific `clinic_id`; returns inserted row count.
pub async fn seed_guide_articles_for_clinic(pool: &PgPool, clinic_id: Uuid) -> DomainResult<u64> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let inserted = seed_guide_articles_tx(&mut tx, clinic_id)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(inserted)
}

/// Insert embedded guide articles missing for the installation's clinic (`ctx.the_clinic_id()`).
pub async fn seed_guide_articles(pool: &PgPool) -> DomainResult<u64> {
    let clinic_id = read_installation_clinic_id(pool).await.map_err(db_error)?;
    seed_guide_articles_for_clinic(pool, clinic_id).await
}
