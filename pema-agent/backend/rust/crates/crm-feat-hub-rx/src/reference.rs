//! Suggested diagnoses and the made-up sample prescription.

use std::sync::OnceLock;

use crm_contracts::common::now_vn;
use crm_contracts::errors::{DomainError, DomainResult};
use crm_domain::orders::normalize;
use crm_hub_types::{HubRxDiagnosis, HubRxPayload};
use serde_json::json;
use uuid::Uuid;

use crate::validate;

const DIAGNOSES_JSON: &str = include_str!("diagnoses.json");

fn all_diagnoses() -> &'static [HubRxDiagnosis] {
    static DIAGNOSES: OnceLock<Vec<HubRxDiagnosis>> = OnceLock::new();
    DIAGNOSES.get_or_init(|| {
        serde_json::from_str(DIAGNOSES_JSON).unwrap_or_else(|err| {
            tracing::error!(error = %err, "bundled diagnoses.json is not readable");
            Vec::new()
        })
    })
}

/// Diagnoses whose code or name contains `query`, whatever its accents and case; all when empty.
pub fn find_diagnoses(query: &str) -> Vec<HubRxDiagnosis> {
    let wanted = normalize(query);
    all_diagnoses()
        .iter()
        .filter(|item| {
            normalize(&item.code).contains(&wanted) || normalize(&item.name).contains(&wanted)
        })
        .cloned()
        .collect()
}

/// A made-up prescription to try the form with; its code is new on every call.
pub fn sample() -> DomainResult<HubRxPayload> {
    let random = Uuid::new_v4().simple().to_string().to_uppercase();
    let value = json!({
        "loai_don_thuoc": "c",
        "ma_don_thuoc": format!("MAU{}", &random[..11]),
        "ho_ten_benh_nhan": "Người Bệnh Mẫu",
        "ngay_sinh_benh_nhan": "01/01/1990",
        "gioi_tinh": 2,
        "dia_chi": "Số 1 Đường Mẫu, Phường Mẫu, Tỉnh Mẫu",
        "chan_doan": [{
            "ma_chan_doan": "L70.0",
            "ten_chan_doan": "Trứng cá thông thường",
            "ket_luan": "Mụn trứng cá thông thường.",
        }],
        "hinh_thuc_dieu_tri": 1,
        "thong_tin_don_thuoc": [
            {
                "ma_thuoc": "ITEM-DEMO-01",
                "biet_duoc": "Hoạt chất giả lập A",
                "ten_thuoc": "Thuốc giả lập A",
                "don_vi_tinh": "Viên",
                "so_luong": 14,
                "cach_dung": "Dữ liệu mẫu, không dùng để điều trị.",
            },
            {
                "ma_thuoc": "ITEM-DEMO-02",
                "biet_duoc": "Hoạt chất giả lập B",
                "ten_thuoc": "Thuốc giả lập B",
                "don_vi_tinh": "Tuýp",
                "so_luong": 1,
                "cach_dung": "Dữ liệu mẫu, không dùng để điều trị.",
            },
        ],
        "luu_y": "Đơn mẫu để thử màn hình.",
        "loi_dan": "Đơn mẫu, không có giá trị sử dụng.",
        "ngay_gio_ke_don": now_vn().format("%Y-%m-%d %H:%M:%S").to_string(),
        "ngay_tai_kham": 14,
    });
    validate::check(&value)
        .map(|checked| checked.payload)
        .map_err(|errors| {
            tracing::error!(count = errors.len(), "the sample prescription breaks its own rules");
            DomainError::internal("Không tạo được đơn mẫu.")
        })
}
