//! 本机会话只读导入：后台发现 Pi / Claude Code / Codex 日志，选择后只导入用户和助手可见问答。
use super::dashboard::logs;
use super::workspace::project_root;
use super::{Assistant, Chat, Session, Turn, agent_icon};
use cpui::{IconName as Icon, Ui};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

pub(super) const DIALOG: &str = "ai-import-sessions";
const NO_PROJECT: &str = "\u{1}";
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const AGENTS: [(&str, &str); 3] = [
    ("pi", "Pi"),
    ("claude", "Claude Code"),
    ("codex", "Codex"),
];

fn agent_label(agent: &str) -> &str {
    AGENTS
        .iter()
        .find(|(id, _)| *id == agent)
        .map_or(agent, |(_, name)| *name)
}

#[derive(Clone)]
struct Candidate {
    agent: &'static str,
    session_id: String,
    cwd: String,
    project: String,
    title: String,
    updated: i64,
    turns: usize,
    path: PathBuf,
}

#[derive(Default)]
struct ImportedTurn {
    question: String,
    answer: String,
    model: String,
    ts: Option<i64>,
}

#[derive(Default)]
struct ParsedSession {
    session_id: String,
    cwd: String,
    updated: Option<i64>,
    turns: Vec<ImportedTurn>,
}

#[derive(Default)]
struct PendingTurn {
    question: String,
    answer: String,
    model: String,
    ts: Option<i64>,
}

struct RawMessage {
    role: &'static str,
    text: String,
    model: String,
    ts: Option<i64>,
}

#[derive(Default)]
struct Discovery {
    candidates: Vec<Candidate>,
    errors: Vec<String>,
}

struct PendingImport {
    agent: &'static str,
    session_id: String,
    path: PathBuf,
    rx: mpsc::Receiver<Result<Option<ParsedSession>, String>>,
}

struct ReadyImport {
    agent: &'static str,
    session_id: String,
    path: PathBuf,
    result: Result<Option<ParsedSession>, String>,
}

#[derive(Default)]
pub(super) struct Import {
    loading: bool,
    loaded: bool,
    rx: Option<mpsc::Receiver<Result<Discovery, String>>>,
    candidates: Vec<Candidate>,
    pending: Option<PendingImport>,
    agent: String,
    project: String,
    error: String,
    notice: String,
    #[cfg(test)]
    pub(super) sources: Option<logs::Sources>,
}

fn summarize_errors(errors: Vec<String>) -> String {
    let total = errors.len();
    let mut text = errors.into_iter().take(3).collect::<Vec<_>>().join("；");
    if total > 3 {
        text.push_str(&format!("；另有 {} 项", total - 3));
    }
    text
}

impl Import {
    fn start_scan(&mut self, waker: cpui::Waker) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.error.clear();
        self.notice.clear();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        #[cfg(test)]
        let sources = self.sources.clone();
        std::thread::spawn(move || {
            #[cfg(test)]
            let result = match sources {
                Some(sources) => Ok(discover_in(&sources)),
                None => Ok(Discovery::default()),
            };
            #[cfg(not(test))]
            let result = logs::import_files().map(|(files, errors)| discover_files(files, errors));
            let _ = tx.send(result);
            waker.wake();
        });
    }

    fn start_import(&mut self, candidate: &Candidate, waker: cpui::Waker) {
        let agent = candidate.agent;
        let session_id = candidate.session_id.clone();
        let path = candidate.path.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(PendingImport {
            agent,
            session_id,
            path: path.clone(),
            rx,
        });
        self.notice.clear();
        std::thread::spawn(move || {
            let result = parse_session(agent, &path);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    fn poll_import(&mut self) -> Option<ReadyImport> {
        let rx = &self.pending.as_ref()?.rx;
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("会话读取中断".into()),
        };
        let pending = self.pending.take().expect("pending import checked");
        Some(ReadyImport {
            agent: pending.agent,
            session_id: pending.session_id,
            path: pending.path,
            result,
        })
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.rx = None;
                self.loading = false;
                match result {
                    Ok(discovery) => {
                        self.loaded = true;
                        self.candidates = discovery.candidates;
                        self.error = summarize_errors(discovery.errors);
                        if !self.project.is_empty()
                            && !self.candidates.iter().any(|c| project_key(c) == self.project)
                        {
                            self.project.clear();
                        }
                    }
                    Err(error) => self.error = error,
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                self.loading = false;
                self.error = "会话发现中断，请刷新重试。".into();
            }
        }
    }
}

fn project_key(candidate: &Candidate) -> &str {
    if candidate.project.is_empty() {
        NO_PROJECT
    } else {
        candidate.project.as_str()
    }
}

impl Assistant {
    pub(super) fn open_import(&mut self, waker: cpui::Waker) {
        self.import.notice.clear();
        if !self.import.loaded && !self.import.loading {
            self.import.start_scan(waker);
        }
    }

    pub(super) fn import_ui(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 切页时本页不再绘制，local 随之回收；重新进入先作废切页前未完成的导入。
        let continued = ui.local_mut(("ai-import-dialog-seen",), || false, |seen| {
            let continued = *seen;
            *seen = true;
            continued
        });
        if !continued {
            self.import.pending = None;
        }
        self.import.poll();
        if !ui.is_dialog_open(DIALOG) {
            // 关闭弹框或切页后对话框会被 CPUI 回收，此时迟到的导入结果不得再落库。
            self.import.pending = None;
            return;
        }
        let ready = self.import.poll_import();
        let busy = self.busy();
        let importing = self.import.pending.is_some() || ready.is_some();
        // 仅借用历史中的来源标识构建集合，避免每帧克隆全部历史。
        let imported: HashSet<(&str, &str)> = self
            .history
            .iter()
            .flat_map(|chat| {
                chat.turns
                    .iter()
                    .filter(|turn| !turn.session.is_empty())
                    .map(|turn| (turn.provider.as_str(), turn.session.as_str()))
            })
            .collect();
        let import = &mut self.import;
        let mut projects = BTreeSet::new();
        let mut has_no_project = false;
        for candidate in &import.candidates {
            if candidate.project.is_empty() {
                has_no_project = true;
            } else {
                projects.insert(candidate.project.as_str());
            }
        }
        let mut project_options = vec![(String::new(), "全部项目".to_owned())];
        for path in projects {
            project_options.push((path.to_owned(), path.to_owned()));
        }
        if has_no_project {
            project_options.push((NO_PROJECT.to_owned(), "无项目".to_owned()));
        }
        if !import.project.is_empty() && !project_options.iter().any(|(value, _)| value == &import.project) {
            import.project.clear();
        }
        let mut refresh = false;
        let mut clicked = None;
        let mut close = false;
        let _ = ui.dialog(DIALOG).title("导入本机会话").children(|ui| {
            ui.text("只读发现本机会话，仅导入用户和助手的可见问答；不修改原日志，不自动发送请求或开启工具。")
                .text_sm().muted().w_fill();
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("Agent").w(56).text_sm().font_semibold();
                let mut agent = import.agent.as_str();
                if ui.segmented(&mut agent).small().w_fill().aria_label("导入 Agent").children(|group| {
                    group.item("", "全部");
                    for (id, label) in AGENTS {
                        let item = group.item(id, label);
                        let _ = match agent_icon::source(id) {
                            Some(icon) => item.icon(icon),
                            None => item,
                        };
                    }
                }) {
                    import.agent = agent.to_owned();
                }
            });
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("项目").w(56).text_sm().font_semibold();
                ui.select(&mut import.project, &project_options).small().w_fill().aria_label("导入项目");
                if ui
                    .button("刷新")
                    .icon(Icon::Refresh)
                    .small()
                    .outline()
                    .disabled(import.loading || busy || importing)
                    .clicked()
                {
                    refresh = true;
                }
            });
            if !import.notice.is_empty() {
                ui.alert(&import.notice).danger();
            }
            if !import.error.is_empty() {
                ui.alert(&import.error).danger();
            }
            if import.loading || import.pending.is_some() {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.spinner().size(14);
                    ui.text(if import.loading {
                        "正在只读发现本机会话…"
                    } else {
                        "正在后台读取会话可见问答…"
                    })
                    .text_sm()
                    .muted();
                });
            }
            let mut indices: Vec<usize> = import
                .candidates
                .iter()
                .enumerate()
                .filter_map(|(i, candidate)| {
                    let agent_ok = import.agent.is_empty() || import.agent == candidate.agent;
                    let project_ok = import.project.is_empty() || import.project == project_key(candidate);
                    (agent_ok && project_ok).then_some(i)
                })
                .collect();
            if !import.loading && indices.is_empty() {
                ui.text(if import.candidates.is_empty() {
                    "未发现可导入的本机会话。"
                } else {
                    "没有匹配的筛选条件。"
                })
                .text_sm().muted().w_fill();
                if (!import.agent.is_empty() || !import.project.is_empty())
                    && ui.button("清除筛选").small().outline().clicked()
                {
                    import.agent.clear();
                    import.project.clear();
                }
            } else if !indices.is_empty() {
                let mut groups: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
                for i in indices.drain(..) {
                    groups.entry(project_key(&import.candidates[i])).or_default().push(i);
                }
                ui.scroll().w_fill().max_h(280.).gap(6).children(|ui| {
                    for (group, items) in groups {
                        let label = if group == NO_PROJECT { "无项目".to_owned() } else { group.to_owned() };
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.text(&label).w_fill().truncate().text_sm().font_semibold().muted().tooltip(&label);
                            for i in items {
                                let candidate = &import.candidates[i];
                                let meta = format!("{} · {} 轮 · {}", agent_label(candidate.agent), candidate.turns, time_label(candidate.updated));
                                let done = imported.contains(&(candidate.agent, candidate.session_id.as_str()));
                                ui.key(i, |ui| {
                                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                                        agent_icon::show(ui, candidate.agent, 16.0);
                                        ui.column().w_fill().gap(2).children(|ui| {
                                            ui.text(&candidate.title).w_fill().truncate().text_sm().font_semibold().tooltip(&candidate.title);
                                            let cwd_tip = if candidate.cwd.is_empty() { "无项目目录" } else { candidate.cwd.as_str() };
                                            ui.text(&meta).w_fill().truncate().text_sm().muted().tooltip(cwd_tip);
                                        });
                                        if done {
                                            ui.badge("已导入");
                                        } else if ui
                                            .button("导入")
                                            .small()
                                            .primary()
                                            .disabled(busy || importing)
                                            .aria_label(format!("导入 {}", candidate.title))
                                            .tooltip(format!("导入「{}」", candidate.title))
                                            .clicked()
                                        {
                                            clicked = Some(i);
                                        }
                                    });
                                });
                            }
                        });
                    }
                });
            }
            ui.row().w_fill().items_center().children(|ui| {
                ui.spacer();
                if ui.button("关闭").small().outline().clicked() {
                    close = true;
                }
            });
        });
        let dismissed = ui.dialog_dismissed(DIALOG);
        if close || dismissed {
            self.import.pending = None;
            if close {
                ui.close_dialog(DIALOG);
            }
        } else if let Some(ready) = ready {
            if self.apply_import(db, ready) {
                ui.close_dialog(DIALOG);
            }
        } else if refresh {
            self.import.start_scan(ui.waker());
        } else if let Some(i) = clicked
            && !busy
            && self.import.pending.is_none()
            && let Some(candidate) = self.import.candidates.get(i).cloned()
        {
            self.import.start_import(&candidate, ui.waker());
        }
    }

    fn has_imported(&self, agent: &str, session_id: &str) -> bool {
        !session_id.is_empty()
            && self.history.iter().any(|chat| {
                chat.native_session()
                    .is_some_and(|native| native.provider == agent && native.session == session_id)
            })
    }

    /// 后台读取完成后在 UI 线程校验来源一致再保存；忙碌、来源变化或已关闭弹框都不落库。
    fn apply_import(&mut self, db: &Connection, ready: ReadyImport) -> bool {
        if self.busy() {
            self.import.notice = "当前正在生成，已取消导入，请稍后重试。".into();
            return false;
        }
        let candidate = self
            .import
            .candidates
            .iter()
            .find(|c| {
                c.agent == ready.agent
                    && c.session_id == ready.session_id
                    && c.path == ready.path
            })
            .cloned();
        let Some(candidate) = candidate else {
            self.import.notice = "会话来源已变化，请刷新后重试。".into();
            return false;
        };
        let parsed = match ready.result {
            Ok(Some(parsed)) if !parsed.turns.is_empty() => parsed,
            Ok(_) => {
                self.import.notice = "没有可导入的问答".into();
                return false;
            }
            Err(error) => {
                self.import.notice = format!("读取会话失败：{error}");
                return false;
            }
        };
        let session_id = if parsed.session_id.is_empty() {
            candidate.session_id.clone()
        } else {
            parsed.session_id.clone()
        };
        if session_id != candidate.session_id {
            self.import.notice = "会话来源已变化，请刷新后重试。".into();
            return false;
        }
        if self.has_imported(candidate.agent, &session_id) {
            self.import.notice = "该会话已导入".into();
            return false;
        }
        let cwd = parsed.cwd;
        let project = super::usage::project_name(&cwd);
        let model = parsed
            .turns
            .iter()
            .rev()
            .find(|turn| !turn.model.trim().is_empty())
            .map(|turn| turn.model.clone())
            .unwrap_or_default();
        let turns: Vec<Turn> = parsed
            .turns
            .into_iter()
            .map(|turn| Turn {
                question: turn.question,
                answer: turn.answer,
                provider: candidate.agent.to_owned(),
                model: turn.model,
                session: session_id.clone(),
                ts: turn.ts,
                project: project.clone(),
                error: String::new(),
                ..Default::default()
            })
            .collect();
        let title = title_from(&turns[0].question);
        let chat = Chat {
            title,
            turns,
            native: Some(super::NativeSession {
                provider: candidate.agent.to_owned(),
                session: session_id,
                cwd: cwd.clone(),
            }),
            session: Some(Session {
                cwd,
                provider: candidate.agent.to_owned(),
                model,
                effort: String::new(),
            }),
            ..Default::default()
        };
        let new_index = self.history.len();
        self.history.push(chat);
        if !self.save(db) {
            self.history.pop();
            let error = self.notice.clone();
            self.import.notice = error;
            return false;
        }
        self.import.notice.clear();
        self.notice.clear();
        self.select_chat(Some(new_index), false);
        true
    }
}

#[cfg(test)]
fn discover_in(sources: &logs::Sources) -> Discovery {
    let (files, errors) = logs::import_files_in(sources);
    discover_files(files, errors)
}

fn discover_files(files: Vec<logs::LogFile>, mut errors: Vec<String>) -> Discovery {
    let mut picked: BTreeMap<(&'static str, String), Candidate> = BTreeMap::new();
    let mut failed = 0usize;
    let mut first_error = None;
    for file in files {
        let parsed = match parse_session(file.agent, &file.path) {
            Ok(Some(parsed)) => parsed,
            Ok(None) => continue,
            Err(error) => {
                failed += 1;
                first_error.get_or_insert_with(|| {
                    format!("{} 会话日志读取失败：{error}", agent_label(file.agent))
                });
                continue;
            }
        };
        let Some(first) = parsed.turns.first() else {
            continue;
        };
        let candidate = Candidate {
            agent: file.agent,
            session_id: parsed.session_id,
            cwd: parsed.cwd.clone(),
            project: project_root(&parsed.cwd),
            title: title_from(&first.question),
            updated: parsed.updated.unwrap_or(0),
            turns: parsed.turns.len(),
            path: file.path,
        };
        let key = (candidate.agent, candidate.session_id.clone());
        match picked.get(&key) {
            Some(prev)
                if (prev.updated, prev.turns) >= (candidate.updated, candidate.turns) => {}
            _ => {
                picked.insert(key, candidate);
            }
        }
    }
    if failed > 0 {
        let first = first_error.unwrap_or_else(|| "会话日志读取失败".into());
        errors.push(if failed == 1 {
            first
        } else {
            format!("{first}（另有 {} 个文件失败）", failed - 1)
        });
    }
    let mut candidates: Vec<Candidate> = picked.into_values().collect();
    candidates.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.agent.cmp(b.agent))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Discovery { candidates, errors }
}

fn title_from(question: &str) -> String {
    let collapsed = question.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = collapsed.chars().take(32).collect();
    if title.is_empty() {
        "未命名会话".into()
    } else {
        title
    }
}

fn time_label(ts: i64) -> String {
    if ts <= 0 {
        return "时间未知".into();
    }
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "时间未知".into())
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_owned()
}

fn non_empty_str<'a>(value: Option<&'a Value>) -> Option<&'a str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn parse_time(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::String(text) => chrono::DateTime::parse_from_rfc3339(text.trim())
            .ok()
            .map(|dt| dt.timestamp()),
        Value::Number(number) => {
            let raw = number.as_f64()?;
            if !raw.is_finite() || raw <= 0.0 {
                return None;
            }
            Some(if raw > 1e11 {
                (raw / 1000.0).trunc() as i64
            } else {
                raw.trunc() as i64
            })
        }
        _ => None,
    }
}

fn visible_text(content: &Value, allowed: &[&str]) -> String {
    match content {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                if !allowed.contains(&kind) {
                    continue;
                }
                if let Some(text) = block.get("text").and_then(Value::as_str).map(str::trim)
                    && !text.is_empty()
                {
                    parts.push(text);
                }
            }
            parts.join("\n\n")
        }
        _ => String::new(),
    }
}

fn flush(turns: &mut Vec<ImportedTurn>, pending: &mut Option<PendingTurn>) {
    if let Some(turn) = pending.take() {
        let question = turn.question.trim();
        let answer = turn.answer.trim();
        if !question.is_empty() && !answer.is_empty() {
            turns.push(ImportedTurn {
                question: question.to_owned(),
                answer: answer.to_owned(),
                model: turn.model.trim().to_owned(),
                ts: turn.ts,
            });
        }
    }
}

fn push_visible(
    turns: &mut Vec<ImportedTurn>,
    pending: &mut Option<PendingTurn>,
    role: &str,
    text: String,
    model: &str,
    ts: Option<i64>,
) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    match role {
        "user" => {
            if pending.as_ref().is_some_and(|turn| !turn.answer.trim().is_empty()) {
                flush(turns, pending);
            }
            match pending {
                Some(turn) => {
                    if !turn.question.is_empty() {
                        turn.question.push_str("\n\n");
                    }
                    turn.question.push_str(text);
                    if turn.ts.is_none() {
                        turn.ts = ts;
                    }
                }
                None => {
                    *pending = Some(PendingTurn {
                        question: text.to_owned(),
                        model: model.to_owned(),
                        ts,
                        ..Default::default()
                    });
                }
            }
        }
        "assistant" => {
            if let Some(turn) = pending.as_mut() {
                if !turn.answer.is_empty() {
                    turn.answer.push_str("\n\n");
                }
                turn.answer.push_str(text);
                if !model.trim().is_empty() {
                    turn.model = model.trim().to_owned();
                }
                if ts.is_some() {
                    turn.ts = ts;
                }
            }
        }
        _ => {}
    }
}

fn for_each_json(path: &Path, f: impl FnMut(&Value)) -> Result<(), String> {
    for_each_json_limit(path, MAX_LINE_BYTES, f)
}

/// 逐行解析 JSONL；单行超过上限时直接报错，避免无界读入超大工具输出。
fn for_each_json_limit(
    path: &Path,
    max_line: usize,
    mut f: impl FnMut(&Value),
) -> Result<(), String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut any = false;
        let mut too_long = false;
        loop {
            let chunk = reader.fill_buf().map_err(|error| error.to_string())?;
            if chunk.is_empty() {
                break;
            }
            any = true;
            let (take, done) = match chunk.iter().position(|&byte| byte == b'\n') {
                Some(index) => (index + 1, true),
                None => (chunk.len(), false),
            };
            if !too_long {
                if buf.len().saturating_add(take) > max_line {
                    too_long = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&chunk[..take]);
                }
            }
            reader.consume(take);
            if done {
                break;
            }
        }
        if !any {
            break;
        }
        if too_long {
            return Err(format!(
                "单行日志超过 {} MB，已停止读取",
                max_line / (1024 * 1024)
            ));
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            continue;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            f(&value);
        }
    }
    Ok(())
}

fn parse_session(agent: &str, path: &Path) -> Result<Option<ParsedSession>, String> {
    match agent {
        "pi" => parse_pi(path).map(Some),
        "claude" => parse_claude(path).map(Some),
        "codex" => parse_codex(path),
        _ => Ok(None),
    }
}

fn parse_pi(path: &Path) -> Result<ParsedSession, String> {
    let mut out = ParsedSession::default();
    let mut model = String::new();
    // Pi 的 model_change 与 assistant 消息都可能带 provider；同名模型跨服务商时按 provider/model 保存。
    let mut provider = String::new();
    let mut pending = None;
    for_each_json(path, |record| {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        if let Some(ts) = parse_time(record.get("timestamp")) {
            out.updated = Some(ts);
        }
        match kind {
            "session" => {
                if out.session_id.is_empty() {
                    if let Some(id) = non_empty_str(record.get("id")) {
                        out.session_id = id.to_owned();
                    }
                }
                if out.cwd.is_empty() {
                    if let Some(cwd) = non_empty_str(record.get("cwd")) {
                        out.cwd = cwd.to_owned();
                    }
                }
            }
            "model_change" => {
                if let Some(value) = non_empty_str(record.get("modelId"))
                    .or_else(|| non_empty_str(record.get("model")))
                {
                    model = value.to_owned();
                }
                if let Some(value) = non_empty_str(record.get("provider")) {
                    provider = value.to_owned();
                }
            }
            "message" => {
                let Some(message) = record.get("message") else {
                    return;
                };
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                if role != "user" && role != "assistant" {
                    return;
                }
                let ts = parse_time(message.get("timestamp")).or_else(|| parse_time(record.get("timestamp")));
                if ts.is_some() {
                    out.updated = ts;
                }
                if role == "assistant" {
                    if let Some(value) = non_empty_str(message.get("model")) {
                        model = value.to_owned();
                    }
                    if let Some(value) = non_empty_str(message.get("provider")) {
                        provider = value.to_owned();
                    }
                }
                let text = visible_text(message.get("content").unwrap_or(&Value::Null), &["text"]);
                let qualified = if provider.is_empty() || model.is_empty() {
                    model.clone()
                } else {
                    format!("{provider}/{model}")
                };
                push_visible(&mut out.turns, &mut pending, role, text, &qualified, ts);
            }
            _ => {}
        }
    })?;
    flush(&mut out.turns, &mut pending);
    if out.session_id.is_empty() {
        out.session_id = file_stem(path);
    }
    Ok(out)
}

fn parse_claude(path: &Path) -> Result<ParsedSession, String> {
    let mut out = ParsedSession::default();
    let mut pending = None;
    for_each_json(path, |record| {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        if kind != "user" && kind != "assistant" {
            return;
        }
        // 会话级字段可能只出现在元记录上，先收集再跳过非正文记录。
        if out.session_id.is_empty() {
            if let Some(id) = non_empty_str(record.get("sessionId")) {
                out.session_id = id.to_owned();
            }
        }
        if out.cwd.is_empty() {
            if let Some(cwd) = non_empty_str(record.get("cwd")) {
                out.cwd = cwd.to_owned();
            }
        }
        if record.get("isMeta").and_then(Value::as_bool) == Some(true)
            || record.get("isSidechain").and_then(Value::as_bool) == Some(true)
        {
            return;
        }
        if let Some(ts) = parse_time(record.get("timestamp")) {
            out.updated = Some(ts);
        }
        let Some(message) = record.get("message") else {
            return;
        };
        let ts = parse_time(record.get("timestamp"));
        let model = non_empty_str(message.get("model")).unwrap_or("");
        let text = visible_text(message.get("content").unwrap_or(&Value::Null), &["text"]);
        push_visible(&mut out.turns, &mut pending, kind, text, model, ts);
    })?;
    flush(&mut out.turns, &mut pending);
    if out.session_id.is_empty() {
        out.session_id = file_stem(path);
    }
    Ok(out)
}

fn codex_subagent(payload: &Value) -> bool {
    let Some(source) = payload.get("source") else {
        return false;
    };
    if source.as_str().is_some_and(|value| value.eq_ignore_ascii_case("subagent")) {
        return true;
    }
    source.get("subagent").is_some_and(|value| !value.is_null())
}

/// 去掉旧 Codex 日志里随用户消息注入的环境上下文和 AGENTS 说明，只保留用户真正输入。
fn clean_codex_text(text: &str) -> String {
    let mut rest = text.trim();
    const WRAPPERS: [(&str, &str); 7] = [
        ("<environment_context", "</environment_context>"),
        ("<user_instructions", "</user_instructions>"),
        ("<INSTRUCTIONS>", "</INSTRUCTIONS>"),
        ("<permissions instructions", "</permissions instructions>"),
        ("<collaboration_mode", "</collaboration_mode>"),
        ("<turn_aborted", "</turn_aborted>"),
        ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
    ];
    loop {
        let mut stripped = false;
        for (start, end) in WRAPPERS {
            if rest.starts_with(start) {
                match rest.find(end) {
                    Some(pos) => {
                        rest = rest[pos + end.len()..].trim();
                        stripped = true;
                    }
                    None => return String::new(),
                }
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    rest.to_owned()
}

fn codex_visible_text(content: &Value, allowed: &[&str]) -> String {
    match content {
        Value::String(text) => clean_codex_text(text),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                let kind = block.get("type").and_then(Value::as_str).unwrap_or("");
                if !allowed.contains(&kind) {
                    continue;
                }
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    let text = clean_codex_text(text);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
            parts.join("\n\n")
        }
        _ => String::new(),
    }
}

fn turns_from_messages(messages: Vec<RawMessage>) -> Vec<ImportedTurn> {
    let mut turns = Vec::new();
    let mut pending = None;
    for message in messages {
        push_visible(
            &mut turns,
            &mut pending,
            message.role,
            message.text,
            &message.model,
            message.ts,
        );
    }
    flush(&mut turns, &mut pending);
    turns
}

fn parse_codex(path: &Path) -> Result<Option<ParsedSession>, String> {
    let mut out = ParsedSession::default();
    let mut model = String::new();
    let mut responses: Vec<RawMessage> = Vec::new();
    let mut events: Vec<RawMessage> = Vec::new();
    let mut subagent = false;
    for_each_json(path, |record| {
        let kind = record.get("type").and_then(Value::as_str).unwrap_or("");
        let ts = parse_time(record.get("timestamp"));
        if ts.is_some() {
            out.updated = ts;
        }
        match kind {
            "session_meta" => {
                let Some(payload) = record.get("payload") else {
                    return;
                };
                if codex_subagent(payload) {
                    subagent = true;
                    return;
                }
                if out.session_id.is_empty() {
                    if let Some(id) = non_empty_str(payload.get("id")) {
                        out.session_id = id.to_owned();
                    }
                }
                if out.cwd.is_empty() {
                    if let Some(cwd) = non_empty_str(payload.get("cwd")) {
                        out.cwd = cwd.to_owned();
                    }
                }
                if let Some(value) = non_empty_str(payload.get("model")).or_else(|| {
                    payload
                        .get("info")
                        .and_then(|info| non_empty_str(info.get("model")))
                }) {
                    model = value.to_owned();
                }
            }
            "turn_context" => {
                let Some(payload) = record.get("payload") else {
                    return;
                };
                if let Some(value) = non_empty_str(payload.get("model")).or_else(|| {
                    payload
                        .get("info")
                        .and_then(|info| non_empty_str(info.get("model")))
                }) {
                    model = value.to_owned();
                }
            }
            "response_item" => {
                let Some(payload) = record.get("payload") else {
                    return;
                };
                if payload.get("type").and_then(Value::as_str) != Some("message") {
                    return;
                }
                let role = match payload.get("role").and_then(Value::as_str).unwrap_or("") {
                    "user" => "user",
                    "assistant" => "assistant",
                    _ => return,
                };
                let allowed: &[&str] = if role == "user" {
                    &["input_text", "text"]
                } else {
                    &["output_text", "text"]
                };
                let text = codex_visible_text(payload.get("content").unwrap_or(&Value::Null), allowed);
                if !text.is_empty() {
                    responses.push(RawMessage {
                        role,
                        text,
                        model: model.clone(),
                        ts,
                    });
                }
            }
            "event_msg" => {
                let Some(payload) = record.get("payload") else {
                    return;
                };
                let (role, field) = match payload.get("type").and_then(Value::as_str).unwrap_or("") {
                    "user_message" => ("user", "message"),
                    "agent_message" => ("assistant", "message"),
                    _ => return,
                };
                let text = payload
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if !text.is_empty() {
                    events.push(RawMessage {
                        role,
                        text,
                        model: model.clone(),
                        ts,
                    });
                }
            }
            _ => {}
        }
    })?;
    if subagent {
        return Ok(None);
    }
    // 优先使用完整 event_msg 可见问答；旧日志没有完整事件时回退到过滤后的 response_item。
    let event_turns = turns_from_messages(events);
    out.turns = if event_turns.is_empty() {
        turns_from_messages(responses)
    } else {
        event_turns
    };
    if out.session_id.is_empty() {
        out.session_id = file_stem(path);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::import::Import as ImportState;
    use crate::store;
    use cpui::accesskit::{Action, ActionRequest, Node, Role, TreeId};
    use cpui::{App, Context, Offscreen, Theme};
    use rusqlite::Connection;
    use std::fs;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn write_text(path: &Path, lines: &[&str]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        sources: logs::Sources,
        repo_a: PathBuf,
        cwd_a: PathBuf,
        cwd_b: PathBuf,
        pi_a: PathBuf,
        claude_a: PathBuf,
        codex_b: PathBuf,
        pi_none: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let repo_a = root.join("工作/仓库甲");
        let cwd_a = repo_a.join("src/深层");
        fs::create_dir_all(repo_a.join(".git")).unwrap();
        fs::create_dir_all(&cwd_a).unwrap();
        let cwd_b = root.join("工作/仓库乙");
        fs::create_dir_all(&cwd_b).unwrap();
        let sources = logs::Sources {
            pi_sessions: root.join("logs/pi").display().to_string().into(),
            claude_projects: root.join("logs/claude/projects").display().to_string().into(),
            codex_home: root.join("logs/codex").display().to_string().into(),
        };
        let pi_a = sources.pi_sessions.join("--repo-a--/pi-a.jsonl");
        let cwd_a_text = cwd_a.to_string_lossy().into_owned();
        let header = format!(
            r#"{{"type":"session","id":"pi-a","cwd":{},"timestamp":"2026-01-02T03:04:05.000Z"}}"#,
            serde_json::to_string(&cwd_a_text).unwrap()
        );
        let model = r#"{"type":"model_change","id":"m1","modelId":"pi-model"}"#;
        let user = r#"{"type":"message","id":"u1","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"user","content":[{"type":"text","text":"Pi 提问"},{"type":"image","data":"skipped-image"}]}}"#;
        let assistant = r#"{"type":"message","id":"a1","timestamp":"2026-01-02T03:04:07.000Z","message":{"role":"assistant","model":"pi-model","content":[{"type":"thinking","thinking":"秘密思考"},{"type":"toolCall","name":"bash","arguments":{"cmd":"secret-tool"}},{"type":"text","text":"Pi 回答"}]}}"#;
        let internal = r#"{"type":"message","id":"s1","message":{"role":"system","content":[{"type":"text","text":"内部系统提示"}]}}"#;
        write_text(&pi_a, &[&header, model, internal, user, assistant]);

        // Pi 子代理目录更深一层，不应进入会话导入列表。
        let pi_sub = sources.pi_sessions.join("--repo-a--/pi-a/run-1/run-0.jsonl");
        write_text(&pi_sub, &[&header, model, user, assistant]);

        // 无项目目录的 Pi 会话。
        let pi_none = sources.pi_sessions.join("--empty--/pi-none.jsonl");
        write_text(
            &pi_none,
            &[
                r#"{"type":"session","id":"pi-none","timestamp":"2026-01-01T01:00:00.000Z"}"#,
                r#"{"type":"message","id":"u2","timestamp":"2026-01-01T01:00:01.000Z","message":{"role":"user","content":"Pi 无项目提问"}}"#,
                r#"{"type":"message","id":"a2","timestamp":"2026-01-01T01:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Pi 无项目回答"}]}}"#,
            ],
        );

        let claude_a = sources.claude_projects.join("-repo-a/claude-a.jsonl");
        let claude_header = format!(
            r#"{{"type":"user","sessionId":"claude-a","cwd":{},"timestamp":"2026-01-02T04:00:01.000Z","isMeta":true,"message":{{"role":"user","content":"内部元指令"}}}}"#,
            serde_json::to_string(&cwd_a_text).unwrap()
        );
        write_text(
            &claude_a,
            &[
                &claude_header,
                r#"{"type":"user","sessionId":"claude-a","timestamp":"2026-01-02T04:00:02.000Z","message":{"role":"user","content":"Claude 提问"}}"#,
                r#"{"type":"assistant","sessionId":"claude-a","timestamp":"2026-01-02T04:00:03.000Z","message":{"role":"assistant","model":"claude-model","content":[{"type":"thinking","thinking":"克劳德思考"},{"type":"tool_use","name":"Read","input":{"file":"秘密文件"}},{"type":"text","text":"Claude 回答"}]}}"#,
                r#"{"type":"user","sessionId":"claude-a","timestamp":"2026-01-02T04:00:04.000Z","isSidechain":true,"message":{"role":"user","content":"侧链内部问题"}}"#,
                r#"{"type":"user","sessionId":"claude-a","timestamp":"2026-01-02T04:00:05.000Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"工具结果"}]}}"#,
                r#"{"type":"system","sessionId":"claude-a","content":"内部系统消息"}"#,
            ],
        );
        // Claude 子代理目录不进入导入列表。
        let claude_sub = sources.claude_projects.join("-repo-a/claude-a/subagents/sub.jsonl");
        write_text(&claude_sub, &[&claude_header]);

        let codex_b = sources.codex_home.join(
            "sessions/2026/01/01/rollout-2026-01-01T05-00-00-00000000-0000-4000-8000-000000000001.jsonl",
        );
        let cwd_b_text = cwd_b.to_string_lossy().into_owned();
        let codex_meta = format!(
            r#"{{"timestamp":"2026-01-02T05:00:01.000Z","type":"session_meta","payload":{{"id":"codex-b","cwd":{},"model":"codex-model"}}}}"#,
            serde_json::to_string(&cwd_b_text).unwrap()
        );
        write_text(
            &codex_b,
            &[
                &codex_meta,
                r#"{"timestamp":"2026-01-02T05:00:02.000Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"开发者内部指令"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:03.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Codex 提问"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:04.000Z","type":"response_item","payload":{"type":"reasoning","summary":[{"type":"summary_text","text":"推理内部内容"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:05.000Z","type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"秘密工具参数"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:06.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Codex 回答"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:07.000Z","type":"event_msg","payload":{"type":"user_message","message":"Codex 提问"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:08.000Z","type":"event_msg","payload":{"type":"agent_message","message":"Codex 回答"}}"#,
            ],
        );
        let codex_sub = sources.codex_home.join(
            "sessions/2026/01/01/rollout-2026-01-02T06-00-00-00000000-0000-4000-8000-000000000002.jsonl",
        );
        let sub_meta = format!(
            r#"{{"timestamp":"2026-01-02T06:00:01.000Z","type":"session_meta","payload":{{"id":"codex-sub","cwd":{},"source":"subagent","model":"codex-model"}}}}"#,
            serde_json::to_string(&cwd_b_text).unwrap()
        );
        write_text(
            &codex_sub,
            &[
                &sub_meta,
                r#"{"timestamp":"2026-01-02T06:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"子代理问题"}]}}"#,
                r#"{"timestamp":"2026-01-02T06:00:03.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"子代理回答"}]}}"#,
            ],
        );
        Fixture {
            _tmp: tmp,
            sources,
            repo_a,
            cwd_a,
            cwd_b,
            pi_a,
            claude_a,
            codex_b,
            pi_none,
        }
    }

    #[test]
    fn pi_import_keeps_provider_with_model_and_never_guesses_missing_provider() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pi-provider.jsonl");
        write_text(
            &path,
            &[
                r#"{"type":"session","id":"pi-provider","cwd":"/tmp/project","timestamp":"2026-01-02T03:04:05.000Z"}"#,
                r#"{"type":"model_change","id":"m1","timestamp":"2026-01-02T03:04:05.500Z","provider":"alpha","modelId":"shared-model"}"#,
                r#"{"type":"message","id":"u1","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"user","content":[{"type":"text","text":"第一问"}]}}"#,
                r#"{"type":"message","id":"a1","timestamp":"2026-01-02T03:04:07.000Z","message":{"role":"assistant","provider":"alpha","model":"shared-model","content":[{"type":"text","text":"第一答"}]}}"#,
                r#"{"type":"message","id":"u2","timestamp":"2026-01-02T03:05:06.000Z","message":{"role":"user","content":[{"type":"text","text":"第二问"}]}}"#,
                r#"{"type":"message","id":"a2","timestamp":"2026-01-02T03:05:07.000Z","message":{"role":"assistant","provider":"beta","model":"shared-model","content":[{"type":"text","text":"第二答"}]}}"#,
            ],
        );
        let parsed = parse_pi(&path).unwrap();
        assert_eq!(parsed.turns.len(), 2);
        assert_eq!(parsed.turns[0].model, "alpha/shared-model");
        assert_eq!(parsed.turns[1].model, "beta/shared-model");

        let legacy = tmp.path().join("pi-legacy.jsonl");
        write_text(
            &legacy,
            &[
                r#"{"type":"session","id":"pi-legacy","cwd":"/tmp/project","timestamp":"2026-01-02T03:04:05.000Z"}"#,
                r#"{"type":"model_change","id":"m1","timestamp":"2026-01-02T03:04:05.500Z","modelId":"shared-model"}"#,
                r#"{"type":"message","id":"u1","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"user","content":[{"type":"text","text":"旧问"}]}}"#,
                r#"{"type":"message","id":"a1","timestamp":"2026-01-02T03:04:07.000Z","message":{"role":"assistant","model":"shared-model","content":[{"type":"text","text":"旧答"}]}}"#,
            ],
        );
        let legacy = parse_pi(&legacy).unwrap();
        assert_eq!(
            legacy.turns[0].model, "shared-model",
            "缺少 provider 的旧记录不得猜测服务商"
        );
    }

    #[test]
    fn discovery_parses_only_visible_qa_and_preserves_source_files() {
        let fx = fixture();
        let before: BTreeMap<PathBuf, Vec<u8>> = [
            &fx.pi_a,
            &fx.claude_a,
            &fx.codex_b,
            &fx.pi_none,
        ]
        .into_iter()
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect();
        let discovery = discover_in(&fx.sources);
        assert!(discovery.errors.is_empty(), "{:?}", discovery.errors);
        let candidates = discovery.candidates;
        let summary: Vec<(&str, &str, &str, usize)> = candidates
            .iter()
            .map(|c| (c.agent, c.session_id.as_str(), c.title.as_str(), c.turns))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("codex", "codex-b", "Codex 提问", 1),
                ("claude", "claude-a", "Claude 提问", 1),
                ("pi", "pi-a", "Pi 提问", 1),
                ("pi", "pi-none", "Pi 无项目提问", 1),
            ]
        );
        let by_id = |id: &str| candidates.iter().find(|c| c.session_id == id).unwrap();
        assert_eq!(by_id("pi-a").project, fx.repo_a.to_string_lossy());
        assert_eq!(by_id("pi-a").cwd, fx.cwd_a.to_string_lossy());
        assert_eq!(by_id("claude-a").project, fx.repo_a.to_string_lossy());
        assert_eq!(by_id("claude-a").cwd, fx.cwd_a.to_string_lossy());
        assert_eq!(by_id("codex-b").project, fx.cwd_b.to_string_lossy());
        assert_eq!(by_id("codex-b").cwd, fx.cwd_b.to_string_lossy());
        assert_eq!(by_id("pi-none").project, "");

        // 解析后的问答只含用户与助手可见文本。
        let pi = parse_pi(&fx.pi_a).unwrap();
        assert_eq!(pi.turns.len(), 1);
        assert_eq!(pi.turns[0].question, "Pi 提问");
        assert_eq!(pi.turns[0].answer, "Pi 回答");
        assert_eq!(pi.turns[0].model, "pi-model");
        let claude = parse_claude(&fx.claude_a).unwrap();
        assert_eq!(claude.turns.len(), 1);
        assert_eq!(claude.turns[0].question, "Claude 提问");
        assert_eq!(claude.turns[0].answer, "Claude 回答");
        assert_eq!(claude.turns[0].model, "claude-model");
        let codex = parse_codex(&fx.codex_b).unwrap().unwrap();
        assert_eq!(codex.turns.len(), 1);
        assert_eq!(codex.turns[0].question, "Codex 提问");
        assert_eq!(codex.turns[0].answer, "Codex 回答");
        assert_eq!(codex.turns[0].model, "codex-model");
        assert!(parse_codex(
            &fx.sources.codex_home.join(
                "sessions/2026/01/01/rollout-2026-01-02T06-00-00-00000000-0000-4000-8000-000000000002.jsonl"
            )
        )
        .unwrap()
        .is_none());

        let rendered = format!(
            "{} {} {}",
            pi.turns[0].answer, claude.turns[0].answer, codex.turns[0].answer
        );
        let hidden = [
            "秘密思考",
            "secret-tool",
            "内部系统提示",
            "内部元指令",
            "克劳德思考",
            "秘密文件",
            "侧链内部问题",
            "工具结果",
            "开发者内部指令",
            "推理内部内容",
            "秘密工具参数",
            "子代理问题",
            "子代理回答",
        ];
        for secret in hidden {
            assert!(!rendered.contains(secret), "内部内容泄漏：{secret}");
        }
        let questions = format!(
            "{} {} {}",
            pi.turns[0].question, claude.turns[0].question, codex.turns[0].question
        );
        assert!(!questions.contains("内部"));
        assert!(!questions.contains("子代理"));

        for (path, bytes) in before {
            assert_eq!(fs::read(&path).unwrap(), bytes, "导入不得改动原日志：{path:?}");
        }
        assert!(!fx
            .sources
            .codex_home
            .join("sessions/2026/01/01/nonexistent")
            .exists());
        let _ = Arc::new(());
    }

    struct TestApp {
        assistant: Assistant,
        db: Connection,
        width: f32,
        show_chat: bool,
    }

    impl App for TestApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let width = self.width;
            let assistant = &mut self.assistant;
            let db = &self.db;
            ui.column().w(width).h_fill().p(16).gap(12).children(|ui| {
                if self.show_chat {
                    assistant.ui(ui, db);
                } else {
                    ui.text("其他页面");
                }
            });
        }
    }

    struct Harness {
        ctx: Context,
        target: Offscreen,
        app: TestApp,
    }

    impl Harness {
        fn new(assistant: Assistant, db: Connection, width: f32) -> Self {
            let mut theme = Theme::light();
            theme.motion = 0.0;
            let mut h = Self {
                ctx: Context::new(theme),
                target: Offscreen::new(width, 900.0, 1.0).unwrap(),
                app: TestApp {
                    assistant,
                    db,
                    width,
                    show_chat: true,
                },
            };
            h.frame();
            h.frame();
            h
        }
        fn frame(&mut self) {
            self.ctx.frame(&mut self.target, &mut self.app);
        }
        fn nodes(&self) -> Vec<Node> {
            self.ctx
                .accessibility()
                .nodes
                .into_iter()
                .map(|(_, n)| n)
                .collect()
        }
        fn all_text(&self) -> String {
            self.nodes()
                .iter()
                .filter_map(|n| n.value().or_else(|| n.label()))
                .collect::<Vec<_>>()
                .join("\n")
        }
        fn click_raw(&mut self, role: Role, label: &str) {
            let id = self
                .ctx
                .accessibility()
                .nodes
                .into_iter()
                .find_map(|(id, node)| {
                    (node.role() == role && (node.label() == Some(label) || node.value() == Some(label)))
                        .then_some(id)
                })
                .unwrap_or_else(|| panic!("找不到 {role:?} {label:?}\n{}", self.all_text()));
            assert!(
                self.ctx.accessibility_action(ActionRequest {
                    action: Action::Click,
                    target_tree: TreeId::ROOT,
                    target_node: id,
                    data: None,
                }),
                "点击 {label:?} 被拒绝"
            );
        }
        fn click(&mut self, role: Role, label: &str) {
            self.click_raw(role, label);
            self.frame();
            self.frame();
        }
        fn click_button(&mut self, label: &str) {
            self.click(Role::Button, label);
        }
        fn wait_discovery(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.app.assistant.import.loading && Instant::now() < deadline {
                self.app.assistant.import.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!self.app.assistant.import.loading, "后台发现超时");
            self.frame();
            self.frame();
        }
        fn wait_import(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.app.assistant.import.pending.is_some() && Instant::now() < deadline {
                self.frame();
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(self.app.assistant.import.pending.is_none(), "后台导入超时");
            self.frame();
            self.frame();
        }
        fn stage_pending(
            &mut self,
            session_id: &str,
        ) -> (
            mpsc::Sender<Result<Option<ParsedSession>, String>>,
            Option<ParsedSession>,
        ) {
            let candidate = self
                .app
                .assistant
                .import
                .candidates
                .iter()
                .find(|c| c.session_id == session_id)
                .cloned()
                .unwrap();
            let parsed = parse_session(candidate.agent, &candidate.path).unwrap();
            let (tx, rx) = mpsc::channel();
            self.app.assistant.import.pending = Some(PendingImport {
                agent: candidate.agent,
                session_id: candidate.session_id,
                path: candidate.path,
                rx,
            });
            (tx, parsed)
        }
        fn assert_fits(&self, width: f32) {
            let overflow: Vec<String> = self
                .nodes()
                .iter()
                .filter_map(|node| {
                    let rect = node.bounds()?;
                    let label = node
                        .value()
                        .or_else(|| node.label())
                        .unwrap_or_default()
                        .to_string();
                    (rect.x0 < -1.5 || rect.x1 > width as f64 + 1.5)
                        .then(|| format!("{label:?} x={:.1}..{:.1}", rect.x0, rect.x1))
                })
                .collect();
            assert!(overflow.is_empty(), "窄宽 {width} 下控件越界：{overflow:#?}");
        }
    }

    #[test]
    fn dialog_filters_by_agent_and_project_then_imports_and_marks_imported() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let assistant = Assistant {
            import: ImportState {
                sources: Some(fx.sources.clone()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut h = Harness::new(assistant, db, 980.0);
        h.click_button("导入会话");
        h.wait_discovery();

        let text = h.all_text();
        for expected in ["Pi 提问", "Claude 提问", "Codex 提问", "Pi 无项目提问"] {
            assert!(text.contains(expected), "缺少候选 {expected:?}：{text}");
        }
        for secret in ["秘密思考", "克劳德思考", "子代理问题", "内部系统提示"] {
            assert!(!text.contains(secret), "内部内容泄漏：{secret}");
        }
        assert!(text.contains("无项目"));

        // 按 Agent 筛选只保留对应会话。
        h.click(Role::RadioButton, "Claude Code");
        let claude_only = h.all_text();
        assert!(claude_only.contains("Claude 提问"));
        assert!(!claude_only.contains("Pi 提问") && !claude_only.contains("Codex 提问"));
        h.click(Role::RadioButton, "全部");

        // 按项目筛选：ComboBox 选择仓库甲只显示同仓库下的 Pi 与 Claude 会话。
        h.click(Role::ComboBox, "导入项目");
        h.click(Role::ListBoxOption, &fx.repo_a.to_string_lossy());
        let repo_only = h.all_text();
        assert!(repo_only.contains("Pi 提问") && repo_only.contains("Claude 提问"));
        assert!(!repo_only.contains("Codex 提问") && !repo_only.contains("Pi 无项目提问"));
        // 再选无项目，只保留无 cwd 的会话。
        h.click(Role::ComboBox, "导入项目");
        h.click(Role::ListBoxOption, "无项目");
        let none_only = h.all_text();
        assert!(none_only.contains("Pi 无项目提问"));
        assert!(!none_only.contains("Claude 提问"));
        // 回到仓库甲并导入其中的 Pi 会话。
        h.click(Role::ComboBox, "导入项目");
        h.click(Role::ListBoxOption, &fx.repo_a.to_string_lossy());

        h.click_button("导入 Pi 提问");
        h.wait_import();
        let text = h.all_text();
        assert!(!text.contains("只读发现本机会话"), "导入后应关闭对话框：{text}");
        assert_eq!(h.app.assistant.history.len(), 1);
        let chat = &h.app.assistant.history[0];
        assert_eq!(chat.turns.len(), 1);
        assert_eq!(chat.turns[0].question, "Pi 提问");
        assert_eq!(chat.turns[0].answer, "Pi 回答");
        assert_eq!(chat.turns[0].provider, "pi");
        assert_eq!(chat.turns[0].session, "pi-a");
        assert_eq!(chat.turns[0].model, "pi-model");
        assert_eq!(chat.turns[0].project, "深层");
        assert!(chat.turns[0].ts.is_some());
        assert_eq!(chat.session.as_ref().unwrap().cwd, fx.cwd_a.to_string_lossy());
        assert_eq!(chat.session.as_ref().unwrap().provider, "pi");
        assert_eq!(chat.session.as_ref().unwrap().model, "pi-model");
        assert!(!chat.use_tools, "导入会话默认不开启工具");
        assert_eq!(h.app.assistant.active, Some(0));
        assert!(h.app.assistant.run.is_none(), "导入不得自动发请求");
        // 持久化沿用 aiChatSessions，且生成的标题来自首问。
        let saved = store::get::<serde_json::Value>(&h.app.db, "aiChatSessions").unwrap();
        assert_eq!(saved[0]["turns"][0]["question"], "Pi 提问");
        assert_eq!(saved[0]["turns"][0]["session"], "pi-a");
        assert_eq!(saved[0]["session"]["cwd"], serde_json::json!(fx.cwd_a.to_string_lossy()));
        // 侧栏按 Git 根目录分组，同时保留会话实际 cwd（见上）。
        let sidebar_text = h.all_text();
        assert!(sidebar_text.contains("仓库甲"), "{sidebar_text}");

        // 再次打开导入：已导入的会话显示「已导入」，不再提供导入按钮；其余候选仍可导入。
        h.click_button("导入会话");
        h.wait_discovery();
        let reopened = h.all_text();
        assert!(reopened.contains("已导入"), "{reopened}");
        assert!(
            !h.nodes()
                .iter()
                .any(|n| n.role() == Role::Button && n.label() == Some("导入 Pi 提问")),
            "已导入会话不应再点导入"
        );
        assert!(h.nodes()
            .iter()
            .any(|n| n.role() == Role::Button && n.label() == Some("导入 Claude 提问")));
        // 已导入的来源标识可直接判重；不会再次落库。
        let before = h.app.assistant.history.len();
        assert!(h.app.assistant.has_imported("pi", "pi-a"));
        assert_eq!(h.app.assistant.history.len(), before);
    }

    #[test]
    fn dialog_fits_narrow_width_and_handles_no_candidates() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let assistant = Assistant {
            import: ImportState {
                sources: Some(fx.sources.clone()),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut h = Harness::new(assistant, db, 480.0);
        h.click_button("历史");
        h.click_button("导入会话");
        h.wait_discovery();
        h.assert_fits(480.0);
        assert!(h.all_text().contains("Pi 提问"));

        // 空来源：显示空态且仍可关闭。
        let empty = tempfile::tempdir().unwrap();
        let empty_sources = logs::Sources {
            pi_sessions: empty.path().join("pi"),
            claude_projects: empty.path().join("claude"),
            codex_home: empty.path().join("codex"),
        };
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut h = Harness::new(
            Assistant {
                import: ImportState {
                    sources: Some(empty_sources),
                    ..Default::default()
                },
                ..Default::default()
            },
            db,
            480.0,
        );
        h.click_button("历史");
        h.click_button("导入会话");
        h.wait_discovery();
        let text = h.all_text();
        assert!(text.contains("未发现可导入的本机会话"), "{text}");
        h.assert_fits(480.0);
        h.click_button("关闭");
        assert!(!h.all_text().contains("未发现可导入的本机会话"));
    }

    #[test]
    fn import_result_is_discarded_when_dialog_closed_or_page_switched() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut h = Harness::new(
            Assistant {
                import: ImportState {
                    sources: Some(fx.sources.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
            db,
            980.0,
        );
        h.click_button("导入会话");
        h.wait_discovery();

        // 后台读取尚未回到 UI 时关闭弹框：结果在关闭后到达也不得导入。
        let (tx, parsed) = h.stage_pending("pi-a");
        h.frame(); // 先渲染出读取中状态，再点击关闭。
        h.click_button("关闭");
        assert!(h.app.assistant.import.pending.is_none());
        assert!(!h.all_text().contains("导入本机会话"));
        let _ = tx.send(Ok(parsed));
        h.frame();
        h.frame();
        assert!(h.app.assistant.history.is_empty(), "关闭弹框后不得迟到导入");
        assert_eq!(
            store::get::<serde_json::Value>(&h.app.db, "aiChatSessions").unwrap(),
            serde_json::Value::Null
        );

        // 切到其他页面数帧后再返回：对话框被回收，迟到的后台结果也被丢弃。
        h.click_button("导入会话");
        h.wait_discovery();
        let (tx, parsed) = h.stage_pending("pi-a");
        h.frame();
        h.app.show_chat = false;
        h.frame();
        h.frame();
        h.frame();
        let _ = tx.send(Ok(parsed));
        h.app.show_chat = true;
        h.frame();
        h.frame();
        assert!(h.app.assistant.import.pending.is_none());
        assert!(h.app.assistant.history.is_empty(), "切页后不得迟到导入");
        assert!(!h.all_text().contains("导入本机会话"));

        // 即使只离开一帧就返回（对话框尚未被 CPUI 回收），切页前的导入也已经作废。
        h.click_button("导入会话");
        h.wait_discovery();
        let (tx, parsed) = h.stage_pending("pi-a");
        h.frame();
        h.app.show_chat = false;
        h.frame();
        tx.send(Ok(parsed)).unwrap();
        h.app.show_chat = true;
        h.frame();
        h.frame();
        assert!(h.app.assistant.import.pending.is_none());
        assert!(h.app.assistant.history.is_empty(), "短暂切页后也不得迟到导入");
    }

    #[test]
    fn import_result_is_rejected_when_busy_or_candidate_source_changed() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut h = Harness::new(
            Assistant {
                import: ImportState {
                    sources: Some(fx.sources.clone()),
                    ..Default::default()
                },
                ..Default::default()
            },
            db,
            980.0,
        );
        h.click_button("导入会话");
        h.wait_discovery();

        // 读取期间进入生成态：结果到达时取消，不迟延到空闲后补导入。
        let (tx, parsed) = h.stage_pending("pi-a");
        h.app.assistant.busy_override = true;
        h.frame();
        tx.send(Ok(parsed)).unwrap();
        h.wait_import();
        assert!(h.app.assistant.history.is_empty(), "忙碌时不得导入");
        assert!(h.app.assistant.import.notice.contains("正在生成"));
        h.app.assistant.busy_override = false;
        h.frame();
        h.frame();
        assert!(h.app.assistant.history.is_empty(), "恢复空闲后不得补导入");
        assert!(h.all_text().contains("导入本机会话"));

        // 读取期间候选来源标识或路径变化：校验失败不落库。
        h.app.assistant.import.notice.clear();
        let (tx, parsed) = h.stage_pending("pi-a");
        let index = h
            .app
            .assistant
            .import
            .candidates
            .iter()
            .position(|c| c.session_id == "pi-a")
            .unwrap();
        h.app.assistant.import.candidates[index].session_id = "源已变化".into();
        tx.send(Ok(parsed)).unwrap();
        h.wait_import();
        assert!(h.app.assistant.history.is_empty(), "来源变化时不得导入");
        assert!(h.app.assistant.import.notice.contains("来源已变化"));
    }

    #[test]
    fn discovery_reports_scan_and_read_errors_and_bounds_jsonl_line() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let loop_dir = root.join("pi-loop");
        std::os::unix::fs::symlink("pi-loop", &loop_dir).unwrap();
        let sources = logs::Sources {
            pi_sessions: loop_dir,
            claude_projects: root.join("missing-claude"),
            codex_home: root.join("missing-codex"),
        };
        let discovery = discover_in(&sources);
        assert!(discovery.candidates.is_empty());
        assert!(
            discovery.errors.iter().any(|e| e.contains("日志目录无法读取")),
            "目录扫描错误不得静默：{:?}",
            discovery.errors
        );

        let missing = root.join("missing.jsonl");
        let discovery = discover_files(
            vec![logs::LogFile {
                agent: "pi",
                path: missing,
            }],
            vec![],
        );
        assert!(discovery.candidates.is_empty());
        assert!(
            discovery
                .errors
                .iter()
                .any(|e| e.contains("Pi 会话日志读取失败")),
            "文件读取错误不得静默：{:?}",
            discovery.errors
        );

        let jsonl = root.join("lines.jsonl");
        fs::write(&jsonl, "{\"type\":\"session\"}\n{\"x\":\"12345678901234567890\"}\n").unwrap();
        let mut seen = 0;
        assert!(for_each_json_limit(&jsonl, 16, |_| seen += 1).is_err());
        assert_eq!(seen, 0, "单行超限时不得继续解析");
        seen = 0;
        for_each_json_limit(&jsonl, 4096, |_| seen += 1).unwrap();
        assert_eq!(seen, 2);
    }

    #[test]
    fn codex_prefers_complete_event_messages_and_filters_old_fallback_injections() {
        let tmp = tempfile::tempdir().unwrap();
        let mixed = tmp.path().join("mixed.jsonl");
        write_text(
            &mixed,
            &[
                r#"{"timestamp":"2026-01-02T05:00:00.000Z","type":"session_meta","payload":{"id":"mix","cwd":"/项目","model":"codex-model"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:01.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>/项目</cwd>\n</environment_context>"}]}}"#,
                r##"{"timestamp":"2026-01-02T05:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /项目\n\n<INSTRUCTIONS>\n秘密指令\n</INSTRUCTIONS>"}]}}""##,
                r#"{"timestamp":"2026-01-02T05:00:03.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"旧响应问题"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:04.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"旧响应回答"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:05.000Z","type":"event_msg","payload":{"type":"user_message","message":"事件问题"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:06.000Z","type":"event_msg","payload":{"type":"agent_message","message":"事件回答"}}"#,
            ],
        );
        let parsed = parse_codex(&mixed).unwrap().unwrap();
        assert_eq!(parsed.turns.len(), 1);
        assert_eq!(parsed.turns[0].question, "事件问题");
        assert_eq!(parsed.turns[0].answer, "事件回答");
        let joined = format!("{}{}", parsed.turns[0].question, parsed.turns[0].answer);
        for hidden in ["环境", "AGENTS", "秘密指令", "旧响应"] {
            assert!(!joined.contains(hidden), "优先事件问答时不得混入 {hidden}: {joined}");
        }

        // 旧日志没有完整 event_msg：回退 response_item 并过滤注入内容。
        let old = tmp.path().join("old.jsonl");
        write_text(
            &old,
            &[
                r#"{"timestamp":"2026-01-02T05:00:00.000Z","type":"session_meta","payload":{"id":"old","cwd":"/项目","model":"codex-model"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:01.000Z","type":"event_msg","payload":{"type":"agent_message","message":"不完整事件"}}"#,
                r#"{"timestamp":"2026-01-02T05:00:02.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>/项目</cwd>\n</environment_context>"}]}}"#,
                r##"{"timestamp":"2026-01-02T05:00:03.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /项目\n\n<INSTRUCTIONS>\n秘密指令\n</INSTRUCTIONS>"}]}}""##,
                r#"{"timestamp":"2026-01-02T05:00:04.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"旧日志真实问题"}]}}"#,
                r#"{"timestamp":"2026-01-02T05:00:05.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"旧日志真实回答"}]}}"#,
            ],
        );
        let parsed = parse_codex(&old).unwrap().unwrap();
        assert_eq!(parsed.turns.len(), 1);
        assert_eq!(parsed.turns[0].question, "旧日志真实问题");
        assert_eq!(parsed.turns[0].answer, "旧日志真实回答");
        let joined = format!("{}{}", parsed.turns[0].question, parsed.turns[0].answer);
        for hidden in ["环境", "AGENTS", "秘密指令", "不完整事件"] {
            assert!(!joined.contains(hidden), "旧日志 fallback 不应导入 {hidden}: {joined}");
        }
    }

    #[test]
    fn import_selection_keeps_search_fold_archive_filter_cwd_and_drafts() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let cwd_text = fx.cwd_a.to_string_lossy().into_owned();
        let existing = Chat {
            title: "已有会话".into(),
            draft: "已有草稿".into(),
            session: Some(Session {
                cwd: cwd_text.clone(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut h = Harness::new(
            Assistant {
                import: ImportState {
                    sources: Some(fx.sources.clone()),
                    ..Default::default()
                },
                history: vec![existing],
                active: Some(0),
                ..Default::default()
            },
            db,
            980.0,
        );
        h.click_button("收起项目 仓库甲");
        h.app.assistant.filter = "Pi".into();
        h.app.assistant.show_archived = true;
        h.frame();
        h.frame();

        h.click_button("导入会话");
        h.wait_discovery();
        h.click_button("导入 Pi 提问");
        h.wait_import();
        assert_eq!(h.app.assistant.history.len(), 2);
        assert_eq!(h.app.assistant.active, Some(1));
        assert_eq!(h.app.assistant.history[0].draft, "已有草稿");
        assert_eq!(h.app.assistant.session().cwd, cwd_text);
        assert_eq!(h.app.assistant.filter, "Pi");
        assert!(h.app.assistant.show_archived);

        // 切换回会话记录后，搜索命中导入会话；清除搜索后折叠状态仍在。
        h.app.assistant.show_archived = false;
        h.frame();
        h.frame();
        assert!(h.nodes().iter().any(|n| {
            n.role() == Role::Button && n.label() == Some("删除 Pi 提问")
        }));
        h.app.assistant.filter.clear();
        h.frame();
        h.frame();
        assert!(h.nodes().iter().any(|n| {
            n.role() == Role::Button && n.label() == Some("展开项目 仓库甲")
        }));
        assert_eq!(h.app.assistant.history[0].draft, "已有草稿");
        assert_eq!(h.app.assistant.session().cwd, cwd_text);
    }

    #[test]
    fn import_save_failure_rolls_back_and_keeps_draft_then_retry_succeeds() {
        let fx = fixture();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let assistant = Assistant {
            import: ImportState {
                sources: Some(fx.sources.clone()),
                ..Default::default()
            },
            new_chat: Chat {
                draft: "未发送的新对话草稿".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut h = Harness::new(assistant, db, 980.0);
        h.click_button("导入会话");
        h.wait_discovery();
        h.app.db.execute_batch("PRAGMA query_only=ON").unwrap();
        h.click_button("导入 Pi 提问");
        h.wait_import();
        assert!(h.app.assistant.history.is_empty(), "写库失败不得留下半截会话");
        assert_eq!(h.app.assistant.active, None);
        assert_eq!(h.app.assistant.new_chat.draft, "未发送的新对话草稿");
        assert!(!h.app.assistant.import.notice.is_empty());
        assert!(h.all_text().contains("导入本机会话"), "失败后保留对话框以便重试");
        assert_eq!(
            store::get::<serde_json::Value>(&h.app.db, "aiChatSessions").unwrap(),
            serde_json::Value::Null
        );
        h.app.db.execute_batch("PRAGMA query_only=OFF").unwrap();
        h.click_button("导入 Pi 提问");
        h.wait_import();
        assert_eq!(h.app.assistant.history.len(), 1);
        assert_eq!(h.app.assistant.active, Some(0));
        assert_eq!(h.app.assistant.new_chat.draft, "未发送的新对话草稿");
    }
}
