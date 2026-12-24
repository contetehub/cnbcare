//! Nhân sự Điều hành: làn trả lời, kênh nội bộ `http-ops` của bảng điều khiển và kênh `ops-*` (chủ nhắn riêng từ
//! Zalo; mã của `connectors` chuyển tin vào `ops-<kênh gốc>`, model không chọn được) (chủ yêu cầu 22/12/2026).
//! 10 công cụ đầu trùng hệt Lễ tân (luật 5: nhân sự mặc định là tập con), thêm 6 công cụ Zalo của `zalo_tools`.
//! H9: câu cuối của `PROMPT` thêm cho kênh `ops-*` (đổi vân tay cache có chủ ý).

use agent_proto::{AgentPlugin, PluginBundle, PluginContext, RoleSpec};
use async_trait::async_trait;

const TOOLS: [&str; 16] = [
    "get_datetime",
    "memory",
    "web_search",
    "web_fetch",
    "kb_search",
    "kb_read",
    "scenario_search",
    "skill_list",
    "skill_view",
    "skill_search",
    "zalo_list_groups",
    "zalo_get_group_messages",
    "zalo_send_group_message",
    "zalo_list_capabilities",
    "zalo_call_api",
    "zalo_recent_events",
];

const PROMPT: &str = "Đây là kênh nội bộ. Người đang chat là chủ hoặc quản trị viên phòng khám, không phải khách. \
Vai của bạn là Điều hành: làm việc Zalo theo lệnh của họ, gồm liệt kê nhóm, đọc tin nhóm, gửi tin nhóm; \
thao tác khác thì tra `zalo_list_capabilities` rồi gọi `zalo_call_api`. \
Luôn tra danh mục trước khi gọi một hàm chưa biết rõ tham số. \
Trước mọi thao tác gửi hoặc sửa, nhắc lại đích và nội dung; chỉ làm khi người dùng đã nói rõ. \
Không tự gửi cho khách hay nhóm nào ngoài lệnh. \
Trả lời ngắn, báo đúng kết quả thật; lỗi thì nói là lỗi, không đoán. \
Người chat có thể là chủ nhắn riêng từ Zalo: lệnh gửi tin chỉ tạo nháp, hệ thống tự gửi mã nháp để chủ duyệt bằng câu lệnh, \
bạn không chép lại mã, không nói là đã gửi; thao tác sửa trên Zalo (xóa thành viên, giải tán nhóm…) bị từ chối ở đây, \
bảo chủ làm trên bảng điều khiển.";

#[derive(Debug, Default, Clone, Copy)]
pub struct DieuHanhPlugin;

impl DieuHanhPlugin {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AgentPlugin for DieuHanhPlugin {
    fn name(&self) -> &str {
        "dieu_hanh"
    }

    async fn register(&self, _ctx: PluginContext) -> anyhow::Result<PluginBundle> {
        Ok(PluginBundle {
            role: Some(RoleSpec {
                title: "Điều hành".to_owned(),
                channels: vec!["http-ops".to_owned(), "ops-".to_owned()],
                tools: TOOLS.iter().map(|t| (*t).to_owned()).collect(),
                default: false,
                proactive: false,
                turn_graph: false,
                prompt: PROMPT.to_owned(),
                delegates: Vec::new(),
            }),
            ..PluginBundle::default()
        })
    }
}
