//! Plugin nhân sự ảo: mỗi plugin chỉ khai một `RoleSpec`, không công cụ, không mục lời nhắc.
//! Tên công cụ của plugin khác chỉ ghi theo tên trong `role.tools` (ngoại lệ H1 cho plugin nhân sự).

mod dieu_hanh;
mod le_tan;

pub use dieu_hanh::DieuHanhPlugin;
pub use le_tan::LeTanPlugin;
