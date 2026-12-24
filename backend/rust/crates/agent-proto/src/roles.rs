//! Nhân sự ảo: mỗi plugin khai tối đa một `RoleSpec` trong `PluginBundle`.
//! Hàm thuần, không DB, không I/O; lõi chỉ đọc `role` như dữ liệu, không biết tên nhân sự nào (H1).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{valid_channel_name, ToolAudience};

/// Một cấp dưới được phép nhận việc: nhân sự và kênh nội bộ mà lượt con chạy trên đó.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleDelegate {
    /// Tên plugin nhân sự nhận việc.
    pub role: String,
    /// Tên kênh đầy đủ (không phải tiền tố) của lượt con.
    pub channel: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleSpec {
    pub title: String,
    #[serde(default)]
    pub channels: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub proactive: bool,
    #[serde(default)]
    pub turn_graph: bool,
    #[serde(default)]
    pub prompt: String,
    /// Cấp dưới nhân sự này được giao việc; rỗng thì không giao cho ai.
    #[serde(default)]
    pub delegates: Vec<RoleDelegate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleEntry {
    pub plugin: String,
    pub spec: RoleSpec,
}

#[derive(Debug, Clone, Default)]
pub struct RoleTable {
    pub entries: Vec<RoleEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleError(pub String);

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RoleError {}

fn err(msg: String) -> RoleError {
    RoleError(msg)
}

fn lane_name(proactive: bool) -> &'static str {
    if proactive { "chủ động" } else { "trả lời khách" }
}

impl RoleSpec {
    /// Tầng 1: kiểm hình dạng trong một plugin.
    pub fn check_shape(&self, plugin: &str) -> Result<(), RoleError> {
        if self.title.trim().is_empty() {
            return Err(err(format!("nhân sự {plugin}: thiếu title")));
        }
        for p in &self.channels {
            if !valid_channel_name(p) {
                return Err(err(format!("nhân sự {plugin}: tiền tố kênh {p:?} không hợp lệ")));
            }
        }
        for list in [&self.channels, &self.tools] {
            let mut seen = BTreeSet::new();
            for p in list {
                if !seen.insert(p.as_str()) {
                    return Err(err(format!("nhân sự {plugin}: {p} ghi hai lần")));
                }
            }
        }
        Ok(())
    }

    /// Ghi đè `channels`/`tools` từ bảng `role` trong cấu hình plugin; chỉ đổi khi cả bảng hợp lệ.
    pub fn apply_overrides(
        &mut self,
        plugin: &str,
        role_cfg: Option<&Value>,
    ) -> Result<(), RoleError> {
        let map = match role_cfg {
            None | Some(Value::Null) => return Ok(()),
            Some(Value::Object(map)) => map,
            Some(_) => return Err(err(format!("nhân sự {plugin}: role phải là bảng"))),
        };
        let mut channels = None;
        let mut tools = None;
        for (k, v) in map {
            let slot = match k.as_str() {
                "channels" => &mut channels,
                "tools" => &mut tools,
                _ => {
                    return Err(err(format!(
                        "nhân sự {plugin}: không ghi đè được {k}; chỉ channels, tools"
                    )))
                }
            };
            let list = v
                .as_array()
                .and_then(|items| {
                    items
                        .iter()
                        .map(|i| i.as_str().map(str::to_owned))
                        .collect::<Option<Vec<String>>>()
                })
                .ok_or_else(|| err(format!("nhân sự {plugin}: role.{k} phải là danh sách chuỗi")))?;
            *slot = Some(list);
        }
        if let Some(c) = channels {
            self.channels = c;
        }
        if let Some(t) = tools {
            self.tools = t;
        }
        Ok(())
    }
}

/// Tầng 2: kiểm chéo mọi nhân sự đang bật (luật 2–6; luật 1 `requires` do host kiểm).
pub fn check_roles(
    entries: Vec<RoleEntry>,
    known_tools: &BTreeSet<String>,
    has_cases: bool,
    require_roles: bool,
) -> Result<RoleTable, RoleError> {
    // Luật 2: công cụ phải tồn tại.
    for e in &entries {
        if let Some(tool) = e.spec.tools.iter().find(|t| !known_tools.contains(*t)) {
            return Err(err(format!(
                "nhân sự {} được cấp công cụ {tool} nhưng không có công cụ nào tên đó; bật plugin cung cấp nó hoặc bỏ tên này",
                e.plugin
            )));
        }
    }

    for proactive in [false, true] {
        let lane: Vec<&RoleEntry> = entries.iter().filter(|e| e.spec.proactive == proactive).collect();
        if lane.is_empty() {
            continue;
        }

        // Luật 3: không hai nhân sự cùng làn trùng hệt một tiền tố.
        let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
        for e in &lane {
            for p in &e.spec.channels {
                match owner.get(p.as_str()) {
                    Some(a) if *a != e.plugin => {
                        return Err(err(format!("tiền tố kênh {p} có ở cả {a} và {}", e.plugin)));
                    }
                    _ => {
                        owner.insert(p, &e.plugin);
                    }
                }
            }
        }

        // Luật 4: đúng một nhân sự mặc định mỗi làn.
        let defaults: Vec<&str> = lane.iter().filter(|e| e.spec.default).map(|e| e.plugin.as_str()).collect();
        if defaults.len() != 1 {
            let list = if defaults.is_empty() { "không có".to_owned() } else { defaults.join(", ") };
            return Err(err(format!(
                "làn {} cần đúng một nhân sự mặc định, đang có {}: {list}",
                lane_name(proactive),
                defaults.len()
            )));
        }

        // Luật 5: mặc định ít quyền nhất (tập con công cụ của mọi nhân sự khác cùng làn).
        let d = lane.iter().find(|e| e.spec.default).expect("đúng một mặc định");
        for other in lane.iter().filter(|e| e.plugin != d.plugin) {
            if let Some(tool) = d.spec.tools.iter().find(|t| !other.spec.tools.contains(*t)) {
                return Err(err(format!(
                    "nhân sự mặc định {} có công cụ {tool} mà {} không có; nhân sự mặc định phải ít quyền nhất",
                    d.plugin, other.plugin
                )));
            }
        }
    }

    // Luật 6: hồ sơ bắt buộc có nhân sự.
    if require_roles {
        let has_lane = |proactive: bool| entries.iter().any(|e| e.spec.proactive == proactive);
        for (proactive, needed) in [(false, true), (true, has_cases)] {
            if needed && !has_lane(proactive) {
                return Err(err(format!(
                    "hồ sơ bắt buộc có nhân sự nhưng làn {} chưa có; bật plugin nhân sự hoặc đặt require_roles = false",
                    lane_name(proactive)
                )));
            }
        }
    }

    Ok(RoleTable { entries })
}

/// Luật 7: công cụ nội bộ chỉ nằm ở nhân sự nội bộ. Gọi sau `check_roles`.
pub fn check_tool_audience(
    table: &RoleTable,
    audience: &BTreeMap<String, ToolAudience>,
) -> Result<(), RoleError> {
    let internal: Vec<&str> = audience
        .iter()
        .filter(|(_, a)| **a == ToolAudience::Internal)
        .map(|(t, _)| t.as_str())
        .collect();
    let Some(first) = internal.first() else {
        return Ok(());
    };

    // Làn không có nhân sự thì lượt của làn đó mở mọi công cụ.
    for proactive in [false, true] {
        if !table.entries.iter().any(|e| e.spec.proactive == proactive) {
            return Err(err(format!(
                "công cụ nội bộ {first} cần nhân sự ở cả hai làn; làn {} chưa có nhân sự nên lượt của làn đó mở mọi công cụ",
                lane_name(proactive)
            )));
        }
    }

    for t in &internal {
        for e in &table.entries {
            if !e.spec.tools.iter().any(|x| x == t) {
                continue;
            }
            let reason = if e.spec.default {
                Some("mặc định")
            } else if e.spec.proactive {
                Some("chủ động")
            } else if e.spec.channels.is_empty() {
                Some("không khai kênh")
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(err(format!(
                    "nhân sự {} ({reason}) được cấp công cụ nội bộ {t}; chỉ nhân sự không mặc định, không chủ động, có khai kênh mới được cầm",
                    e.plugin
                )));
            }
        }
    }

    Ok(())
}

/// Luật 8: danh sách cấp dưới phải khép kín và chỉ sâu một tầng. Gọi sau `check_tool_audience`.
pub fn check_delegates(table: &RoleTable) -> Result<(), RoleError> {
    for e in table.entries.iter().filter(|e| !e.spec.delegates.is_empty()) {
        let boss = e.plugin.as_str();

        // (1) Người giao là nhân sự nội bộ có kênh riêng.
        let reason = if e.spec.default {
            Some("mặc định")
        } else if e.spec.proactive {
            Some("chủ động")
        } else if e.spec.channels.is_empty() {
            Some("không khai kênh")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(err(format!(
                "nhân sự {boss} ({reason}) có khai cấp dưới; chỉ nhân sự không mặc định, không chủ động, có khai kênh mới được giao việc"
            )));
        }

        // (2) Không ghi trùng cấp dưới hay kênh con.
        let mut roles = BTreeSet::new();
        let mut channels = BTreeSet::new();
        for d in &e.spec.delegates {
            if !roles.insert(d.role.as_str()) {
                return Err(err(format!("nhân sự {boss}: cấp dưới {} ghi hai lần", d.role)));
            }
            if !channels.insert(d.channel.as_str()) {
                return Err(err(format!("nhân sự {boss}: kênh giao việc {} ghi hai lần", d.channel)));
            }
        }

        for d in &e.spec.delegates {
            // (3) Không tự giao cho mình.
            if d.role == boss {
                return Err(err(format!("nhân sự {boss}: không được khai chính mình làm cấp dưới")));
            }

            // (4) Người nhận phải có ở làn trả lời.
            let Some(target) = table.entries.iter().find(|t| t.plugin == d.role && !t.spec.proactive) else {
                return Err(err(format!(
                    "nhân sự {boss} khai cấp dưới {} nhưng làn {} không có nhân sự nào tên đó; bật plugin nhân sự đó hoặc bỏ tên này",
                    d.role,
                    lane_name(false)
                )));
            };

            // (5) Độ sâu đúng một tầng nên không có vòng giao việc.
            if !target.spec.delegates.is_empty() {
                return Err(err(format!(
                    "nhân sự {boss} khai cấp dưới {} nhưng {} cũng có cấp dưới; chỉ được giao việc một tầng",
                    d.role, d.role
                )));
            }

            // (6) Tên kênh con đúng dạng.
            if !valid_channel_name(&d.channel) {
                return Err(err(format!(
                    "nhân sự {boss}: kênh giao việc {:?} cho {} không hợp lệ",
                    d.channel, d.role
                )));
            }

            // (7) Kênh con không được là kênh mở được từ cổng.
            if table.has_exact_channel(&d.channel) {
                return Err(err(format!(
                    "nhân sự {boss}: kênh giao việc {} cho {} trùng kênh một nhân sự đã khai; kênh giao việc phải là tên riêng",
                    d.channel, d.role
                )));
            }

            // (8) Kênh con phải ra đúng người nhận.
            let picked = table.pick(&d.channel, false).map(|t| t.plugin.as_str());
            if picked != Some(d.role.as_str()) {
                return Err(err(format!(
                    "nhân sự {boss}: kênh giao việc {} ra nhân sự {} chứ không phải {}",
                    d.channel,
                    picked.unwrap_or("không có"),
                    d.role
                )));
            }
        }
    }

    Ok(())
}

impl RoleTable {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Chọn nhân sự cho một lượt: tiền tố dài nhất thắng, không khớp thì lấy mặc định của làn,
    /// làn rỗng trả `None` (chế độ cũ).
    pub fn pick(&self, channel: &str, proactive: bool) -> Option<&RoleEntry> {
        let lane = || self.entries.iter().filter(move |e| e.spec.proactive == proactive);
        lane()
            .filter_map(|e| {
                e.spec
                    .channels
                    .iter()
                    .filter(|p| channel.starts_with(p.as_str()))
                    .map(String::len)
                    .max()
                    .map(|len| (len, e))
            })
            .max_by_key(|(len, _)| *len)
            .map(|(_, e)| e)
            .or_else(|| lane().find(|e| e.spec.default))
    }

    /// Đúng khi có nhân sự khai một kênh bằng đúng chuỗi `channel` (so bằng, không so tiền tố).
    pub fn has_exact_channel(&self, channel: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.spec.channels.iter().any(|p| p == channel))
    }

    /// Cấp dưới `role` của nhân sự phục vụ `parent_channel` ở làn trả lời, kèm mục khai của nó.
    /// `None` khi không khai, hoặc khi kênh con không còn ra đúng nhân sự đó.
    pub fn delegate_of(&self, parent_channel: &str, role: &str) -> Option<(&RoleEntry, &RoleDelegate)> {
        let parent = self.pick(parent_channel, false)?;
        let d = parent.spec.delegates.iter().find(|d| d.role == role)?;
        let entry = self.pick(&d.channel, false)?;
        (entry.plugin == role).then_some((entry, d))
    }
}
