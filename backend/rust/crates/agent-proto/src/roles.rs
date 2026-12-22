//! Nhân sự ảo: mỗi plugin khai tối đa một `RoleSpec` trong `PluginBundle`.
//! Hàm thuần, không DB, không I/O; lõi chỉ đọc `role` như dữ liệu, không biết tên nhân sự nào (H1).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{valid_channel_name, ToolAudience};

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
}
