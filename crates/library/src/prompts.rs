//! Prompt 模板模块：分类、模板、变量解析与填充、导出/导入与旧版 Prompt 导出兼容。
//!
//! 持久化文档键为 `prompts`，JSON 结构与 Web 版 `PromptService` 的
//! `StoredPromptState` 对齐：
//! `{ "version": 1, "updatedAt": "...", "categories": [...], "templates": [...] }`。

use std::collections::{HashMap, HashSet};

use cpui::Ui;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::storage;
use crate::ui_kit;
use crate::util::*;

/// 模板变量描述。`kind` 序列化为 `type`，与 Web 版 `PromptVariable` 一致。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PromptVariable {
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    #[serde(rename = "type", deserialize_with = "de_string")]
    pub kind: String,
    #[serde(deserialize_with = "de_string")]
    pub default_value: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub options: Vec<String>,
}

impl Default for PromptVariable {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: "text".to_string(),
            default_value: String::new(),
            options: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PromptCategory {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    #[serde(deserialize_with = "de_string")]
    pub icon: String,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for PromptCategory {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            icon: String::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PromptTemplate {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub title: String,
    #[serde(deserialize_with = "de_string")]
    pub content: String,
    #[serde(deserialize_with = "de_string")]
    pub category_id: String,
    #[serde(deserialize_with = "de_string")]
    pub description: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub tags: Vec<String>,
    /// 变量总是由 content 重新解析，不信任旧文档里的缓存值。
    #[serde(skip_deserializing)]
    pub variables: Vec<PromptVariable>,
    #[serde(deserialize_with = "de_bool")]
    pub is_favorite: bool,
    #[serde(deserialize_with = "de_bool")]
    pub is_system: bool,
    #[serde(deserialize_with = "de_u64")]
    pub usage_count: u64,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for PromptTemplate {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            content: String::new(),
            category_id: String::new(),
            description: String::new(),
            tags: Vec::new(),
            variables: Vec::new(),
            is_favorite: false,
            is_system: false,
            usage_count: 0,
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

fn default_categories() -> Vec<PromptCategory> {
    let timestamp = now_iso();
    const DEFAULTS: [(&str, &str, &str, i64); 5] = [
        ("cat_coding", "编程开发", "</>", 0),
        ("cat_writing", "写作创作", "✍️", 1),
        ("cat_translate", "翻译润色", "🌐", 2),
        ("cat_analysis", "分析总结", "📊", 3),
        ("cat_other", "其他", "📌", 4),
    ];
    DEFAULTS
        .iter()
        .map(|(id, name, icon, order)| PromptCategory {
            id: (*id).to_string(),
            name: (*name).to_string(),
            icon: (*icon).to_string(),
            order: *order,
            created_at: timestamp.clone(),
            updated_at: timestamp.clone(),
        })
        .collect()
}

const DEFAULT_TEMPLATES: [(&str, &str, &str, &str, &str, &[&str]); 10] = [
    (
        "tpl_code_explain",
        "代码解释",
        "请解释以下代码的功能和原理：\n\n```{{language:python}}\n{{code}}\n```\n\n要求：\n1. 说明代码的整体功能\n2. 逐行或逐块解释关键逻辑\n3. 指出可能的优化点",
        "cat_coding",
        "让 AI 解释代码的功能和实现原理",
        &["代码", "解释", "学习"],
    ),
    (
        "tpl_code_optimize",
        "代码优化",
        "请优化以下代码，重点关注{{focus|性能|可读性|安全性|全面优化}}：\n\n```{{language:python}}\n{{code}}\n```\n\n请提供优化后的代码并说明改进点。",
        "cat_coding",
        "优化代码的性能、可读性或安全性",
        &["代码", "优化", "重构"],
    ),
    (
        "tpl_bug_fix",
        "Bug 修复",
        "以下代码存在问题：\n\n```{{language:python}}\n{{code}}\n```\n\n错误信息：{{error}}\n\n请分析问题原因并提供修复方案。",
        "cat_coding",
        "分析代码错误并提供修复方案",
        &["代码", "Bug", "调试"],
    ),
    (
        "tpl_translate",
        "中英互译",
        "请将以下内容翻译成{{target_lang|中文|英文|日文}}：\n\n{{text}}\n\n要求：\n- 保持原文的语气和风格\n- 专业术语翻译准确\n- 语句通顺自然",
        "cat_translate",
        "中英文互译，保持原文风格",
        &["翻译", "中英文"],
    ),
    (
        "tpl_polish",
        "文本润色",
        "请润色以下文本，使其更加{{style|专业正式|简洁明了|生动有趣}}：\n\n{{text}}\n\n要求保持原意，改善表达。",
        "cat_translate",
        "改善文本表达，提升可读性",
        &["润色", "写作"],
    ),
    (
        "tpl_summary",
        "文章摘要",
        "请为以下内容生成摘要：\n\n{{content}}\n\n要求：\n- 摘要长度约 {{length:200}} 字\n- 提取核心观点\n- 保持客观准确",
        "cat_analysis",
        "生成文章或内容的摘要",
        &["摘要", "总结"],
    ),
    (
        "tpl_meeting_notes",
        "会议纪要",
        "请根据以下会议记录整理会议纪要：\n\n{{notes}}\n\n格式要求：\n1. 会议主题\n2. 参会人员\n3. 讨论要点\n4. 决议事项\n5. 待办任务",
        "cat_analysis",
        "整理会议记录为结构化纪要",
        &["会议", "纪要", "工作"],
    ),
    (
        "tpl_weekly_report",
        "周报生成",
        "请根据以下工作内容生成周报：\n\n本周完成：\n{{completed}}\n\n进行中：\n{{in_progress}}\n\n下周计划：\n{{next_week:待规划}}\n\n请按照标准周报格式整理。",
        "cat_writing",
        "根据工作内容生成周报",
        &["周报", "工作", "汇报"],
    ),
    (
        "tpl_sql_generate",
        "SQL 生成",
        "请根据以下需求生成 SQL 语句：\n\n数据库类型：{{db_type|MySQL|PostgreSQL|SQLite}}\n表结构：{{schema}}\n需求：{{requirement}}\n\n请提供完整的 SQL 语句并解释。",
        "cat_coding",
        "根据需求生成 SQL 语句",
        &["SQL", "数据库"],
    ),
    (
        "tpl_regex",
        "正则表达式",
        "请生成一个正则表达式，用于：{{requirement}}\n\n测试用例：\n{{test_cases:请提供测试用例}}\n\n请提供正则表达式并解释各部分含义。",
        "cat_coding",
        "根据需求生成正则表达式",
        &["正则", "匹配"],
    ),
];

fn default_templates() -> Vec<PromptTemplate> {
    let timestamp = now_iso();
    DEFAULT_TEMPLATES
        .iter()
        .enumerate()
        .map(
            |(index, (id, title, content, category_id, description, tags))| PromptTemplate {
                id: (*id).to_string(),
                title: (*title).to_string(),
                content: (*content).to_string(),
                category_id: (*category_id).to_string(),
                description: (*description).to_string(),
                tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
                variables: parse_prompt_variables(content),
                is_favorite: false,
                is_system: true,
                usage_count: 0,
                order: index as i64,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            },
        )
        .collect()
}

fn de_categories<'de, D>(deserializer: D) -> Result<Vec<PromptCategory>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<PromptCategory>>::deserialize(deserializer)?
        .unwrap_or_else(default_categories))
}

fn de_templates<'de, D>(deserializer: D) -> Result<Vec<PromptTemplate>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<PromptTemplate>>::deserialize(deserializer)?.unwrap_or_else(default_templates))
}

/// 落盘文档。字段缺失或为 null 时回退默认分类/模板；显式空数组保留为空。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct PromptsDocument {
    pub version: u32,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
    #[serde(default = "default_categories", deserialize_with = "de_categories")]
    pub categories: Vec<PromptCategory>,
    #[serde(default = "default_templates", deserialize_with = "de_templates")]
    pub templates: Vec<PromptTemplate>,
}

impl Default for PromptsDocument {
    fn default() -> Self {
        let timestamp = now_iso();
        Self {
            version: 1,
            updated_at: timestamp,
            categories: default_categories(),
            templates: default_templates(),
        }
    }
}

pub(crate) struct PromptsState {
    pub doc: PromptsDocument,
}

/// 解析 `{{name}}`、`{{name:default}}`、`{{name|a|b}}`、`{{name:default|a|b}}`。
/// 规则与 Web 版 `shared/prompt-template-core.ts` 的 `VARIABLE_PATTERN` 对齐。
pub(crate) fn parse_prompt_variables(content: &str) -> Vec<PromptVariable> {
    let mut variables = Vec::new();
    let mut seen = HashSet::new();
    for (name, default_value, options) in find_variable_patterns(content) {
        if seen.insert(name.clone()) {
            variables.push(PromptVariable {
                kind: if options.is_empty() { "text" } else { "select" }.to_string(),
                default_value: if default_value.is_empty() {
                    options.first().cloned().unwrap_or_default()
                } else {
                    default_value
                },
                options,
                name,
            });
        }
    }
    variables
}

/// 按模板填充变量：优先使用传入值，其次选项首项，再次默认值；缺失变量替换为空。
pub(crate) fn fill_prompt_template(content: &str, values: &[(String, String)]) -> String {
    let mut output = String::with_capacity(content.len());
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    loop {
        let Some((start, end, name, default_value, options)) =
            next_variable_match(content, search_from)
        else {
            break;
        };
        output.push_str(&content[cursor..start]);
        let replacement = match values.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => value.clone(),
            None => options
                .first()
                .cloned()
                .filter(|value| !value.is_empty())
                .unwrap_or(default_value),
        };
        output.push_str(&replacement);
        cursor = end;
        search_from = end;
    }
    output.push_str(&content[cursor..]);
    output
}

fn next_variable_match(
    content: &str,
    from: usize,
) -> Option<(usize, usize, String, String, Vec<String>)> {
    let mut cursor = from;
    while cursor < content.len() {
        let relative = content[cursor..].find("{{")?;
        let start = cursor + relative;
        let inner_start = start + 2;
        if let Some(inner_end_rel) = content[inner_start..].find("}}") {
            let inner_end = inner_start + inner_end_rel;
            let inner = &content[inner_start..inner_end];
            if let Some((name, default_value, options)) = parse_variable_inner(inner) {
                return Some((start, inner_end + 2, name, default_value, options));
            }
        }
        let next_char = content[start..].chars().next()?;
        cursor = start + next_char.len_utf8();
    }
    None
}

fn find_variable_patterns(content: &str) -> Vec<(String, String, Vec<String>)> {
    let mut results = Vec::new();
    let mut cursor = 0usize;
    while let Some((_, end, name, default_value, options)) =
        next_variable_match(content, cursor)
    {
        results.push((name, default_value, options));
        cursor = end;
    }
    results
}

fn parse_variable_inner(inner: &str) -> Option<(String, String, Vec<String>)> {
    let bytes = inner.as_bytes();
    let mut index = 0usize;
    while index < bytes.len()
        && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
    {
        index += 1;
    }
    if index == 0 {
        return None;
    }
    let name = inner[..index].to_string();
    let mut default_value = String::new();
    let mut options: Vec<String> = Vec::new();
    let rest = &inner[index..];
    let mut rest_index = 0usize;
    let rest_bytes = rest.as_bytes();

    if rest_bytes.first() == Some(&b':') {
        rest_index = 1;
        let start = rest_index;
        while rest_index < rest_bytes.len() && rest_bytes[rest_index] != b'|' {
            rest_index += 1;
        }
        if rest_index == start {
            return None;
        }
        default_value = rest[start..rest_index].to_string();
    }

    if rest_bytes.get(rest_index) == Some(&b'|') {
        let text = &rest[rest_index + 1..];
        if text.is_empty() {
            return None;
        }
        options = text
            .split('|')
            .map(|option| option.trim().to_string())
            .filter(|option| !option.is_empty())
            .collect();
        rest_index = rest_bytes.len();
    }

    if rest_index != rest_bytes.len() {
        return None;
    }
    Some((name, default_value, options))
}

fn normalize(mut doc: PromptsDocument) -> PromptsDocument {
    let timestamp = if doc.updated_at.is_empty() {
        now_iso()
    } else {
        doc.updated_at.clone()
    };

    let mut categories: Vec<PromptCategory> = doc
        .categories
        .drain(..)
        .map(|category| {
            let name = sanitize_text(&category.name);
            PromptCategory {
                id: if category.id.is_empty() {
                    new_id("pcat")
                } else {
                    category.id
                },
                name: if name.is_empty() {
                    "未命名分类".to_string()
                } else {
                    name
                },
                icon: sanitize_text(&category.icon),
                order: category.order,
                created_at: if category.created_at.is_empty() {
                    timestamp.clone()
                } else {
                    category.created_at
                },
                updated_at: if category.updated_at.is_empty() {
                    timestamp.clone()
                } else {
                    category.updated_at
                },
            }
        })
        .collect();
    categories.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });
    let category_ids: HashSet<String> = categories.iter().map(|c| c.id.clone()).collect();

    let mut templates: Vec<PromptTemplate> = doc
        .templates
        .drain(..)
        .map(|template| {
            let title = sanitize_text(&template.title);
            let content = sanitize_text(&template.content);
            PromptTemplate {
                id: if template.id.is_empty() {
                    new_id("tpl")
                } else {
                    template.id
                },
                title: if title.is_empty() {
                    "未命名模板".to_string()
                } else {
                    title
                },
                variables: parse_prompt_variables(&content),
                content,
                category_id: if category_ids.contains(&template.category_id) {
                    template.category_id
                } else {
                    String::new()
                },
                description: sanitize_text(&template.description),
                tags: sanitize_tags(&template.tags),
                is_favorite: template.is_favorite,
                is_system: template.is_system,
                usage_count: template.usage_count,
                order: template.order,
                created_at: if template.created_at.is_empty() {
                    timestamp.clone()
                } else {
                    template.created_at
                },
                updated_at: if template.updated_at.is_empty() {
                    timestamp.clone()
                } else {
                    template.updated_at
                },
            }
        })
        .collect();
    templates.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });

    PromptsDocument {
        version: 1,
        updated_at: timestamp,
        categories,
        templates,
    }
}

/// 模板编辑表单草稿。
#[derive(Debug, Clone, Default)]
pub(crate) struct PromptTemplateDraft {
    pub id: Option<String>,
    pub title: String,
    pub content: String,
    pub category_id: String,
    pub description: String,
    pub tags: String,
    pub is_favorite: bool,
}

/// 导入结果统计。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PromptImportSummary {
    pub imported: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

impl PromptsState {
    pub fn load(raw: Option<&str>) -> Result<Self, String> {
        let doc = match raw {
            Some(text) => serde_json::from_str::<PromptsDocument>(text)
                .map_err(|error| format!("解析 prompts 文档失败：{error}"))?,
            None => PromptsDocument::default(),
        };
        Ok(Self {
            doc: normalize(doc),
        })
    }

    pub fn save(&self, db: &Connection) -> Result<(), String> {
        storage::write_document(db, storage::KEY_PROMPTS, &self.doc)
    }

    pub fn category_name(&self, id: &str) -> String {
        if id.is_empty() {
            return "未分类".to_string();
        }
        self.doc
            .categories
            .iter()
            .find(|category| category.id == id)
            .map(|category| category.name.clone())
            .unwrap_or_else(|| "未分类".to_string())
    }

    pub fn find_template(&self, id: &str) -> Option<&PromptTemplate> {
        self.doc.templates.iter().find(|item| item.id == id)
    }

    pub fn save_category(
        &mut self,
        id: Option<&str>,
        name: &str,
        icon: &str,
    ) -> Result<String, String> {
        let name = sanitize_text(name);
        if name.is_empty() {
            return Err("分类名称不能为空".to_string());
        }
        let icon = sanitize_text(icon);
        let timestamp = now_iso();
        if let Some(category_id) = id
            && let Some(category) = self
                .doc
                .categories
                .iter_mut()
                .find(|item| item.id == category_id)
        {
            category.name = name;
            category.icon = icon;
            category.updated_at = timestamp.clone();
            self.doc.updated_at = timestamp;
            return Ok(category_id.to_string());
        }
        let id = new_id("pcat");
        let order = self
            .doc
            .categories
            .iter()
            .map(|category| category.order)
            .max()
            .unwrap_or(-1)
            + 1;
        self.doc.categories.push(PromptCategory {
            id: id.clone(),
            name,
            icon,
            order,
            created_at: timestamp.clone(),
            updated_at: timestamp.clone(),
        });
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(id)
    }

    pub fn delete_category(&mut self, id: &str) -> bool {
        let before = self.doc.categories.len();
        self.doc.categories.retain(|category| category.id != id);
        let removed = before != self.doc.categories.len();
        if removed {
            let timestamp = now_iso();
            for template in &mut self.doc.templates {
                if template.category_id == id {
                    template.category_id.clear();
                }
            }
            self.doc.updated_at = timestamp;
        }
        removed
    }

    /// 分类拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写全部分类的 `order` 并刷新 `updatedAt`；无效拖拽返回 false。
    pub fn reorder_categories(&mut self, source_id: &str, target_id: &str) -> bool {
        let current: Vec<String> = self
            .doc
            .categories
            .iter()
            .map(|category| category.id.clone())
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
        for category in &mut self.doc.categories {
            if let Some(order) = new_order.get(&category.id) {
                category.order = *order;
                category.updated_at = timestamp.clone();
            }
        }
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    /// 同分类内模板拖拽排序；`category_id` 为空字符串表示「未分类」分组。
    /// 模板在文档里全局按 `order` 排序，因此只在当前分类占用的全局位置上重排，
    /// 再统一按新全局顺序重写 `order`，避免跨分类出现相同 `order` 造成交错。
    /// 无效拖拽（同项/跨分类/未知 id）返回 false。
    pub fn reorder_templates(
        &mut self,
        category_id: &str,
        source_id: &str,
        target_id: &str,
    ) -> bool {
        let global_ids: Vec<String> = self
            .doc
            .templates
            .iter()
            .map(|template| template.id.clone())
            .collect();
        let positions: Vec<usize> = self
            .doc
            .templates
            .iter()
            .enumerate()
            .filter(|(_, template)| template.category_id == category_id)
            .map(|(index, _)| index)
            .collect();
        let current: Vec<String> = positions
            .iter()
            .map(|&index| self.doc.templates[index].id.clone())
            .collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let mut next_global_ids = global_ids;
        for (position, id) in positions.into_iter().zip(reordered) {
            next_global_ids[position] = id;
        }
        let new_order: HashMap<String, i64> = next_global_ids
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        let timestamp = now_iso();
        for template in &mut self.doc.templates {
            if let Some(order) = new_order.get(&template.id)
                && template.order != *order
            {
                template.order = *order;
                template.updated_at = timestamp.clone();
            }
        }
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    pub fn save_template(&mut self, draft: &PromptTemplateDraft) -> Result<String, String> {
        let title = sanitize_text(&draft.title);
        let content = sanitize_text(&draft.content);
        if title.is_empty() {
            return Err("模板标题不能为空".to_string());
        }
        if content.is_empty() {
            return Err("Prompt 内容不能为空".to_string());
        }
        let category_id = if self
            .doc
            .categories
            .iter()
            .any(|category| category.id == draft.category_id)
        {
            draft.category_id.clone()
        } else {
            String::new()
        };
        let description = sanitize_text(&draft.description);
        let tags = parse_tags_text(&draft.tags);
        let timestamp = now_iso();
        let target_id = match draft.id.as_deref().filter(|id| !id.is_empty()) {
            Some(existing_id) if self.doc.templates.iter().any(|t| t.id == existing_id) => {
                let index = self
                    .doc
                    .templates
                    .iter()
                    .position(|t| t.id == existing_id)
                    .unwrap();
                let current = &mut self.doc.templates[index];
                current.title = title;
                current.content = content.clone();
                current.category_id = category_id;
                current.description = description;
                current.tags = tags;
                current.variables = parse_prompt_variables(&content);
                current.is_favorite = draft.is_favorite;
                current.updated_at = timestamp.clone();
                current.id.clone()
            }
            _ => {
                let id = new_id("tpl");
                let order = self
                    .doc
                    .templates
                    .iter()
                    .map(|template| template.order)
                    .max()
                    .unwrap_or(-1)
                    + 1;
                self.doc.templates.push(PromptTemplate {
                    id: id.clone(),
                    title,
                    content: content.clone(),
                    category_id,
                    description,
                    tags,
                    variables: parse_prompt_variables(&content),
                    is_favorite: draft.is_favorite,
                    is_system: false,
                    usage_count: 0,
                    order,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                });
                id
            }
        };
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(target_id)
    }

    pub fn delete_template(&mut self, id: &str) -> bool {
        let before = self.doc.templates.len();
        self.doc.templates.retain(|template| template.id != id);
        let removed = before != self.doc.templates.len();
        if removed {
            self.doc.updated_at = now_iso();
        }
        removed
    }

    pub fn toggle_favorite(&mut self, id: &str) -> Result<bool, String> {
        let timestamp = now_iso();
        let Some(template) = self.doc.templates.iter_mut().find(|item| item.id == id) else {
            return Err("模板不存在".to_string());
        };
        template.is_favorite = !template.is_favorite;
        template.updated_at = timestamp.clone();
        self.doc.updated_at = timestamp;
        Ok(template.is_favorite)
    }

    /// 记录一次模板使用（使用次数 +1）。
    pub fn record_template_use(&mut self, id: &str) -> Result<(), String> {
        let timestamp = now_iso();
        let Some(template) = self.doc.templates.iter_mut().find(|item| item.id == id) else {
            return Err("模板不存在".to_string());
        };
        template.usage_count += 1;
        template.updated_at = timestamp.clone();
        self.doc.updated_at = timestamp;
        Ok(())
    }

    /// 导出 JSON（与 Web 版 `PromptExportDocument` 同结构，含旧版 Prompt 导出字段）。
    pub fn export_json(
        &self,
        template_ids: Option<&[String]>,
        include_categories: bool,
    ) -> Result<String, String> {
        let selected: HashSet<&str> = template_ids
            .map(|ids| ids.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let templates: Vec<&PromptTemplate> = self
            .doc
            .templates
            .iter()
            .filter(|template| selected.is_empty() || selected.contains(template.id.as_str()))
            .collect();
        let used_categories: HashSet<&str> = templates
            .iter()
            .map(|template| template.category_id.as_str())
            .filter(|id| !id.is_empty())
            .collect();

        let mut template_values = Vec::new();
        for template in &templates {
            let mut object = Map::new();
            object.insert("title".into(), json!(template.title));
            object.insert("content".into(), json!(template.content));
            object.insert("description".into(), json!(template.description));
            object.insert("tags".into(), json!(template.tags));
            if !template.category_id.is_empty() {
                object.insert("category_id".into(), json!(template.category_id));
            }
            template_values.push(Value::Object(object));
        }

        let mut document = Map::new();
        document.insert("version".into(), json!("1.0"));
        document.insert("export_time".into(), json!(now_iso()));
        document.insert("templates".into(), Value::Array(template_values));
        if include_categories && !used_categories.is_empty() {
            let categories: Vec<Value> = self
                .doc
                .categories
                .iter()
                .filter(|category| used_categories.contains(category.id.as_str()))
                .map(|category| {
                    json!({"id": category.id, "name": category.name, "icon": category.icon})
                })
                .collect();
            document.insert("categories".into(), Value::Array(categories));
        }
        serde_json::to_string_pretty(&Value::Object(document))
            .map_err(|error| format!("序列化 Prompt 导出 JSON 失败：{error}"))
    }

    /// 导入 Prompt JSON：兼容 Web 导出的 `{version, export_time, templates, categories}`，
    /// 旧版 Python `{success, data, json}` 包装以及单个 `json` 字符串字段。
    pub fn import_json(
        &mut self,
        input: &str,
        overwrite: bool,
    ) -> Result<PromptImportSummary, String> {
        let parsed = parse_json(input, "Prompt 导入")?;
        let document = unwrap_prompt_export(&parsed)?;
        let timestamp = now_iso();
        let mut categories = self.doc.categories.clone();
        let mut templates = self.doc.templates.clone();
        let mut category_map: HashMap<String, String> = HashMap::new();
        let mut summary = PromptImportSummary::default();

        for category in document
            .get("categories")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let name = json_text(&category, "name");
            if name.is_empty() {
                continue;
            }
            if let Some(existing) = categories.iter().find(|item| item.name == name) {
                let source_id = json_text(&category, "id");
                if !source_id.is_empty() {
                    category_map.insert(source_id, existing.id.clone());
                }
                continue;
            }
            let id = new_id("pcat");
            let order = categories
                .iter()
                .map(|item| item.order)
                .max()
                .unwrap_or(-1)
                + 1;
            categories.push(PromptCategory {
                id: id.clone(),
                name,
                icon: json_text(&category, "icon"),
                order,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
            let source_id = json_text(&category, "id");
            if !source_id.is_empty() {
                category_map.insert(source_id, id);
            }
        }

        for imported in document
            .get("templates")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let title = json_text(&imported, "title");
            let content = json_text(&imported, "content");
            if title.is_empty() || content.is_empty() {
                summary.errors.push("模板缺少标题或内容".to_string());
                continue;
            }
            let description = json_text(&imported, "description");
            let tags = sanitize_tags(&json_string_array(&imported, "tags"));
            let category_id = {
                let source_category = json_text(&imported, "category_id");
                if source_category.is_empty() {
                    String::new()
                } else {
                    category_map.get(&source_category).cloned().unwrap_or_default()
                }
            };
            let existing_index = templates.iter().position(|item| item.title == title);
            if let Some(index) = existing_index {
                if overwrite {
                    let current = &mut templates[index];
                    current.title = title;
                    current.content = content.clone();
                    current.description = description;
                    current.tags = tags;
                    current.category_id = category_id;
                    current.variables = parse_prompt_variables(&content);
                    current.updated_at = timestamp.clone();
                    summary.imported += 1;
                } else {
                    summary.skipped += 1;
                }
                continue;
            }
            let order = templates
                .iter()
                .map(|item| item.order)
                .max()
                .unwrap_or(-1)
                + 1;
            templates.push(PromptTemplate {
                id: new_id("tpl"),
                title,
                content: content.clone(),
                category_id,
                description,
                tags,
                variables: parse_prompt_variables(&content),
                is_favorite: false,
                is_system: false,
                usage_count: 0,
                order,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
            summary.imported += 1;
        }

        categories.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        templates.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        self.doc.categories = categories;
        self.doc.templates = templates;
        self.doc.updated_at = timestamp;
        Ok(summary)
    }

    fn resort(&mut self) {
        self.doc.categories.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        self.doc.templates.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
    }

    /// 供父级搜索弹窗使用。
    pub fn search(&self, query_lower: &str) -> Vec<(String, String, String)> {
        let mut results = Vec::new();
        for template in &self.doc.templates {
            let haystack = format!(
                "{} {} {} {} {}",
                template.title,
                template.content,
                template.description,
                template.tags.join(" "),
                self.category_name(&template.category_id)
            )
            .to_lowercase();
            if query_lower.is_empty() || haystack.contains(query_lower) {
                results.push((
                    "prompts".to_string(),
                    template.id.clone(),
                    template.title.clone(),
                ));
            }
        }
        results
    }

    /// 非敏感复核草稿：输出模板元信息、变量列表与正文，供人工复核。
    pub fn review(&self, id: &str) -> Option<String> {
        let template = self.find_template(id)?;
        let mut output = String::new();
        output.push_str("[Prompt 模板复核草稿]\n");
        output.push_str(&format!("标题：{}\n", template.title));
        output.push_str(&format!(
            "分类：{}\n",
            self.category_name(&template.category_id)
        ));
        if !template.description.is_empty() {
            output.push_str(&format!("说明：{}\n", template.description));
        }
        if !template.tags.is_empty() {
            output.push_str(&format!("标签：{}\n", template.tags.join(", ")));
        }
        if template.variables.is_empty() {
            output.push_str("变量：无\n");
        } else {
            output.push_str("变量：\n");
            for variable in &template.variables {
                let options = if variable.options.is_empty() {
                    String::new()
                } else {
                    format!("，选项：{}", variable.options.join(" / "))
                };
                output.push_str(&format!(
                    "- {}（{}，默认：{}）{}\n",
                    variable.name, variable.kind, variable.default_value, options
                ));
            }
        }
        output.push_str("正文：\n");
        output.push_str(&template.content);
        Some(output)
    }
}

/// 拆掉旧版 Python 导出响应包装，取出真正的导出文档对象。
fn unwrap_prompt_export(root: &Value) -> Result<Value, String> {
    if root.get("templates").is_some() || root.get("categories").is_some() {
        return Ok(root.clone());
    }
    if let Some(json_text) = root.get("json").and_then(Value::as_str) {
        return parse_json(json_text, "Prompt 导入");
    }
    if let Some(data) = root.get("data")
        && (data.get("templates").is_some() || data.get("categories").is_some())
    {
        return Ok(data.clone());
    }
    Err("无法识别的 Prompt JSON：需要导出文档（templates/categories）".to_string())
}

/// 分类卡片的拖拽载荷，只有分类列表的落点会接收。
struct PromptCategoryDrag(String);

/// 模板卡片的拖拽载荷，只有模板列表的落点会接收。
struct PromptTemplateDrag(String);

/// Prompt 页面临时交互状态（不落盘）。
pub(crate) struct PromptsUi {
    pub selected_category: String,
    pub selected_id: Option<String>,
    pub editing: bool,
    pub draft: PromptTemplateDraft,
    pub var_values: Vec<(String, String)>,
    pub filled_preview: String,
    pub show_import: bool,
    pub import_text: String,
    pub export_text: String,
    pub overwrite: bool,
    pub show_category_form: bool,
    /// 为 Some 时分类表单处于编辑状态。
    pub editing_category_id: Option<String>,
    pub category_name: String,
    pub category_icon: String,
    pub status: Option<(bool, String)>,
}

impl Default for PromptsUi {
    fn default() -> Self {
        Self {
            selected_category: String::new(),
            selected_id: None,
            editing: false,
            draft: PromptTemplateDraft::default(),
            var_values: Vec::new(),
            filled_preview: String::new(),
            show_import: false,
            import_text: String::new(),
            export_text: String::new(),
            overwrite: false,
            show_category_form: false,
            editing_category_id: None,
            category_name: String::new(),
            category_icon: String::new(),
            status: None,
        }
    }
}

impl PromptsUi {
    pub fn load_draft(&mut self, state: &PromptsState, id: &str) {
        if let Some(template) = state.find_template(id) {
            self.selected_id = Some(template.id.clone());
            self.selected_category = template.category_id.clone();
            self.draft = PromptTemplateDraft {
                id: Some(template.id.clone()),
                title: template.title.clone(),
                content: template.content.clone(),
                category_id: template.category_id.clone(),
                description: template.description.clone(),
                tags: tags_to_text(&template.tags),
                is_favorite: template.is_favorite,
            };
            self.var_values.clear();
            self.filled_preview.clear();
            self.editing = true;
        }
    }

    pub fn start_new(&mut self) {
        self.selected_id = None;
        self.draft = PromptTemplateDraft {
            category_id: self.selected_category.clone(),
            ..Default::default()
        };
        self.var_values.clear();
        self.filled_preview.clear();
        self.editing = true;
    }
}

/// 保存失败仅恢复提交前的文档，不重置模板草稿和填充预览。
fn persist_prompts(
    state: &mut PromptsState,
    view: &mut PromptsUi,
    db: &Connection,
    before: PromptsDocument,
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

/// 渲染 Prompt 模板库页面。
pub(crate) fn render(ui: &mut Ui<'_>, state: &mut PromptsState, view: &mut PromptsUi, db: &Connection) {
    if !view.selected_category.is_empty()
        && !state
            .doc
            .categories
            .iter()
            .any(|category| category.id == view.selected_category)
    {
        view.selected_category.clear();
    }

    let mut editor_category_options: Vec<(String, String)> =
        vec![(String::new(), "未分类".to_string())];
    for category in &state.doc.categories {
        let label = if category.icon.is_empty() {
            category.name.clone()
        } else {
            format!("{} {}", category.icon, category.name)
        };
        editor_category_options.push((category.id.clone(), label));
    }

    let template_count = state.doc.templates.len();
    let category_count = state.doc.categories.len();
    let filtered: Vec<PromptTemplate> = state
        .doc
        .templates
        .iter()
        .filter(|template| {
            view.selected_category.is_empty() || template.category_id == view.selected_category
        })
        .cloned()
        .collect();

    ui.column().w_fill().gap(12).children(|ui| {
        // 宿主 header 已显示「提示词模板」标题，页面只保留摘要与主次操作。
        ui_kit::toolbar(ui).children(|ui| {
            ui.badge(format!("{template_count} 个模板 / {category_count} 个分类"));
            ui.spacer();
            if ui.button("新建模板").primary().clicked() {
                view.start_new();
            }
            if ui.button("新建分类").outline().clicked() {
                if view.show_category_form && view.editing_category_id.is_none() {
                    view.show_category_form = false;
                } else {
                    view.show_category_form = true;
                    view.editing_category_id = None;
                    view.category_name.clear();
                    view.category_icon.clear();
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

        let mut category_drop: Option<(String, String)> = None;
        let mut edit_category_requested = false;
        ui_kit::panel(ui).children(|ui| {
            ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                ui.text("模板分类").font_semibold().tooltip("点击筛选，拖动调整顺序");
                ui.spacer();
                if !view.selected_category.is_empty() {
                    if ui.button("编辑分类").small().clicked() {
                        edit_category_requested = true;
                    }
                    if ui_kit::confirm(ui, &view.selected_category, "删除分类", "保留全部模板，放入未分类。") {
                        let category_id = view.selected_category.clone();
                        let before = state.doc.clone();
                        if state.delete_category(&category_id) {
                            if persist_prompts(state, view, db, before) {
                                view.selected_category.clear();
                                view.status = Some((true, "已删除分类，模板归入未分类".to_string()));
                            }
                        }
                    }
                }
            });
            ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                let all_selected = view.selected_category.is_empty();
                let (_, all_card) = ui.key("prompt-category-all", |ui| {
                    ui_kit::chip_card(ui, all_selected).children_with_response(|ui| {
                        ui.text("全部分类").font_semibold();
                        ui.row().gap(4).items_center().children(|ui| {
                            ui.text(format!("{template_count} 个模板")).text_sm().muted();
                            if all_selected {
                                ui_kit::selected_badge(ui);
                            }
                        });
                    })
                });
                if all_card.clicked() {
                    view.selected_category.clear();
                }
                for category in &state.doc.categories {
                    let label = if category.icon.is_empty() {
                        category.name.clone()
                    } else {
                        format!("{} {}", category.icon, category.name)
                    };
                    let count = state
                        .doc
                        .templates
                        .iter()
                        .filter(|template| template.category_id == category.id)
                        .count();
                    let selected = view.selected_category == category.id;
                    let (_, card) = ui.key(format!("prompt-category-{}", category.id), |ui| {
                        ui_kit::chip_card(ui, selected).children_with_response(|ui| {
                            ui.text(label.clone()).font_semibold();
                            ui.row().gap(4).items_center().children(|ui| {
                                ui.text(format!("{count} 个模板")).text_sm().muted();
                                if selected {
                                    ui_kit::selected_badge(ui);
                                }
                            });
                        })
                    });
                    let dragging = ui.drag_source(&card, || PromptCategoryDrag(category.id.clone()));
                    let (hovered, dropped) = {
                        let mut target = ui.drop_target::<PromptCategoryDrag>(&card);
                        (target.hovered(), target.drop())
                    };
                    if dragging || hovered {
                        ui.set_cursor(cpui::CursorIcon::Grabbing);
                    }
                    if let Some(PromptCategoryDrag(source_id)) = dropped {
                        category_drop = Some((source_id, category.id.clone()));
                    }
                    if card.clicked() && !dragging {
                        view.selected_category = category.id.clone();
                    }
                }
            });
        });

        if let Some((source_id, target_id)) = category_drop {
            let before = state.doc.clone();
            if state.reorder_categories(&source_id, &target_id)
                && persist_prompts(state, view, db, before)
            {
                view.status = Some((true, "已调整分类顺序".to_string()));
            }
        }
        if edit_category_requested
            && let Some(category) = state
                .doc
                .categories
                .iter()
                .find(|item| item.id == view.selected_category)
        {
            view.show_category_form = true;
            view.editing_category_id = Some(category.id.clone());
            view.category_name = category.name.clone();
            view.category_icon = category.icon.clone();
        }

        if view.show_category_form {
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.editing_category_id.is_some() {
                    "编辑分类"
                } else {
                    "新建分类"
                })
                .font_semibold();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut view.category_name).placeholder("分类名称");
                    ui.text_input(&mut view.category_icon).placeholder("图标（可选，如 📌）").w(160);
                });
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存分类").primary().clicked() {
                        let name = view.category_name.clone();
                        let icon = view.category_icon.clone();
                        let editing_id = view.editing_category_id.clone();
                        let before = state.doc.clone();
                        match state.save_category(editing_id.as_deref(), &name, &icon) {
                            Ok(category_id) => {
                                if persist_prompts(state, view, db, before) {
                                    view.selected_category = category_id;
                                    view.category_name.clear();
                                    view.category_icon.clear();
                                    view.editing_category_id = None;
                                    view.show_category_form = false;
                                    view.status = Some((true, "已保存分类".to_string()));
                                }
                            }
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("取消").outline().clicked() {
                        view.show_category_form = false;
                        view.editing_category_id = None;
                        view.category_name.clear();
                        view.category_icon.clear();
                    }
                });
            });
        }

        if view.show_import {
            ui_kit::panel(ui).children(|ui| {
                ui.text("导入 / 导出 Prompt JSON").font_semibold();
                ui.text("导入兼容 Web Prompt 导出、旧版 Prompt 导出与旧版 Python 响应包装；按分类名称合并、按模板标题去重。")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.import_text)
                    .multiline(6)
                    .mono()
                    .placeholder("{\"version\":\"1.0\",\"templates\":[...]}");
                ui.checkbox(&mut view.overwrite, "同名模板覆盖（默认跳过）");
                ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                    if ui.button("导入 JSON").primary().clicked() {
                        let text = view.import_text.clone();
                        let overwrite = view.overwrite;
                        let before = state.doc.clone();
                        match state.import_json(&text, overwrite) {
                            Ok(summary) => {
                                if persist_prompts(state, view, db, before) {
                                    let mut message = format!(
                                        "已导入 {} 个模板，跳过 {} 个",
                                        summary.imported, summary.skipped
                                    );
                                    if !summary.errors.is_empty() {
                                        message.push_str(&format!(
                                            "，{} 条错误：{}",
                                            summary.errors.len(),
                                            summary.errors.join("；")
                                        ));
                                    }
                                    view.status = Some((true, message));
                                }
                            }
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("导出全部 JSON").clicked() {
                        match state.export_json(None, true) {
                            Ok(text) => view.export_text = text,
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("导出当前分类 JSON").clicked() {
                        let ids: Vec<String> = if view.selected_category.is_empty() {
                            Vec::new()
                        } else {
                            state
                                .doc
                                .templates
                                .iter()
                                .filter(|template| {
                                    template.category_id == view.selected_category
                                })
                                .map(|template| template.id.clone())
                                .collect()
                        };
                        match state.export_json(
                            if ids.is_empty() { None } else { Some(&ids) },
                            true,
                        ) {
                            Ok(text) => view.export_text = text,
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("复制导出结果").clicked() && !view.export_text.is_empty() {
                        ui.copy_text(view.export_text.clone());
                    }
                });
                if !view.export_text.is_empty() {
                    ui.text("导出结果").text_sm().muted();
                    ui.textarea(&mut view.export_text).multiline(6).mono().read_only();
                }
            });
        }

        let mut edit_id: Option<String> = None;
        let mut delete_id: Option<String> = None;
        let mut favorite_id: Option<String> = None;
        let mut template_drop: Option<(String, String)> = None;
        ui.column().w_fill().gap(8).children(|ui| {
            if filtered.is_empty() {
                ui_kit::empty_state(
                    ui,
                    "当前筛选下没有模板",
                    "点击「新建模板」添加，或切换到其他分类查看。",
                );
            } else {
                ui.text("拖拽模板卡片到同分类的另一条模板上可调整顺序，松手后立即保存。")
                    .text_sm()
                    .muted();
            }
            for template in &filtered {
                let selected = view.selected_id.as_deref() == Some(template.id.as_str());
                let (_, card) = ui.key(&template.id, |ui| {
                    ui_kit::item_card(ui, selected).children_with_response(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(&template.title).font_semibold();
                            if template.is_favorite {
                                ui.badge("已收藏").warning();
                            }
                            if template.is_system {
                                ui.badge("系统").primary();
                            }
                            if selected {
                                ui_kit::selected_badge(ui);
                            }
                            ui.spacer();
                            if ui.button(if template.is_favorite {
                                "取消收藏"
                            } else {
                                "收藏"
                            })
                            .small()
                            .clicked()
                            {
                                favorite_id = Some(template.id.clone());
                            }
                            if ui.button("编辑").small().clicked() {
                                edit_id = Some(template.id.clone());
                            }
                            if ui_kit::confirm(ui, &template.id, "删除", "这份提示词模板将无法恢复。") {
                                delete_id = Some(template.id.clone());
                            }
                        });
                        ui.text(format!(
                            "{} · 已使用 {} 次",
                            state.category_name(&template.category_id),
                            template.usage_count
                        ))
                        .text_sm()
                        .muted();
                        if !template.description.is_empty() {
                            ui.text(&template.description).text_sm();
                        }
                        if !template.tags.is_empty() {
                            ui.row().gap(4).flex_wrap().children(|ui| {
                                for tag in &template.tags {
                                    ui_kit::tag(ui, tag.clone());
                                }
                            });
                        }
                        let preview: String = template.content.chars().take(120).collect();
                        ui.text(preview).text_sm().muted();
                    })
                });
                let dragging = ui.drag_source(&card, || PromptTemplateDrag(template.id.clone()));
                let (hovered, dropped) = {
                    let mut target = ui.drop_target::<PromptTemplateDrag>(&card);
                    (target.hovered(), target.drop())
                };
                if dragging || hovered {
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                }
                if let Some(PromptTemplateDrag(source_id)) = dropped {
                    template_drop = Some((source_id, template.id.clone()));
                }
            }
        });

        if let Some((source_id, target_id)) = template_drop {
            let source_lane = state
                .find_template(&source_id)
                .map(|template| template.category_id.clone());
            let target_lane = state
                .find_template(&target_id)
                .map(|template| template.category_id.clone());
            match (source_lane, target_lane) {
                (Some(source_lane), Some(target_lane)) if source_lane == target_lane => {
                    let before = state.doc.clone();
                    if state.reorder_templates(&target_lane, &source_id, &target_id)
                        && persist_prompts(state, view, db, before)
                    {
                        view.status = Some((true, "已调整模板顺序".to_string()));
                    }
                }
                _ => {
                    view.status = Some((false, "模板只能在同一分类内拖拽排序".to_string()));
                }
            }
        }

        if let Some(id) = favorite_id {
            let before = state.doc.clone();
            match state.toggle_favorite(&id) {
                Ok(is_favorite) => {
                    if persist_prompts(state, view, db, before) {
                        view.status = Some((
                            true,
                            if is_favorite {
                                "已收藏模板".to_string()
                            } else {
                                "已取消收藏".to_string()
                            },
                        ));
                    }
                }
                Err(error) => view.status = Some((false, error)),
            }
        }
        if let Some(id) = edit_id {
            view.load_draft(state, &id);
        }
        if let Some(id) = delete_id {
            let before = state.doc.clone();
            if state.delete_template(&id) {
                if persist_prompts(state, view, db, before) {
                    if view.draft.id.as_deref() == Some(id.as_str()) {
                        view.editing = false;
                        view.selected_id = None;
                    }
                    view.status = Some((true, "已删除模板".to_string()));
                }
            }
        }

        if view.editing {
            let categories_for_editor = editor_category_options.clone();
            let mut save = false;
            let mut cancel = false;
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.draft.id.is_some() {
                    "编辑模板"
                } else {
                    "新建模板"
                })
                .font_semibold();
                ui.text("标题").text_sm().muted();
                ui.text_input(&mut view.draft.title).placeholder("模板标题");
                ui.text("分类").text_sm().muted();
                ui.select(&mut view.draft.category_id, &categories_for_editor).w_fill();
                ui.text("说明").text_sm().muted();
                ui.text_input(&mut view.draft.description).placeholder("一句话说明用途");
                ui.text("标签（逗号分隔）").text_sm().muted();
                ui.text_input(&mut view.draft.tags).placeholder("例如：代码, 重构");
                ui.checkbox(&mut view.draft.is_favorite, "收藏");
                ui.text("正文（支持 {{变量}}、{{变量:默认值}}、{{变量|选项1|选项2}}）")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.draft.content)
                    .multiline(8)
                    .placeholder("请解释以下代码：\n{{code}}");
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存模板").primary().clicked() {
                        save = true;
                    }
                    if ui.button("取消").outline().clicked() {
                        cancel = true;
                    }
                });
            });
            if save {
                let draft = view.draft.clone();
                let before = state.doc.clone();
                match state.save_template(&draft) {
                    Ok(saved_id) => {
                        if persist_prompts(state, view, db, before) {
                            view.load_draft(state, &saved_id);
                            view.status = Some((true, "已保存模板".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel {
                view.editing = false;
            }

            // 变量填充预览：变量列表随正文实时变化，列表不一致时按新默认值重置。
            let variables = parse_prompt_variables(&view.draft.content);
            let current_names: Vec<String> =
                view.var_values.iter().map(|(name, _)| name.clone()).collect();
            let expected_names: Vec<String> =
                variables.iter().map(|item| item.name.clone()).collect();
            if current_names != expected_names {
                view.var_values = variables
                    .iter()
                    .map(|item| (item.name.clone(), item.default_value.clone()))
                    .collect();
            }

            if !variables.is_empty() || !view.draft.content.is_empty() {
                ui_kit::panel(ui).children(|ui| {
                    ui.text("变量填充").font_semibold();
                    if variables.is_empty() {
                        ui.text("正文中没有可识别的 {{变量}}。").text_sm().muted();
                    }
                    for (index, variable) in variables.iter().enumerate() {
                        ui.text(format!(
                            "{}{}",
                            variable.name,
                            if variable.options.is_empty() {
                                String::new()
                            } else {
                                format!("（可选：{}）", variable.options.join(" / "))
                            }
                        ))
                        .text_sm()
                        .muted();
                        if let Some((_, value)) = view.var_values.get_mut(index) {
                            ui.text_input(value).placeholder(variable.default_value.clone());
                        }
                    }
                    ui.row().gap(8).children(|ui| {
                        if ui.button("生成填充预览").primary().clicked() {
                            view.filled_preview =
                                fill_prompt_template(&view.draft.content, &view.var_values);
                        }
                        if ui.button("使用并复制").clicked() {
                            view.filled_preview =
                                fill_prompt_template(&view.draft.content, &view.var_values);
                            let before = state.doc.clone();
                            if let Some(id) = view.draft.id.clone()
                                && let Err(error) = state.record_template_use(&id)
                            {
                                view.status = Some((false, error));
                            } else if persist_prompts(state, view, db, before) {
                                view.status = Some((true, "已记录使用并填入预览".to_string()));
                            }
                            ui.copy_text(view.filled_preview.clone());
                        }
                    });
                    if !view.filled_preview.is_empty() {
                        ui.text("填充结果").text_sm().muted();
                        ui.textarea(&mut view.filled_preview).multiline(6).read_only();
                    }
                });
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> PromptsState {
        PromptsState::load(None).unwrap()
    }

    #[test]
    fn persist_prompts_query_only_undoes_overwrite_import() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
        )
        .unwrap();
        let mut state = state();
        state.save(&db).unwrap();
        db.execute_batch("PRAGMA query_only = ON").unwrap();
        let mut view = PromptsUi::default();
        view.import_text = r#"{"templates":[{"title":"代码解释","content":"覆盖内容"}]}"#.into();
        let before = state.doc.clone();
        let summary = state.import_json(&view.import_text, true).unwrap();
        assert_eq!(summary.imported, 1);
        assert_eq!(state.find_template("tpl_code_explain").unwrap().content, "覆盖内容");
        assert!(!persist_prompts(&mut state, &mut view, &db, before));
        let raw = storage::read_document(&db, storage::KEY_PROMPTS)
            .unwrap()
            .unwrap();
        assert!(!raw.contains("覆盖内容"));
        assert!(serde_json::to_string(&state.doc).unwrap() == raw);
        assert!(view.import_text.contains("覆盖内容"));
    }

    #[test]
    fn parses_variables_like_web() {
        let variables = parse_prompt_variables(
            "请用{{language:python}}解释{{focus|性能|可读性}}，重复 {{language:python}}，空 {{bad|}} 与 {{x:def|a|b}}",
        );
        assert_eq!(variables.len(), 3);
        assert_eq!(variables[0].name, "language");
        assert_eq!(variables[0].kind, "text");
        assert_eq!(variables[0].default_value, "python");
        assert!(variables[0].options.is_empty());
        assert_eq!(variables[1].name, "focus");
        assert_eq!(variables[1].kind, "select");
        assert_eq!(variables[1].default_value, "性能");
        assert_eq!(variables[1].options, vec!["性能", "可读性"]);
        assert_eq!(variables[2].name, "x");
        assert_eq!(variables[2].kind, "select");
        assert_eq!(variables[2].default_value, "def");
        assert_eq!(variables[2].options, vec!["a", "b"]);
    }

    #[test]
    fn fills_variables_with_priority() {
        let content = "{{a:默认}} {{b|x|y}} {{c}}";
        let values = vec![("a".to_string(), "给定".to_string())];
        assert_eq!(
            fill_prompt_template(content, &values),
            "给定 x "
        );
        let values = vec![("b".to_string(), "y".to_string())];
        assert_eq!(fill_prompt_template(content, &values), "默认 y ");
        let values = vec![("c".to_string(), String::new())];
        assert_eq!(fill_prompt_template(content, &values), "默认 x ");
    }

    #[test]
    fn default_state_matches_web_defaults() {
        let state = state();
        assert_eq!(state.doc.categories.len(), 5);
        assert_eq!(state.doc.categories[0].id, "cat_coding");
        assert_eq!(state.doc.templates.len(), 10);
        let explain = state.find_template("tpl_code_explain").unwrap();
        assert!(explain.is_system);
        assert_eq!(explain.category_id, "cat_coding");
        assert_eq!(
            explain
                .variables
                .iter()
                .map(|v| v.name.as_str())
                .collect::<Vec<_>>(),
            vec!["language", "code"]
        );
    }

    #[test]
    fn explicit_empty_templates_is_preserved_not_defaulted() {
        let raw = json!({
            "version": 1,
            "updatedAt": "2026-01-01T00:00:00.000Z",
            "categories": [],
            "templates": []
        });
        let state = PromptsState::load(Some(&raw.to_string())).unwrap();
        assert!(state.doc.categories.is_empty());
        assert!(state.doc.templates.is_empty());
    }

    #[test]
    fn missing_or_null_fields_fall_back_to_defaults() {
        let raw = json!({"version": 1, "categories": null});
        let state = PromptsState::load(Some(&raw.to_string())).unwrap();
        assert_eq!(state.doc.categories.len(), 5);
        assert_eq!(state.doc.templates.len(), 10);
    }

    #[test]
    fn save_two_templates_and_use_increments_usage() {
        let mut state = state();
        let id = state
            .save_template(&PromptTemplateDraft {
                id: None,
                title: "新模板: {{a}}".into(),
                content: "你好 {{name:世界}}".into(),
                category_id: "cat_other".into(),
                description: "说明".into(),
                tags: "标签1, 标签2".into(),
                is_favorite: true,
            })
            .unwrap();
        let template = state.find_template(&id).unwrap();
        assert_eq!(template.variables[0].name, "name");
        assert_eq!(template.tags, vec!["标签1", "标签2"]);
        let filled = fill_prompt_template(
            &state.find_template(&id).unwrap().content,
            &[("name".to_string(), "狗狗".to_string())],
        );
        assert_eq!(filled, "你好 狗狗");
        state.record_template_use(&id).unwrap();
        assert_eq!(state.find_template(&id).unwrap().usage_count, 1);
        let toggled = state.toggle_favorite(&id).unwrap();
        assert!(!toggled);
    }

    #[test]
    fn export_and_import_round_trip_merges_categories_by_name() {
        let state = state();
        let json_text = state.export_json(Some(&["tpl_code_explain".to_string()]), true).unwrap();
        let value: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(value["version"], "1.0");
        assert!(value.get("export_time").is_some());
        assert_eq!(value["templates"][0]["title"], "代码解释");
        assert_eq!(value["templates"][0]["category_id"], "cat_coding");
        assert_eq!(value["categories"][0]["id"], "cat_coding");

        let mut target = PromptsState::load(Some(&json!({"categories": [], "templates": []}).to_string())).unwrap();
        let summary = target.import_json(&json_text, false).unwrap();
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.skipped, 0);
        assert_eq!(target.doc.categories.len(), 1);
        assert_eq!(target.doc.templates[0].category_id, target.doc.categories[0].id);
        let again = target.import_json(&json_text, false).unwrap();
        assert_eq!(again.skipped, 1);
        let overwrite = target.import_json(&json_text, true).unwrap();
        assert_eq!(overwrite.imported, 1);
        assert_eq!(target.doc.templates.len(), 1);
    }

    #[test]
    fn import_accepts_legacy_python_envelope() {
        let export = json!({
            "version": "1.0",
            "export_time": "2026-01-01T00:00:00",
            "templates": [
                {"title": "旧模板", "content": "输出 {{x:1}}", "description": "旧说明", "tags": ["旧"]},
                {"title": "", "content": "无标题"}
            ],
            "categories": [{"id": "old-cat", "name": "旧分类", "icon": "📌"}]
        });
        let envelope = json!({"success": true, "data": export, "json": export.to_string()});
        let mut state = PromptsState::load(Some(&json!({"categories": [], "templates": []}).to_string())).unwrap();
        let summary = state.import_json(&envelope.to_string(), false).unwrap();
        assert_eq!(summary.imported, 1);
        assert_eq!(summary.errors, vec!["模板缺少标题或内容"]);
        assert_eq!(state.doc.categories[0].name, "旧分类");
        assert_eq!(state.doc.templates[0].variables[0].name, "x");
    }

    #[test]
    fn delete_category_clears_template_category() {
        let mut state = state();
        assert!(state.delete_category("cat_coding"));
        for template in &state.doc.templates {
            if template.category_id == "cat_coding" {
                panic!("分类未清空");
            }
        }
        assert_eq!(state.category_name(""), "未分类");
    }

    #[test]
    fn edit_category_updates_name_icon_and_keeps_id() {
        let mut state = state();
        let updated = state.save_category(Some("cat_coding"), "研发", "🛠").unwrap();
        assert_eq!(updated, "cat_coding");
        let category = state
            .doc
            .categories
            .iter()
            .find(|item| item.id == "cat_coding")
            .unwrap();
        assert_eq!(category.name, "研发");
        assert_eq!(category.icon, "🛠");
        assert!(state.save_category(Some("missing"), "新分类", "").is_ok());
        assert_eq!(state.doc.categories.len(), 6);
    }

    #[test]
    fn reorder_categories_and_templates_persists_without_order_collisions() {
        let mut state = state();
        // 分类：把第一个分类拖到最后一个位置。
        assert!(state.reorder_categories("cat_coding", "cat_other"));
        let names: Vec<String> = state
            .doc
            .categories
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(
            names,
            vec!["写作创作", "翻译润色", "分析总结", "其他", "编程开发"]
        );
        assert!(!state.reorder_categories("cat_coding", "cat_coding"));
        assert!(!state.reorder_categories("missing", "cat_other"));

        // 模板：编程开发内把「代码解释」拖到最后一条程序类模板之后。
        assert!(state.reorder_templates("cat_coding", "tpl_code_explain", "tpl_regex"));
        let coding_titles: Vec<String> = state
            .doc
            .templates
            .iter()
            .filter(|item| item.category_id == "cat_coding")
            .map(|item| item.title.clone())
            .collect();
        assert_eq!(
            coding_titles,
            vec!["代码优化", "Bug 修复", "SQL 生成", "正则表达式", "代码解释"]
        );
        // 全局 order 保持严格递增，不产生跨分类重复 order。
        let orders: Vec<i64> = state.doc.templates.iter().map(|item| item.order).collect();
        assert_eq!(orders, (0..10).collect::<Vec<i64>>());
        // 跨分类/同项/未知 id 不生效。
        assert!(!state.reorder_templates("cat_coding", "tpl_translate", "tpl_code_explain"));
        assert!(!state.reorder_templates("cat_coding", "tpl_code_explain", "tpl_code_explain"));
        assert!(!state.reorder_templates("cat_coding", "missing", "tpl_regex"));

        let db = Connection::open_in_memory().unwrap();
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .unwrap();
        state.save(&db).unwrap();
        let raw = storage::read_document(&db, storage::KEY_PROMPTS)
            .unwrap()
            .unwrap();
        let reloaded = PromptsState::load(Some(&raw)).unwrap();
        let category_names: Vec<String> = reloaded
            .doc
            .categories
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(category_names, names);
        let coding_titles: Vec<String> = reloaded
            .doc
            .templates
            .iter()
            .filter(|item| item.category_id == "cat_coding")
            .map(|item| item.title.clone())
            .collect();
        assert_eq!(
            coding_titles,
            vec!["代码优化", "Bug 修复", "SQL 生成", "正则表达式", "代码解释"]
        );
    }

    #[test]
    fn search_and_review_cover_template_content() {
        let state = state();
        let results = state.search("周报");
        assert!(results.iter().any(|(page, id, _)| page == "prompts" && id == "tpl_weekly_report"));
        let review = state.review("tpl_code_explain").unwrap();
        assert!(review.contains("代码解释"));
        assert!(review.contains("language"));
        assert!(review.contains("{{code}}"));
    }

    #[test]
    fn serialized_template_keeps_web_field_names() {
        let state = state();
        let value: Value = serde_json::to_value(&state.doc).unwrap();
        assert_eq!(value["templates"][0]["categoryId"], "cat_coding");
        assert_eq!(value["templates"][0]["isFavorite"], false);
        assert_eq!(value["templates"][0]["usageCount"], 0);
        assert_eq!(value["templates"][2]["variables"][0]["type"], "text");
        assert_eq!(value["templates"][2]["variables"][0]["defaultValue"], "python");
    }
}
