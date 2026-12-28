//! 命令模块：分组页签、命令块、文本块导入与旧版备份导入。
//!
//! 持久化文档键为 `commands`，JSON 结构与 Web 版 `CommandService` 的
//! `StoredCommandState` 对齐：
//! `{ "version": 1, "updatedAt": "...", "tabs": [...], "commands": [...] }`。

use std::collections::HashMap;

use cpui::Ui;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage;
use crate::ui_kit;
use crate::util::*;

/// 命令分组。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CommandTab {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for CommandTab {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// 命令记录：`lines` 对应 Web 版 `CommandRecord.lines`，旧版备份里叫 `commands`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CommandRecord {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub title: String,
    #[serde(deserialize_with = "de_string")]
    pub description: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub lines: Vec<String>,
    #[serde(deserialize_with = "de_string")]
    pub tab_id: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub tags: Vec<String>,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for CommandRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            description: String::new(),
            lines: Vec::new(),
            tab_id: String::new(),
            tags: Vec::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// 落盘文档结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CommandsDocument {
    pub version: u32,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
    pub tabs: Vec<CommandTab>,
    pub commands: Vec<CommandRecord>,
}

impl Default for CommandsDocument {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: String::new(),
            tabs: Vec::new(),
            commands: Vec::new(),
        }
    }
}

/// 命令模块内存状态。
pub(crate) struct CommandsState {
    pub doc: CommandsDocument,
}

fn default_tab(timestamp: &str) -> CommandTab {
    CommandTab {
        id: DEFAULT_TAB_ID.to_string(),
        name: "默认分组".to_string(),
        order: 0,
        created_at: timestamp.to_string(),
        updated_at: timestamp.to_string(),
    }
}

/// 与 Web 版 `normalizeState` 同规则的归一化：兜底默认分组、清洗文本、排序。
fn normalize(mut doc: CommandsDocument) -> CommandsDocument {
    let timestamp = if doc.updated_at.is_empty() {
        now_iso()
    } else {
        doc.updated_at.clone()
    };

    let mut tabs: Vec<CommandTab> = Vec::new();
    let mut tab_index: HashMap<String, usize> = HashMap::new();
    for tab in doc.tabs.drain(..) {
        if tab.id.is_empty() {
            continue;
        }
        let name = sanitize_text(&tab.name);
        let cleaned = CommandTab {
            id: tab.id,
            name: if name.is_empty() {
                "未命名分组".to_string()
            } else {
                name
            },
            order: tab.order,
            created_at: if tab.created_at.is_empty() {
                timestamp.clone()
            } else {
                tab.created_at
            },
            updated_at: if tab.updated_at.is_empty() {
                timestamp.clone()
            } else {
                tab.updated_at
            },
        };
        if let Some(&index) = tab_index.get(&cleaned.id) {
            tabs[index] = cleaned;
        } else {
            tab_index.insert(cleaned.id.clone(), tabs.len());
            tabs.push(cleaned);
        }
    }
    if !tab_index.contains_key(DEFAULT_TAB_ID) {
        tab_index.insert(DEFAULT_TAB_ID.to_string(), tabs.len());
        tabs.push(default_tab(&timestamp));
    }
    tabs.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });
    let tab_order: HashMap<String, usize> = tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| (tab.id.clone(), index))
        .collect();

    let mut commands: Vec<CommandRecord> = doc
        .commands
        .drain(..)
        .filter(|command| !command.id.is_empty())
        .map(|command| {
            let title = sanitize_text(&command.title);
            CommandRecord {
                id: command.id,
                title: if title.is_empty() {
                    "未命名命令".to_string()
                } else {
                    title
                },
                description: sanitize_text(&command.description),
                lines: command
                    .lines
                    .iter()
                    .map(|line| sanitize_text(line))
                    .filter(|line| !line.is_empty())
                    .collect(),
                tab_id: if tab_order.contains_key(&command.tab_id) {
                    command.tab_id
                } else {
                    DEFAULT_TAB_ID.to_string()
                },
                tags: sanitize_tags(&command.tags),
                order: command.order,
                created_at: if command.created_at.is_empty() {
                    timestamp.clone()
                } else {
                    command.created_at
                },
                updated_at: if command.updated_at.is_empty() {
                    timestamp.clone()
                } else {
                    command.updated_at
                },
            }
        })
        .collect();
    sort_commands(&mut commands, &tab_order);

    CommandsDocument {
        version: 1,
        updated_at: timestamp,
        tabs,
        commands,
    }
}

fn sort_commands(commands: &mut [CommandRecord], tab_order: &HashMap<String, usize>) {
    commands.sort_by(|left, right| {
        let left_tab = tab_order.get(&left.tab_id).copied().unwrap_or(usize::MAX);
        let right_tab = tab_order.get(&right.tab_id).copied().unwrap_or(usize::MAX);
        left_tab
            .cmp(&right_tab)
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.created_at.cmp(&right.created_at))
    });
}

/// 命令编辑表单草稿。
#[derive(Debug, Clone, Default)]
pub(crate) struct CommandDraft {
    pub id: Option<String>,
    pub title: String,
    pub description: String,
    pub tab_id: String,
    pub tags: String,
    pub lines: String,
}

impl CommandsState {
    /// 从 `app_documents` 的 `commands` 文档加载；缺失时返回默认状态。
    pub fn load(raw: Option<&str>) -> Result<Self, String> {
        let doc = match raw {
            Some(text) => serde_json::from_str::<CommandsDocument>(text)
                .map_err(|error| format!("解析 commands 文档失败：{error}"))?,
            None => CommandsDocument::default(),
        };
        Ok(Self {
            doc: normalize(doc),
        })
    }

    pub fn save(&self, db: &Connection) -> Result<(), String> {
        storage::write_document(db, storage::KEY_COMMANDS, &self.doc)
    }

    pub fn tab_name(&self, tab_id: &str) -> String {
        self.doc
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.name.clone())
            .unwrap_or_else(|| "未分组".to_string())
    }

    pub fn commands_in_tab(&self, tab_id: &str) -> Vec<&CommandRecord> {
        self.doc
            .commands
            .iter()
            .filter(|command| command.tab_id == tab_id)
            .collect()
    }

    pub fn find_command(&self, id: &str) -> Option<&CommandRecord> {
        self.doc.commands.iter().find(|command| command.id == id)
    }

    pub fn save_tab(&mut self, id: Option<&str>, name: &str) -> Result<String, String> {
        let name = sanitize_text(name);
        if name.is_empty() {
            return Err("分组名称不能为空".to_string());
        }
        let timestamp = now_iso();
        if let Some(tab_id) = id
            && let Some(tab) = self.doc.tabs.iter_mut().find(|tab| tab.id == tab_id)
        {
            tab.name = name;
            tab.updated_at = timestamp.clone();
            self.doc.updated_at = timestamp;
            return Ok(tab_id.to_string());
        }
        let new_id = new_id("tab");
        let order = self
            .doc
            .tabs
            .iter()
            .map(|tab| tab.order)
            .max()
            .unwrap_or(-1)
            + 1;
        self.doc.tabs.push(CommandTab {
            id: new_id.clone(),
            name,
            order,
            created_at: timestamp.clone(),
            updated_at: timestamp.clone(),
        });
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(new_id)
    }

    /// 删除分组及其下命令；默认分组禁止删除。
    pub fn delete_tab(&mut self, tab_id: &str) -> Result<usize, String> {
        let tab_id = sanitize_text(tab_id);
        if tab_id == DEFAULT_TAB_ID {
            return Err("默认分组不能删除".to_string());
        }
        let Some(index) = self.doc.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Ok(0);
        };
        self.doc.tabs.remove(index);
        let before = self.doc.commands.len();
        self.doc.commands.retain(|command| command.tab_id != tab_id);
        let removed = before - self.doc.commands.len();
        let timestamp = now_iso();
        for (order, tab) in self.doc.tabs.iter_mut().enumerate() {
            tab.order = order as i64;
        }
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(removed)
    }

    /// 保存命令：id 存在则更新，否则新增；跨分组时重新排到目标分组末尾。
    pub fn save_command(&mut self, draft: &CommandDraft) -> Result<String, String> {
        let title = sanitize_text(&draft.title);
        if title.is_empty() {
            return Err("命令标题不能为空".to_string());
        }
        let lines = sanitize_lines_from_text(&draft.lines);
        if lines.is_empty() {
            return Err("至少需要保留一行命令".to_string());
        }
        let tab_id = if self.doc.tabs.iter().any(|tab| tab.id == draft.tab_id) {
            draft.tab_id.clone()
        } else {
            DEFAULT_TAB_ID.to_string()
        };
        let timestamp = now_iso();
        let description = sanitize_text(&draft.description);
        let tags = parse_tags_text(&draft.tags);

        let target_id = match draft.id.as_deref().filter(|id| !id.is_empty()) {
            Some(existing_id) if self.doc.commands.iter().any(|c| c.id == existing_id) => {
                let existing_index = self
                    .doc
                    .commands
                    .iter()
                    .position(|c| c.id == existing_id)
                    .unwrap();
                let current = self.doc.commands[existing_index].clone();
                let order = if current.tab_id == tab_id {
                    current.order
                } else {
                    self.next_order(&tab_id, Some(existing_id))
                };
                self.doc.commands[existing_index] = CommandRecord {
                    id: current.id.clone(),
                    title,
                    description,
                    lines,
                    tab_id,
                    tags,
                    order,
                    created_at: current.created_at,
                    updated_at: timestamp.clone(),
                };
                current.id
            }
            _ => {
                let new_record_id = new_id("cmd");
                let order = self.next_order(&tab_id, None);
                self.doc.commands.push(CommandRecord {
                    id: new_record_id.clone(),
                    title,
                    description,
                    lines,
                    tab_id,
                    tags,
                    order,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                });
                new_record_id
            }
        };
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(target_id)
    }

    pub fn delete_command(&mut self, id: &str) -> bool {
        let before = self.doc.commands.len();
        self.doc.commands.retain(|command| command.id != id);
        let removed = before != self.doc.commands.len();
        if removed {
            self.doc.updated_at = now_iso();
        }
        removed
    }

    /// 同分组内拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写组内 `order` 并刷新 `updatedAt`；无效拖拽（同项/跨分组/未知 id）返回 false。
    pub fn reorder_commands(&mut self, tab_id: &str, source_id: &str, target_id: &str) -> bool {
        let current: Vec<String> = self
            .doc
            .commands
            .iter()
            .filter(|command| command.tab_id == tab_id)
            .map(|command| command.id.clone())
            .collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let timestamp = now_iso();
        let new_order: HashMap<String, i64> = reordered
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        for command in &mut self.doc.commands {
            if let Some(order) = new_order.get(&command.id) {
                command.order = *order;
                command.updated_at = timestamp.clone();
            }
        }
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    /// 分组页签拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写全部分组的 `order` 并刷新 `updatedAt`；无效拖拽（同项/未知 id）返回 false。
    pub fn reorder_tabs(&mut self, source_id: &str, target_id: &str) -> bool {
        let current: Vec<String> = self.doc.tabs.iter().map(|tab| tab.id.clone()).collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let timestamp = now_iso();
        let new_order: HashMap<String, i64> = reordered
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        for tab in &mut self.doc.tabs {
            if let Some(order) = new_order.get(&tab.id) {
                tab.order = *order;
                tab.updated_at = timestamp.clone();
            }
        }
        self.doc.tabs.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    fn next_order(&self, tab_id: &str, ignore_id: Option<&str>) -> i64 {
        self.doc
            .commands
            .iter()
            .filter(|command| command.tab_id == tab_id && Some(command.id.as_str()) != ignore_id)
            .map(|command| command.order)
            .max()
            .unwrap_or(-1)
            + 1
    }

    fn resort(&mut self) {
        let tab_order: HashMap<String, usize> = self
            .doc
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| (tab.id.clone(), index))
            .collect();
        sort_commands(&mut self.doc.commands, &tab_order);
    }

    /// 解析命令文本块（与 Web 版 `parseImportedBlocks` 同规则）。
    pub fn parse_imported_blocks(text: &str) -> Vec<ImportedCommandBlock> {
        let mut blocks: Vec<ImportedCommandBlock> = Vec::new();
        let mut current_title = String::new();
        let mut current_description = String::new();
        let mut current_lines: Vec<String> = Vec::new();

        for raw_line in text.split('\n') {
            let line = sanitize_text(raw_line);
            if line.is_empty() {
                if !current_title.is_empty() && !current_lines.is_empty() {
                    blocks.push(ImportedCommandBlock {
                        title: current_title.clone(),
                        description: current_description.clone(),
                        lines: current_lines.clone(),
                    });
                }
                current_title.clear();
                current_description.clear();
                current_lines.clear();
                continue;
            }

            let is_heading = !line.starts_with('#')
                && (line.ends_with(':') || line.ends_with('：'));
            if is_heading {
                if !current_title.is_empty() && !current_lines.is_empty() {
                    blocks.push(ImportedCommandBlock {
                        title: current_title.clone(),
                        description: current_description.clone(),
                        lines: current_lines.clone(),
                    });
                }
                current_title = line
                    .trim_end_matches([':', '：'])
                    .trim()
                    .to_string();
                current_description.clear();
                current_lines.clear();
                continue;
            }

            if let Some(rest) = line.strip_prefix('#') {
                let comment = rest.trim_start_matches('#').trim().to_string();
                if current_title.is_empty() {
                    current_title = comment;
                } else if current_description.is_empty() {
                    current_description = comment;
                } else if !comment.is_empty() {
                    current_description.push(' ');
                    current_description.push_str(&comment);
                }
                continue;
            }

            current_lines.push(line);
        }

        if !current_title.is_empty() && !current_lines.is_empty() {
            blocks.push(ImportedCommandBlock {
                title: current_title,
                description: current_description,
                lines: current_lines,
            });
        }
        blocks
    }

    /// 导出命令文本块：`标题:` + 可选 `# 说明` + 命令行，往返可被文本导入解析。
    pub fn export_text(&self, tab_id: Option<&str>) -> String {
        let mut output = String::new();
        for command in &self.doc.commands {
            if let Some(tab) = tab_id
                && command.tab_id != tab
            {
                continue;
            }
            output.push_str(&command.title);
            output.push_str(":\n");
            if !command.description.is_empty() {
                output.push_str("# ");
                output.push_str(&command.description);
                output.push('\n');
            }
            for line in &command.lines {
                output.push_str(line);
                output.push('\n');
            }
            output.push('\n');
        }
        output.trim_end().to_string()
    }

    /// 导入入口：识别旧版总备份 / Web 命令文档 JSON，否则按纯文本块追加。
    pub fn import_text(&mut self, tab_id: &str, text: &str) -> Result<String, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("导入内容为空".to_string());
        }
        if trimmed.starts_with('{') {
            let value = parse_json(trimmed, "命令导入")?;
            if is_legacy_backup(&value) {
                let (tab_count, command_count) = self.import_legacy_backup(&value)?;
                return Ok(format!(
                    "已导入旧版备份：{tab_count} 个分组、{command_count} 条命令（覆盖当前命令库）"
                ));
            }
            if value.get("tabs").is_some() || value.get("commands").is_some() {
                let doc: CommandsDocument = serde_json::from_value(value)
                    .map_err(|error| format!("解析命令文档 JSON 失败：{error}"))?;
                let doc = normalize(doc);
                let tabs_count = doc.tabs.len();
                let commands_count = doc.commands.len();
                self.doc = doc;
                return Ok(format!(
                    "已恢复命令文档：{tabs_count} 个分组、{commands_count} 条命令"
                ));
            }
            return Err(
                "无法识别的命令 JSON：需要旧版总备份（data.tabs/data.commands）或命令文档（tabs/commands）"
                    .to_string(),
            );
        }
        let before = self.doc.commands.len();
        let imported = self.import_blocks_and_count(tab_id, text);
        let after = self.doc.commands.len();
        if imported == 0 || after <= before {
            return Err("未解析到命令块：需要 `标题:` 标题行 + 至少一行命令".to_string());
        }
        Ok(format!("已导入 {imported} 条命令"))
    }

    fn import_blocks_and_count(&mut self, tab_id: &str, text: &str) -> usize {
        let blocks = Self::parse_imported_blocks(text);
        let count = blocks.len();
        if count == 0 {
            return 0;
        }
        let timestamp = now_iso();
        let target_tab = if self.doc.tabs.iter().any(|tab| tab.id == tab_id) {
            tab_id.to_string()
        } else {
            DEFAULT_TAB_ID.to_string()
        };
        for block in blocks {
            let order = self.next_order(&target_tab, None);
            self.doc.commands.push(CommandRecord {
                id: new_id("cmd"),
                title: if block.title.is_empty() {
                    "未命名命令".to_string()
                } else {
                    block.title
                },
                description: block.description,
                lines: block.lines,
                tab_id: target_tab.clone(),
                tags: Vec::new(),
                order,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
        }
        self.doc.updated_at = timestamp;
        self.resort();
        count
    }

    /// 旧版总备份（app = 狗狗百宝箱）中的 tabs/commands 映射，按 Web 版语义覆盖当前模块。
    pub fn import_legacy_backup(&mut self, root: &Value) -> Result<(usize, usize), String> {
        let data = root
            .get("data")
            .and_then(Value::as_object)
            .ok_or_else(|| "旧版备份缺少 data 对象".to_string())?;
        let legacy_tabs = data
            .get("tabs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let legacy_commands = data
            .get("commands")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let timestamp = now_iso();
        let mut tab_id_map: HashMap<String, String> = HashMap::new();
        tab_id_map.insert("0".to_string(), DEFAULT_TAB_ID.to_string());
        tab_id_map.insert(String::new(), DEFAULT_TAB_ID.to_string());
        let mut tabs = vec![default_tab(&timestamp)];

        for (index, tab) in legacy_tabs.iter().enumerate() {
            let legacy_id = json_text(tab, "id");
            let name = json_text(tab, "name");
            if legacy_id.is_empty() || legacy_id == "0" {
                continue;
            }
            let id = new_id("tab");
            tab_id_map.insert(legacy_id, id.clone());
            tabs.push(CommandTab {
                id,
                name: if name.is_empty() {
                    format!("导入页签 {}", index + 1)
                } else {
                    name
                },
                order: tabs.len() as i64,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
        }

        let mut commands = Vec::new();
        for (index, command) in legacy_commands.iter().enumerate() {
            let legacy_tab = json_text(command, "tab_id");
            let tab_id = tab_id_map
                .get(&legacy_tab)
                .cloned()
                .unwrap_or_else(|| DEFAULT_TAB_ID.to_string());
            let mut lines = json_string_array(command, "commands");
            if lines.is_empty() {
                lines = json_string_array(command, "lines");
            }
            let title = json_text(command, "title");
            commands.push(CommandRecord {
                id: new_id("cmd"),
                title: if title.is_empty() {
                    format!("导入命令 {}", index + 1)
                } else {
                    title
                },
                description: json_text(command, "description"),
                lines,
                tab_id,
                tags: sanitize_tags(&json_string_array(command, "tags")),
                order: json_i64(command, "order", index as i64),
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
        }

        let tab_count = tabs.len();
        let command_count = commands.len();
        self.doc = normalize(CommandsDocument {
            version: 1,
            updated_at: timestamp,
            tabs,
            commands,
        });
        Ok((tab_count, command_count))
    }

    /// 供父级搜索弹窗使用：返回 (page, id, title)。
    pub fn search(&self, query_lower: &str) -> Vec<(String, String, String)> {
        let mut results = Vec::new();
        for command in &self.doc.commands {
            let haystack = format!(
                "{} {} {} {} {}",
                command.title,
                command.description,
                command.tags.join(" "),
                command.lines.join(" "),
                self.tab_name(&command.tab_id)
            )
            .to_lowercase();
            if query_lower.is_empty() || haystack.contains(query_lower) {
                results.push((
                    "commands".to_string(),
                    command.id.clone(),
                    command.title.clone(),
                ));
            }
        }
        results
    }

    /// 非敏感复核草稿：只输出当前选中命令的文本摘要。
    pub fn review(&self, id: &str) -> Option<String> {
        let command = self.find_command(id)?;
        let mut output = String::new();
        output.push_str("[命令复核草稿]\n");
        output.push_str(&format!("分组：{}\n", self.tab_name(&command.tab_id)));
        output.push_str(&format!("标题：{}\n", command.title));
        if !command.description.is_empty() {
            output.push_str(&format!("说明：{}\n", command.description));
        }
        if !command.tags.is_empty() {
            output.push_str(&format!("标签：{}\n", command.tags.join(", ")));
        }
        output.push_str("命令行：\n");
        for (index, line) in command.lines.iter().enumerate() {
            output.push_str(&format!("{}. {}\n", index + 1, line));
        }
        Some(output.trim_end().to_string())
    }
}

/// 文本块导入的中间结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedCommandBlock {
    pub title: String,
    pub description: String,
    pub lines: Vec<String>,
}

fn is_legacy_backup(value: &Value) -> bool {
    let is_app = value.get("app").and_then(Value::as_str) == Some("狗狗百宝箱");
    let has_data = value.get("data").and_then(Value::as_object).is_some();
    is_app && has_data
}

/// 命令卡片的拖拽载荷，只有命令列表的落点会接收。
struct CommandDrag(String);

/// 命令分组卡片的拖拽载荷，只有分组列表的落点会接收。
struct CommandTabDrag(String);

/// 命令页的临时交互状态（只在内存，不落盘）。
pub(crate) struct CommandsUi {
    pub selected_tab: String,
    pub selected_id: Option<String>,
    pub editing: bool,
    pub draft: CommandDraft,
    pub show_import: bool,
    pub import_text: String,
    pub show_tab_form: bool,
    /// 为 Some 时分组表单处于重命名状态。
    pub editing_tab_id: Option<String>,
    pub tab_name: String,
    pub status: Option<(bool, String)>,
}

impl Default for CommandsUi {
    fn default() -> Self {
        Self {
            selected_tab: DEFAULT_TAB_ID.to_string(),
            selected_id: None,
            editing: false,
            draft: CommandDraft::default(),
            show_import: false,
            import_text: String::new(),
            show_tab_form: false,
            editing_tab_id: None,
            tab_name: String::new(),
            status: None,
        }
    }
}

impl CommandsUi {
    pub fn load_draft(&mut self, state: &CommandsState, id: &str) {
        if let Some(command) = state.find_command(id) {
            self.selected_id = Some(command.id.clone());
            self.selected_tab = command.tab_id.clone();
            self.draft = CommandDraft {
                id: Some(command.id.clone()),
                title: command.title.clone(),
                description: command.description.clone(),
                tab_id: command.tab_id.clone(),
                tags: tags_to_text(&command.tags),
                lines: command.lines.join("\n"),
            };
            self.editing = true;
        }
    }

    pub fn start_new(&mut self, tab_id: &str) {
        self.selected_id = None;
        self.draft = CommandDraft {
            id: None,
            title: String::new(),
            description: String::new(),
            tab_id: tab_id.to_string(),
            tags: String::new(),
            lines: String::new(),
        };
        self.editing = true;
    }
}

/// 仅回滚本次提交的文档，保留选中项和未提交的表单以便重试。
fn persist_commands(
    state: &mut CommandsState,
    view: &mut CommandsUi,
    db: &Connection,
    before: CommandsDocument,
) -> bool {
    match state.save(db) {
        Ok(()) => true,
        Err(error) => {
            state.doc = before;
            view.status = Some((false, error));
            false
        }
    }
}

/// 应用分组拖拽顺序并落盘；保存失败时回滚内存顺序，避免界面顺序看似已保存（排序假成功）。
fn reorder_tabs_and_persist(
    state: &mut CommandsState,
    view: &mut CommandsUi,
    db: &Connection,
    source_id: &str,
    target_id: &str,
) -> bool {
    let before = state.doc.clone();
    state.reorder_tabs(source_id, target_id) && persist_commands(state, view, db, before)
}

/// 渲染命令库页面。父级已提供约 760 宽度的自适应纵向滚动容器，这里只铺满宽度。
pub(crate) fn render(
    ui: &mut Ui<'_>,
    state: &mut CommandsState,
    view: &mut CommandsUi,
    db: &Connection,
) {
    if !state.doc.tabs.iter().any(|tab| tab.id == view.selected_tab) {
        view.selected_tab = DEFAULT_TAB_ID.to_string();
    }
    let tab_options: Vec<(String, String)> = state
        .doc
        .tabs
        .iter()
        .map(|tab| (tab.id.clone(), tab.name.clone()))
        .collect();
    let total_commands = state.doc.commands.len();
    let total_tabs = state.doc.tabs.len();

    ui.column().w_fill().gap(12).children(|ui| {
        // 宿主 header 已显示「命令管理」标题，页面只保留摘要与主次操作。
        ui_kit::toolbar(ui).children(|ui| {
            ui.badge(format!("{total_commands} 条命令 / {total_tabs} 个分组"));
            ui.spacer();
            let current_tab = view.selected_tab.clone();
            if ui.button("新建命令").primary().clicked() {
                view.start_new(&current_tab);
            }
            if ui.button("新建分组").outline().clicked() {
                if view.show_tab_form && view.editing_tab_id.is_none() {
                    view.show_tab_form = false;
                } else {
                    view.show_tab_form = true;
                    view.editing_tab_id = None;
                    view.tab_name.clear();
                }
            }
            if ui.button("导入/导出").outline().clicked() {
                view.show_import = !view.show_import;
            }
        });

        if let Some((ok, message)) = view.status.clone() {
            if ok {
                ui.alert(message).success();
            } else {
                ui.alert(message).danger();
            }
        }

        let mut tab_drop: Option<(String, String)> = None;
        ui_kit::panel(ui).children(|ui| {
            ui.text("命令分组").font_semibold().tooltip("点击切换，拖动调整顺序");
            ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                for tab in &state.doc.tabs {
                    let command_count = state
                        .doc
                        .commands
                        .iter()
                        .filter(|command| command.tab_id == tab.id)
                        .count();
                    let selected = view.selected_tab == tab.id;
                    let (_, card) = ui.key(format!("command-tab-{}", tab.id), |ui| {
                        ui_kit::chip_card(ui, selected).children_with_response(|ui| {
                            ui.text(&tab.name).font_semibold();
                            ui.row().gap(4).items_center().children(|ui| {
                                ui.text(format!("{command_count} 条命令")).text_sm().muted();
                                if selected {
                                    ui_kit::selected_badge(ui);
                                }
                            });
                        })
                    });
                    let dragging = ui.drag_source(&card, || CommandTabDrag(tab.id.clone()));
                    let (hovered, dropped) = {
                        let mut target = ui.drop_target::<CommandTabDrag>(&card);
                        (target.hovered(), target.drop())
                    };
                    if dragging || hovered {
                        ui.set_cursor(cpui::CursorIcon::Grabbing);
                    }
                    if let Some(CommandTabDrag(source_id)) = dropped {
                        tab_drop = Some((source_id, tab.id.clone()));
                    }
                    if card.clicked() && !dragging {
                        view.selected_tab = tab.id.clone();
                    }
                }
            });
        });
        if let Some((source_id, target_id)) = tab_drop
            && reorder_tabs_and_persist(state, view, db, &source_id, &target_id)
        {
            view.status = Some((true, "已调整分组顺序".to_string()));
        }

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("当前分组").muted();
            ui.text(state.tab_name(&view.selected_tab));
            if ui.button("重命名分组").small().clicked()
                && let Some(tab) = state.doc.tabs.iter().find(|tab| tab.id == view.selected_tab)
            {
                view.show_tab_form = true;
                view.editing_tab_id = Some(tab.id.clone());
                view.tab_name = tab.name.clone();
            }
            if view.selected_tab != DEFAULT_TAB_ID && ui_kit::confirm(ui, &view.selected_tab, "删除分组", "分组及其中的全部命令都会被删除，无法恢复。") {
                let tab_id = view.selected_tab.clone();
                let before = state.doc.clone();
                match state.delete_tab(&tab_id) {
                    Ok(removed_commands) => {
                        if persist_commands(state, view, db, before) {
                            view.selected_tab = DEFAULT_TAB_ID.to_string();
                            view.selected_id = None;
                            view.editing = false;
                            view.status = Some((
                                true,
                                format!("已删除分组及其下 {removed_commands} 条命令"),
                            ));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
        });

        if view.show_tab_form {
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.editing_tab_id.is_some() {
                    "重命名分组"
                } else {
                    "新建分组"
                })
                .font_semibold();
                ui.text_input(&mut view.tab_name).placeholder("分组名称");
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存分组").primary().clicked() {
                        let name = view.tab_name.clone();
                        let editing_id = view.editing_tab_id.clone();
                        let before = state.doc.clone();
                        match state.save_tab(editing_id.as_deref(), &name) {
                            Ok(tab_id) => {
                                if persist_commands(state, view, db, before) {
                                    view.selected_tab = tab_id;
                                    view.tab_name.clear();
                                    view.editing_tab_id = None;
                                    view.show_tab_form = false;
                                    view.status = Some((true, "已保存分组".to_string()));
                                }
                            }
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("取消").outline().clicked() {
                        view.show_tab_form = false;
                        view.editing_tab_id = None;
                        view.tab_name.clear();
                    }
                });
            });
        }

        if view.show_import {
            ui_kit::panel(ui).children(|ui| {
                ui.text("导入 / 导出").font_semibold();
                ui.text("输入命令文本块（每块以 `标题:` 开头，`# 说明` 可写说明），或粘贴旧版总备份/命令文档 JSON（整库覆盖）。")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.import_text)
                    .multiline(6)
                    .mono()
                    .placeholder("部署检查:\n# 发布前检查\ndocker ps\n");
                ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                    if ui.button("导入").primary().clicked() {
                        let tab_id = view.selected_tab.clone();
                        let text = view.import_text.clone();
                        let before = state.doc.clone();
                        match state.import_text(&tab_id, &text) {
                            Ok(message) => {
                                if persist_commands(state, view, db, before) {
                                    view.status = Some((true, message));
                                    view.editing = false;
                                }
                            }
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("导出当前分组文本").clicked() {
                        let tab_id = view.selected_tab.clone();
                        view.import_text = state.export_text(Some(&tab_id));
                    }
                    if ui.button("导出全部文本").clicked() {
                        view.import_text = state.export_text(None);
                    }
                });
            });
        }

        let active_tab = view.selected_tab.clone();
        let commands: Vec<CommandRecord> = state
            .commands_in_tab(&active_tab)
            .into_iter()
            .cloned()
            .collect();
        let mut edit_id: Option<String> = None;
        let mut delete_id: Option<String> = None;
        let mut command_drop: Option<(String, String)> = None;

        ui.column().w_fill().gap(8).children(|ui| {
            if commands.is_empty() {
                ui_kit::empty_state(
                    ui,
                    "当前分组还没有命令",
                    "点击「新建命令」直接录入，或用「导入/导出」粘贴命令块。",
                );
            } else {
                ui.text("拖拽命令卡片到另一条命令上可调整顺序，松手后立即保存。")
                    .text_sm()
                    .muted();
            }
            for command in &commands {
                let selected = view.selected_id.as_deref() == Some(command.id.as_str());
                let (_, card) = ui.key(&command.id, |ui| {
                    ui_kit::item_card(ui, selected).children_with_response(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(&command.title).font_semibold();
                            for tag in &command.tags {
                                ui_kit::tag(ui, tag.clone());
                            }
                            if selected {
                                ui_kit::selected_badge(ui);
                            }
                            ui.spacer();
                            if ui.button("编辑").small().clicked() {
                                edit_id = Some(command.id.clone());
                            }
                            if ui_kit::confirm(ui, &command.id, "删除", "这条命令及其全部内容将无法恢复。") {
                                delete_id = Some(command.id.clone());
                            }
                        });
                        if !command.description.is_empty() {
                            ui.text(&command.description).text_sm().muted();
                        }
                        for line in command.lines.iter().take(2) {
                            ui.text(format!("$ {line}")).mono().text_sm();
                        }
                        if command.lines.len() > 2 {
                            ui.text(format!("… 共 {} 行命令行", command.lines.len()))
                                .text_sm()
                                .muted();
                        }
                    })
                });
                let dragging = ui.drag_source(&card, || CommandDrag(command.id.clone()));
                let (hovered, dropped) = {
                    let mut target = ui.drop_target::<CommandDrag>(&card);
                    (target.hovered(), target.drop())
                };
                if dragging || hovered {
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                }
                if let Some(CommandDrag(source_id)) = dropped {
                    command_drop = Some((source_id, command.id.clone()));
                }
            }
        });

        if let Some((source_id, target_id)) = command_drop {
            let tab_id = view.selected_tab.clone();
            let before = state.doc.clone();
            if state.reorder_commands(&tab_id, &source_id, &target_id)
                && persist_commands(state, view, db, before)
            {
                view.status = Some((true, "已调整命令顺序".to_string()));
            }
        }
        if let Some(id) = edit_id {
            view.load_draft(state, &id);
        }
        if let Some(id) = delete_id {
            let before = state.doc.clone();
            if state.delete_command(&id) {
                if persist_commands(state, view, db, before) {
                    if view.draft.id.as_deref() == Some(id.as_str()) {
                        view.editing = false;
                        view.selected_id = None;
                    }
                    view.status = Some((true, "已删除命令".to_string()));
                }
            }
        }

        if view.editing {
            let editor_key = ("library", "command-editor");
            if !ui.is_dialog_open(editor_key) {
                ui.open_dialog(editor_key);
            }
            let editor_tabs = tab_options.clone();
            let mut save = false;
            let mut cancel = false;
            ui.dialog(editor_key)
                .title(if view.draft.id.is_some() {
                    "编辑命令"
                } else {
                    "新建命令"
                })
                .children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        if let Some((false, message)) = view.status.clone() {
                            ui.alert(message).danger();
                        }
                        ui.text("标题").text_sm().muted();
                        ui.text_input(&mut view.draft.title).placeholder("命令标题");
                        ui.text("说明").text_sm().muted();
                        ui.text_input(&mut view.draft.description).placeholder("可选说明");
                        ui.text("分组").text_sm().muted();
                        ui.select(&mut view.draft.tab_id, &editor_tabs).w_fill();
                        ui.text("标签（逗号分隔）").text_sm().muted();
                        ui.text_input(&mut view.draft.tags).placeholder("例如：部署, 运维");
                        ui.text("命令行（每行一条）").text_sm().muted();
                        ui.textarea(&mut view.draft.lines)
                            .multiline(6)
                            .mono()
                            .placeholder("docker ps\ndocker logs -f <container>");
                        ui.row().gap(8).children(|ui| {
                            if ui.button("保存命令").primary().clicked() {
                                save = true;
                            }
                            if ui.button("取消").outline().clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
            if save {
                let draft = view.draft.clone();
                let before = state.doc.clone();
                match state.save_command(&draft) {
                    Ok(saved_id) => {
                        if persist_commands(state, view, db, before) {
                            view.selected_tab = state
                                .find_command(&saved_id)
                                .map(|command| command.tab_id.clone())
                                .unwrap_or_else(|| view.selected_tab.clone());
                            view.load_draft(state, &saved_id);
                            view.editing = false;
                            ui.close_dialog(editor_key);
                            view.status = Some((true, "已保存命令".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel || ui.dialog_dismissed(editor_key) {
                if cancel {
                    ui.close_dialog(editor_key);
                }
                view.editing = false;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn state() -> CommandsState {
        CommandsState::load(None).unwrap()
    }

    #[test]
    fn persist_commands_query_only_restores_edit_and_keeps_draft() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
        )
        .unwrap();
        let mut state = state();
        state.import_text(DEFAULT_TAB_ID, "原命令:\necho 1").unwrap();
        state.save(&db).unwrap();
        db.execute_batch("PRAGMA query_only = ON").unwrap();
        let mut view = CommandsUi::default();
        let id = state.doc.commands[0].id.clone();
        view.load_draft(&state, &id);
        view.draft.title = "未提交".into();
        let before = state.doc.clone();
        state.save_command(&view.draft).unwrap();
        assert!(!persist_commands(&mut state, &mut view, &db, before));
        assert!(matches!(view.status, Some((false, ref e)) if e.contains("readonly")));
        let raw = storage::read_document(&db, storage::KEY_COMMANDS)
            .unwrap()
            .unwrap();
        assert!(raw.contains("原命令"));
        assert_eq!(state.find_command(&id).unwrap().title, "原命令");
        assert!(view.editing && view.draft.title == "未提交");
    }

    #[test]
    fn default_state_has_default_tab() {
        let state = state();
        assert_eq!(state.doc.tabs.len(), 1);
        assert_eq!(state.doc.tabs[0].id, DEFAULT_TAB_ID);
        assert_eq!(state.doc.tabs[0].name, "默认分组");
        assert!(state.doc.commands.is_empty());
    }

    #[test]
    fn parse_blocks_matches_web_rules() {
        let blocks = CommandsState::parse_imported_blocks(
            "部署检查:\n# 发布前检查\n# 第二条说明\ndocker ps\ndocker compose ps\n\n查看日志:\nline1\n",
        );
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].title, "部署检查");
        assert_eq!(blocks[0].description, "发布前检查 第二条说明");
        assert_eq!(blocks[0].lines, vec!["docker ps", "docker compose ps"]);
        assert_eq!(blocks[1].title, "查看日志");
        assert_eq!(blocks[1].lines, vec!["line1"]);
    }

    #[test]
    fn export_text_round_trips_through_parse() {
        let mut state = state();
        let count = state.import_blocks_and_count(
            DEFAULT_TAB_ID,
            "重启服务:\n# 需要管理员权限\nsudo systemctl restart app",
        );
        assert_eq!(count, 1);
        let text = state.export_text(None);
        let mut restored = CommandsState::load(None).unwrap();
        let imported = restored.import_text(DEFAULT_TAB_ID, &text).unwrap();
        assert!(imported.contains("1 条命令"));
        let command = &restored.doc.commands[0];
        assert_eq!(command.title, "重启服务");
        assert_eq!(command.description, "需要管理员权限");
        assert_eq!(command.lines, vec!["sudo systemctl restart app"]);
    }

    #[test]
    fn save_command_validates_and_moves_tab_order() {
        let mut state = state();
        let err = state
            .save_command(&CommandDraft {
                title: " ".into(),
                lines: "ls".into(),
                tab_id: DEFAULT_TAB_ID.into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("标题不能为空"));
        let err = state
            .save_command(&CommandDraft {
                id: None,
                title: "x".into(),
                description: String::new(),
                tab_id: DEFAULT_TAB_ID.into(),
                tags: String::new(),
                lines: " \n ".into(),
            })
            .unwrap_err();
        assert!(err.contains("至少需要保留一行命令"));

        let tab_id = state.save_tab(None, "运维").unwrap();
        let id = state
            .save_command(&CommandDraft {
                id: None,
                title: "查看磁盘".into(),
                description: "df".into(),
                tab_id: DEFAULT_TAB_ID.into(),
                tags: "运维, 磁盘".into(),
                lines: "df -h".into(),
            })
            .unwrap();
        // 移到新分组后重新排到该分组末尾。
        state
            .save_command(&CommandDraft {
                id: Some(id.clone()),
                title: "查看磁盘".into(),
                description: "df".into(),
                tab_id: tab_id.clone(),
                tags: "运维".into(),
                lines: "df -h".into(),
            })
            .unwrap();
        assert_eq!(state.find_command(&id).unwrap().tab_id, tab_id);
        assert_eq!(state.find_command(&id).unwrap().order, 0);
        assert_eq!(state.find_command(&id).unwrap().tags, vec!["运维"]);
    }

    #[test]
    fn rename_tab_updates_existing_tab_name() {
        let mut state = state();
        let tab_id = state.save_tab(None, "运维").unwrap();
        let renamed = state.save_tab(Some(&tab_id), "基础设施").unwrap();
        assert_eq!(renamed, tab_id);
        assert_eq!(state.tab_name(&tab_id), "基础设施");
        assert!(state.save_tab(Some(&tab_id), "  ").is_err());
        let db = {
            let db = Connection::open_in_memory().unwrap();
            db.execute(
                "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
                [],
            )
            .unwrap();
            db
        };
        state.save(&db).unwrap();
        let raw = storage::read_document(&db, storage::KEY_COMMANDS)
            .unwrap()
            .unwrap();
        let reloaded = CommandsState::load(Some(&raw)).unwrap();
        assert_eq!(reloaded.tab_name(&tab_id), "基础设施");
    }

    #[test]
    fn reorder_commands_moves_within_tab_and_persists() {
        let mut state = state();
        let mut ids = Vec::new();
        for title in ["A", "B", "C"] {
            ids.push(
                state
                    .save_command(&CommandDraft {
                        id: None,
                        title: title.into(),
                        description: String::new(),
                        tab_id: DEFAULT_TAB_ID.into(),
                        tags: String::new(),
                        lines: "echo 1".into(),
                    })
                    .unwrap(),
            );
        }
        let other_tab = state.save_tab(None, "其他").unwrap();
        let other_id = state
            .save_command(&CommandDraft {
                id: None,
                title: "X".into(),
                description: String::new(),
                tab_id: other_tab.clone(),
                tags: String::new(),
                lines: "echo 2".into(),
            })
            .unwrap();

        // 向后拖：A 移到 C 位置后顺序为 B、C、A。
        assert!(state.reorder_commands(DEFAULT_TAB_ID, &ids[0], &ids[2]));
        let titles: Vec<String> = state
            .commands_in_tab(DEFAULT_TAB_ID)
            .into_iter()
            .map(|command| command.title.clone())
            .collect();
        assert_eq!(titles, vec!["B", "C", "A"]);
        let orders: Vec<i64> = state
            .commands_in_tab(DEFAULT_TAB_ID)
            .into_iter()
            .map(|command| command.order)
            .collect();
        assert_eq!(orders, vec![0, 1, 2]);
        // 向前拖：A 移到 B 位置后顺序为 A、B、C。
        assert!(state.reorder_commands(DEFAULT_TAB_ID, &ids[0], &ids[1]));
        let titles: Vec<String> = state
            .commands_in_tab(DEFAULT_TAB_ID)
            .into_iter()
            .map(|command| command.title.clone())
            .collect();
        assert_eq!(titles, vec!["A", "B", "C"]);
        // 跨分组、同项、未知 id 均为无效拖拽。
        assert!(!state.reorder_commands(DEFAULT_TAB_ID, &ids[0], &other_id));
        assert!(!state.reorder_commands(DEFAULT_TAB_ID, &ids[0], &ids[0]));
        assert!(!state.reorder_commands(DEFAULT_TAB_ID, "missing", &ids[0]));

        let db = Connection::open_in_memory().unwrap();
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .unwrap();
        state.save(&db).unwrap();
        let raw = storage::read_document(&db, storage::KEY_COMMANDS)
            .unwrap()
            .unwrap();
        let reloaded = CommandsState::load(Some(&raw)).unwrap();
        let titles: Vec<String> = reloaded
            .commands_in_tab(DEFAULT_TAB_ID)
            .into_iter()
            .map(|command| command.title.clone())
            .collect();
        assert_eq!(titles, vec!["A", "B", "C"]);
    }

    #[test]
    fn reorder_tabs_moves_and_persists() {
        let mut state = state();
        let a = state.save_tab(None, "A").unwrap();
        let b = state.save_tab(None, "B").unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .unwrap();

        // 向后拖：默认分组移到 B 位置后顺序为 A、B、默认分组，并保留选中 B。
        let mut view = CommandsUi::default();
        view.selected_tab = b.clone();
        assert!(reorder_tabs_and_persist(
            &mut state,
            &mut view,
            &db,
            DEFAULT_TAB_ID,
            &b
        ));
        assert_eq!(view.selected_tab, b);
        let names: Vec<String> = state.doc.tabs.iter().map(|tab| tab.name.clone()).collect();
        assert_eq!(names, vec!["A", "B", "默认分组"]);
        let orders: Vec<i64> = state.doc.tabs.iter().map(|tab| tab.order).collect();
        assert_eq!(orders, vec![0, 1, 2]);

        // 向前拖：B 移到 A 原位置后顺序为 B、A、默认分组。
        assert!(state.reorder_tabs(&b, &a));
        let names: Vec<String> = state.doc.tabs.iter().map(|tab| tab.name.clone()).collect();
        assert_eq!(names, vec!["B", "A", "默认分组"]);
        assert!(!state.reorder_tabs(&a, &a));
        assert!(!state.reorder_tabs("missing", &a));
        state.save(&db).unwrap();

        let raw = storage::read_document(&db, storage::KEY_COMMANDS)
            .unwrap()
            .unwrap();
        let reloaded = CommandsState::load(Some(&raw)).unwrap();
        let names: Vec<String> = reloaded
            .doc
            .tabs
            .iter()
            .map(|tab| tab.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "A", "默认分组"]);
        let orders: Vec<i64> = reloaded.doc.tabs.iter().map(|tab| tab.order).collect();
        assert_eq!(orders, vec![0, 1, 2]);
    }

    #[test]
    fn reorder_tabs_rolls_back_and_reports_error_when_save_fails() {
        let mut state = state();
        let a = state.save_tab(None, "A").unwrap();
        let b = state.save_tab(None, "B").unwrap();
        let mut view = CommandsUi::default();
        view.selected_tab = a.clone();
        // 未建 app_documents 表，保存必然失败。
        let bad_db = Connection::open_in_memory().unwrap();
        assert!(!reorder_tabs_and_persist(
            &mut state, &mut view, &bad_db, &a, &b
        ));
        assert_eq!(view.selected_tab, a);
        let names: Vec<String> = state.doc.tabs.iter().map(|tab| tab.name.clone()).collect();
        assert_eq!(names, vec!["默认分组", "A", "B"]);
        match &view.status {
            Some((false, message)) => assert!(message.contains("写入文档键 commands 失败")),
            other => panic!("保存失败应显示错误状态，实际：{other:?}"),
        }
    }

    #[test]
    fn default_tab_cannot_be_deleted_and_other_tab_removes_commands() {
        let mut state = state();
        assert!(state.delete_tab(DEFAULT_TAB_ID).is_err());
        let tab_id = state.save_tab(None, "临时").unwrap();
        state
            .save_command(&CommandDraft {
                id: None,
                title: "t".into(),
                description: String::new(),
                tab_id: tab_id.clone(),
                tags: String::new(),
                lines: "echo 1".into(),
            })
            .unwrap();
        let removed = state.delete_tab(&tab_id).unwrap();
        assert_eq!(removed, 1);
        assert!(state.doc.commands.is_empty());
    }

    #[test]
    fn legacy_backup_import_maps_tabs_and_commands() {
        let legacy = json!({
            "app": "狗狗百宝箱",
            "data": {
                "tabs": [
                    {"id": "0", "name": "未分类", "order": 0},
                    {"id": "t1", "name": "网络", "order": 1}
                ],
                "commands": [
                    {"title": "查看IP", "description": "本机地址", "commands": ["ipconfig"], "tab_id": "0", "tags": ["网络"]},
                    {"title": "Ping", "description": "", "commands": "[\"ping -c 4 127.0.0.1\"]", "tab_id": "t1"}
                ]
            }
        });
        let mut state = state();
        let (tabs, commands) = state.import_legacy_backup(&legacy).unwrap();
        assert_eq!(tabs, 2);
        assert_eq!(commands, 2);
        let network_tab = state.doc.tabs.iter().find(|tab| tab.name == "网络").unwrap();
        let ping = state.doc.commands.iter().find(|c| c.title == "Ping").unwrap();
        assert_eq!(ping.tab_id, network_tab.id);
        assert_eq!(ping.lines, vec!["ping -c 4 127.0.0.1"]);
        let ip = state.doc.commands.iter().find(|c| c.title == "查看IP").unwrap();
        assert_eq!(ip.tab_id, DEFAULT_TAB_ID);
        assert_eq!(ip.tags, vec!["网络"]);
        // 通过统一入口再次导入也会识别旧版备份。
        let message = state.import_text(DEFAULT_TAB_ID, &legacy.to_string()).unwrap();
        assert!(message.contains("旧版备份"));
    }

    #[test]
    fn web_document_json_restore_keeps_fields() {
        let doc = json!({
            "version": 1,
            "updatedAt": "2026-01-01T00:00:00.000Z",
            "tabs": [{"id": "default", "name": "默认分组", "order": 0, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z"}],
            "commands": [{"id": "c1", "title": "构建", "description": "cargo", "lines": ["cargo build"], "tabId": "default", "tags": ["rust"], "order": 0, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z"}]
        });
        let mut state = state();
        state.import_text(DEFAULT_TAB_ID, &doc.to_string()).unwrap();
        assert_eq!(state.doc.commands.len(), 1);
        assert_eq!(state.doc.commands[0].lines, vec!["cargo build"]);
    }

    #[test]
    fn search_and_review_use_non_empty_fields() {
        let mut state = state();
        let id = state
            .save_command(&CommandDraft {
                id: None,
                title: "查看端口".into(),
                description: "lsof".into(),
                tab_id: DEFAULT_TAB_ID.into(),
                tags: "网络".into(),
                lines: "lsof -i -P".into(),
            })
            .unwrap();
        let results = state.search("端口");
        assert_eq!(results[0], ("commands".into(), id.clone(), "查看端口".into()));
        assert!(state.search("不存在的词").is_empty());
        let review = state.review(&id).unwrap();
        assert!(review.contains("查看端口"));
        assert!(review.contains("lsof -i -P"));
        assert!(review.contains("默认分组"));
    }

    #[test]
    fn document_round_trip_uses_web_field_names() {
        let mut state = state();
        state
            .save_command(&CommandDraft {
                id: None,
                title: "t".into(),
                description: "d".into(),
                tab_id: DEFAULT_TAB_ID.into(),
                tags: "a,b".into(),
                lines: "echo 1".into(),
            })
            .unwrap();
        let json = serde_json::to_string(&state.doc).unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], 1);
        assert!(value.get("updatedAt").is_some());
        assert!(value["tabs"][0].get("createdAt").is_some());
        assert!(value["commands"][0].get("tabId").is_some());
        assert!(value["commands"][0].get("lines").is_some());
        let loaded = CommandsState::load(Some(&json)).unwrap();
        assert_eq!(loaded.doc.commands.len(), 1);
        assert_eq!(loaded.doc.commands[0].tab_id, DEFAULT_TAB_ID);
    }
}
