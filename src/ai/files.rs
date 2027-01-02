//! AI 页项目文件面板：目录、预览与搜索只读 cwd；仅搜索结果导出在用户确认后另存为新 .txt 文件。

use super::messages::markdown;
use cpui::{Align, FileDialog, FileDialogOutcome, Font, IconName as Icon, Key, Ui, Waker};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

pub(super) const MAX_FILE_BYTES: usize = 128 * 1024;
/// 面板展开时比对 mtime 的间隔；只在界面帧里做，不常驻线程。
pub(super) const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 目录列表展开后的高度上限，供预览高度预算扣除。
pub(super) const TOC_MAX_HEIGHT: f32 = 140.;

/// 项目内容搜索的固定预算：单文件读取、合计读取、命中条数与遍历文件数都有上限。
pub(super) const SEARCH_MAX_FILE_BYTES: usize = 256 * 1024;
pub(super) const SEARCH_TOTAL_BYTES: usize = 8 * 1024 * 1024;
pub(super) const SEARCH_MAX_RESULTS: usize = 200;
pub(super) const SEARCH_MAX_FILES: usize = 2000;
const SEARCH_MAX_DEPTH: usize = 8;
const SEARCH_WORKERS: usize = 4;
const EXPORT_DIALOG_KEY: &str = "search-export";
const EXPORT_FILE_NAME: &str = "项目内容搜索结果.txt";
const SEARCH_SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".next"];
pub(super) const SEARCH_MAX_LINE_CHARS: usize = 160;
/// 命令面板文件快速打开只遍历路径，不读文件内容，也不跟随符号链接。
pub(super) const PALETTE_MAX_RESULTS: usize = 8;
const PALETTE_MAX_FILES: usize = 2000;
const PALETTE_MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub name: String,
    pub rel: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FileData {
    Text { text: String, truncated: bool },
    Binary,
}

pub(super) enum DirState {
    Loading,
    Ready(Vec<Entry>),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Heading {
    pub level: u8,
    pub text: String,
    /// 标题行在源文本中的字节偏移，预览据此分段定位。
    pub offset: usize,
}

/// 项目内容搜索的一条命中：相对路径、1 起行号与截断后的行文本。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SearchHit {
    pub rel: String,
    pub line: usize,
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    pub files_scanned: usize,
    pub truncated: bool,
}

#[derive(Clone, Copy)]
struct SearchLimits {
    file_bytes: usize,
    total_bytes: usize,
    max_results: usize,
    max_files: usize,
}

const SEARCH_LIMITS: SearchLimits = SearchLimits {
    file_bytes: SEARCH_MAX_FILE_BYTES,
    total_bytes: SEARCH_TOTAL_BYTES,
    max_results: SEARCH_MAX_RESULTS,
    max_files: SEARCH_MAX_FILES,
};

#[derive(Default)]
struct Search {
    open: bool,
    query: String,
    filter: String,
    focus: bool,
    running: bool,
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<Result<SearchOutcome, String>>>,
    outcome: Option<SearchOutcome>,
    notice: Option<String>,
    /// 点击导出时冻结的文本，选定保存路径前有效；重新搜索或切会话时清掉。
    export_pending: Option<String>,
}

/// 命令面板文件快速打开：按查询词在后台线程遍历当前 cwd 的路径并把最近打开的文件排前。
#[derive(Default)]
struct Palette {
    cwd: String,
    raw: String,
    cancel: Option<Arc<AtomicBool>>,
    rx: Option<Receiver<Vec<String>>>,
    hits: Vec<String>,
    loading: bool,
    recent: Vec<String>,
    recent_cwd: String,
}

impl Palette {
    fn cancel(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.rx = None;
        self.loading = false;
    }

    fn touch(&mut self, cwd: &str, rel: &str) {
        if self.recent_cwd != cwd {
            self.recent_cwd = cwd.to_owned();
            self.recent.clear();
        }
        self.recent.retain(|item| item != rel);
        self.recent.insert(0, rel.to_owned());
        self.recent.truncate(PALETTE_MAX_RESULTS);
    }
}

enum FileState {
    Loading,
    Ready(FileData),
    Error(String),
}

/// 预览查找：只存命中行号、每行起始偏移与扫描时的查询串，正文不重写也不重扫。
#[derive(Default)]
struct Find {
    open: bool,
    query: String,
    hits: Vec<usize>,
    /// 每行在源码中的起始字节偏移，供虚拟列表按需切行，不复制正文。
    lines: Vec<usize>,
    scanned: String,
    stale: bool,
    active: usize,
    scroll: bool,
    focus: bool,
}

struct DirTask {
    key: String,
    rx: Receiver<Result<Vec<Entry>, String>>,
}

struct FileTask {
    key: String,
    rx: Receiver<Result<FileData, String>>,
}

#[cfg(test)]
struct Injected {
    cwd: String,
    dirs: HashMap<String, Vec<Entry>>,
    files: HashMap<String, FileData>,
}

#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    cwd: String,
    dirs: HashMap<String, DirState>,
    expanded: HashSet<String>,
    dir_rx: Option<DirTask>,
    selected: Option<String>,
    file: Option<FileState>,
    file_rx: Option<FileTask>,
    open_rx: Option<Receiver<Result<(), String>>>,
    /// 导出写入结果接收端；放面板层且不随 clear_state 重置，切会话后仍能提示。
    export_rx: Option<Receiver<Result<(), String>>>,
    notice: Option<String>,
    typeset: markdown::Typeset,
    reload: bool,
    headings: Vec<Heading>,
    toc_open: bool,
    toc_jump: Option<usize>,
    find: Find,
    tabs: Vec<String>,
    search: Search,
    palette: Palette,
    last_poll: Option<Instant>,
    dir_stamps: HashMap<String, Option<SystemTime>>,
    file_stamp: Option<SystemTime>,
    #[cfg(test)]
    injected: Option<Injected>,
}

impl Panel {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn cwd(&self) -> &str {
        &self.cwd
    }

    #[cfg(test)]
    pub(super) fn inject_for_test(
        &mut self,
        cwd: &str,
        dirs: HashMap<String, Vec<Entry>>,
        files: HashMap<String, FileData>,
    ) {
        self.injected = Some(Injected { cwd: cwd.to_owned(), dirs, files });
    }

    pub(super) fn toggle(&mut self, cwd: &str, waker: Waker) {
        if self.open {
            self.close();
            return;
        }
        if cwd.is_empty() {
            return;
        }
        self.open = true;
        self.cwd = cwd.to_owned();
        self.clear_state();
        self.start_dir(String::new(), waker);
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.cwd.clear();
        self.clear_state();
    }

    /// 切换会话时保留面板开关，丢弃旧目录、预览和缓存，下一帧重新读取新 cwd。
    pub(super) fn on_switch(&mut self) {
        if self.open {
            self.clear_state();
            self.reload = true;
        }
        self.palette = Palette::default();
    }

    pub(super) fn sync(&mut self, cwd: &str, waker: Waker) {
        if !self.open {
            return;
        }
        if cwd.is_empty() {
            self.close();
            return;
        }
        if self.cwd != cwd {
            self.cwd = cwd.to_owned();
            self.clear_state();
            self.palette = Palette::default();
            self.reload = true;
        }
        if self.reload || (!self.dirs.contains_key("") && self.dir_rx.is_none()) {
            self.reload = false;
            self.start_dir(String::new(), waker);
        }
    }

    fn clear_state(&mut self) {
        self.dirs.clear();
        self.expanded.clear();
        self.dir_rx = None;
        self.selected = None;
        self.file = None;
        self.file_rx = None;
        self.open_rx = None;
        self.notice = None;
        self.typeset = markdown::Typeset::default();
        self.reload = false;
        self.headings.clear();
        self.toc_open = false;
        self.toc_jump = None;
        self.find = Find::default();
        self.tabs.clear();
        if let Some(flag) = self.search.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.search = Search::default();
        self.palette.cancel();
        self.palette.cwd.clear();
        self.palette.raw.clear();
        self.palette.hits.clear();
        self.last_poll = None;
        self.dir_stamps.clear();
        self.file_stamp = None;
    }

    fn start_dir(&mut self, rel: String, waker: Waker) {
        if self.dir_rx.as_ref().is_some_and(|task| task.key == rel) {
            return;
        }
        // 新目录请求覆盖旧请求：旧请求尚未完成的目录收起，避免旧结果丢失后卡在加载态。
        if let Some(old) = self.dir_rx.take() {
            if !old.key.is_empty() {
                self.expanded.remove(&old.key);
            }
            self.dirs.remove(&old.key);
        }
        #[cfg(test)]
        if let Some(injected) = &self.injected
            && injected.cwd == self.cwd
        {
            let state = injected
                .dirs
                .get(&rel)
                .cloned()
                .map_or_else(|| DirState::Error("目录不存在".into()), DirState::Ready);
            self.dirs.insert(rel, state);
            return;
        }
        self.dirs.insert(rel.clone(), DirState::Loading);
        self.dir_stamps.insert(rel.clone(), mtime_of(&self.cwd, &rel));
        self.dir_rx = Some(spawn_dir_task(self.cwd.clone(), rel, waker));
    }

    pub(super) fn toggle_dir(&mut self, rel: &str, waker: Waker) {
        if rel.is_empty() {
            return;
        }
        if self.expanded.remove(rel) {
            if self.dir_rx.as_ref().is_some_and(|task| task.key == rel) {
                self.dir_rx = None;
                self.dirs.remove(rel);
            }
            return;
        }
        self.expanded.insert(rel.to_owned());
        match self.dirs.get(rel) {
            Some(DirState::Ready(_)) => {}
            Some(DirState::Loading) if self.dir_rx.as_ref().is_some_and(|task| task.key == rel) => {}
            _ => self.start_dir(rel.to_owned(), waker),
        }
    }

    fn start_file(&mut self, rel: String, waker: Waker) {
        if self.file_rx.as_ref().is_some_and(|task| task.key == rel) {
            return;
        }
        // 新文件请求覆盖旧请求，旧结果接收端直接丢弃。
        self.file_rx = None;
        #[cfg(test)]
        if let Some(injected) = &self.injected
            && injected.cwd == self.cwd
        {
            let state = injected
                .files
                .get(&rel)
                .cloned()
                .map_or_else(|| FileState::Error("文件不存在".into()), FileState::Ready);
            self.file = Some(state);
            return;
        }
        self.file = Some(FileState::Loading);
        self.file_stamp = mtime_of(&self.cwd, &rel);
        self.file_rx = Some(spawn_file_task(self.cwd.clone(), rel, waker));
    }

    /// 文件树点击：未打开则开标签，已选中同一文件则关闭该标签（保留旧行为）。
    pub(super) fn toggle_file(&mut self, rel: &str, waker: Waker) {
        if self.selected.as_deref() == Some(rel) {
            self.close_tab(rel, waker);
            return;
        }
        self.open_tab(rel, waker);
    }

    /// 打开或切到某个标签；已存在时只切换不重复入栈。
    pub(super) fn open_tab(&mut self, rel: &str, waker: Waker) {
        if rel.is_empty() {
            return;
        }
        if !self.tabs.iter().any(|tab| tab == rel) {
            self.tabs.push(rel.to_owned());
        }
        if !self.cwd.is_empty() {
            let cwd = self.cwd.clone();
            self.palette.touch(&cwd, rel);
        }
        self.selected = Some(rel.to_owned());
        self.file = Some(FileState::Loading);
        self.toc_open = false;
        // 换文件时保留查找词，命中序号从头算，新内容就绪后定位第一处。
        self.find.stale = true;
        self.find.active = 0;
        self.find.scroll = true;
        self.start_file(rel.to_owned(), waker);
        self.refresh_headings();
    }

    /// 点标签切换：当前标签不重读。
    pub(super) fn select_tab(&mut self, rel: &str, waker: Waker) {
        if self.selected.as_deref() == Some(rel) {
            return;
        }
        self.open_tab(rel, waker);
    }

    /// 关闭一个标签；关的是当前标签时切到相邻标签，没有剩余标签就回到空预览。
    pub(super) fn close_tab(&mut self, rel: &str, waker: Waker) {
        let Some(index) = self.tabs.iter().position(|tab| tab == rel) else {
            return;
        };
        self.tabs.remove(index);
        if self.selected.as_deref() != Some(rel) {
            return;
        }
        self.selected = None;
        self.file = None;
        self.file_rx = None;
        self.find = Find::default();
        self.headings.clear();
        self.toc_open = false;
        if let Some(next) = self.tabs.get(index).or_else(|| self.tabs.last()).cloned() {
            self.open_tab(&next, waker);
        }
    }

    pub(super) fn close_all_tabs(&mut self) {
        self.tabs.clear();
        self.selected = None;
        self.file = None;
        self.file_rx = None;
        self.find = Find::default();
        self.headings.clear();
        self.toc_open = false;
        self.toc_jump = None;
    }

    /// 拖拽标签后把被拖动项从 `from` 移到 `to`；越界或原地不动时忽略。
    pub(super) fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
    }

    pub(super) fn tabs(&self) -> &[String] {
        &self.tabs
    }

    /// 预览内容或选中文件变化后重算目录；只在内容变化时扫一次源文本。
    fn refresh_headings(&mut self) {
        self.headings.clear();
        self.toc_jump = None;
        let Some(selected) = self.selected.as_deref() else {
            return;
        };
        if !is_markdown(selected) {
            return;
        }
        if let Some(FileState::Ready(FileData::Text { text, .. })) = &self.file {
            self.headings = extract_headings(text);
        }
    }

    /// 面板展开时每 2 秒比对一次 mtime：外部改动后重新读取，不引入 notify 也不留常驻线程。
    pub(super) fn poll(&mut self, waker: Waker) {
        if !self.open || self.last_poll.is_some_and(|at| at.elapsed() < POLL_INTERVAL) {
            return;
        }
        self.last_poll = Some(Instant::now());
        // 每轮只重读一项：其余变化留到下一轮，不把后台线程一次拉满。
        if self.poll_file(waker.clone()) {
            return;
        }
        self.poll_dirs(waker);
    }

    /// 只轮询未截断的预览文件；超过 128 KiB 的文件不参与变化检测。
    fn poll_file(&mut self, waker: Waker) -> bool {
        if self.file_rx.is_some() || self.dir_rx.is_some() {
            return false;
        }
        let Some(rel) = self.selected.clone() else {
            return false;
        };
        if !matches!(self.file, Some(FileState::Ready(FileData::Text { truncated: false, .. }))) {
            return false;
        }
        let stamp = mtime_of(&self.cwd, &rel);
        if stamp == self.file_stamp {
            return false;
        }
        // 保留旧内容直到新结果到达；删除或无权限时由读取结果显示单行说明。
        self.file_stamp = stamp;
        self.file_rx = Some(spawn_file_task(self.cwd.clone(), rel, waker));
        true
    }

    fn poll_dirs(&mut self, waker: Waker) {
        if self.dir_rx.is_some() {
            return;
        }
        let mut candidates: Vec<String> = vec![String::new()];
        candidates.extend(self.expanded.iter().cloned());
        for rel in candidates {
            let stamp = mtime_of(&self.cwd, &rel);
            match self.dir_stamps.get(&rel) {
                Some(previous) if *previous == stamp => continue,
                None => {
                    self.dir_stamps.insert(rel, stamp);
                    continue;
                }
                Some(_) => {}
            }
            // 保留当前列表与展开态，等新结果到达再替换。
            self.dir_stamps.insert(rel.clone(), stamp);
            self.dir_rx = Some(spawn_dir_task(self.cwd.clone(), rel, waker));
            return;
        }
    }

    pub(super) fn dir_state(&self, rel: &str) -> Option<&DirState> {
        self.dirs.get(rel)
    }

    pub(super) fn is_expanded(&self, rel: &str) -> bool {
        self.expanded.contains(rel)
    }

    pub(super) fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub(super) fn has_preview(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 每帧收回后台目录和文件读取结果，不阻塞界面。
    pub(super) fn pump(&mut self) {
        if !self.open {
            return;
        }
        let dir_result = match &self.dir_rx {
            Some(task) => match task.rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("读取目录的后台任务中断".into())),
            },
            None => None,
        };
        if let Some(result) = dir_result {
            if let Some(task) = self.dir_rx.take() {
                let state = match result {
                    Ok(entries) => DirState::Ready(entries),
                    Err(error) => DirState::Error(error),
                };
                self.dirs.insert(task.key, state);
            }
        }
        let file_result = match &self.file_rx {
            Some(task) => match task.rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("读取文件的后台任务中断".into())),
            },
            None => None,
        };
        if let Some(result) = file_result {
            if let Some(task) = self.file_rx.take() {
                if self.selected.as_deref() == Some(task.key.as_str()) {
                    self.file = Some(match result {
                        Ok(data) => FileState::Ready(data),
                        Err(error) => FileState::Error(error),
                    });
                    self.refresh_headings();
                    // 预览内容换了（切文件、后台刷新），下次渲染重扫命中行。
                    self.find.stale = true;
                }
            }
        }
        let open_result = match &self.open_rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("打开文件的后台任务中断".into())),
            },
            None => None,
        };
        if let Some(result) = open_result {
            self.open_rx = None;
            match result {
                Ok(()) => self.notice = None,
                Err(error) => self.notice = Some(error),
            }
        }
        let search_result = match &self.search.rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("搜索项目内容的后台任务中断".into())),
            },
            None => None,
        };
        if let Some(result) = search_result {
            self.search.rx = None;
            self.search.cancel = None;
            self.search.running = false;
            match result {
                Ok(outcome) => {
                    self.search.outcome = Some(outcome);
                    self.search.notice = None;
                }
                Err(error) => self.search.notice = Some(error),
            }
        }
    }

    /// 收回后台导出结果并提示；不依赖搜索面板开关，切会话后仍能收到成败提示。
    pub(super) fn poll_export(&mut self, ui: &mut Ui<'_>) {
        let export_result = match &self.export_rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("导出失败：后台写入任务中断，请重试".into())),
            },
            None => None,
        };
        if let Some(result) = export_result {
            self.export_rx = None;
            match result {
                Ok(()) => ui.toast("已导出搜索结果").success(),
                Err(error) => ui.toast(error).danger(),
            };
        }
    }

    /// 项目内容搜索是否展开。
    pub(super) fn search_open(&self) -> bool {
        self.search.open
    }

    pub(super) fn toggle_search(&mut self) {
        if self.search.open {
            self.close_search();
        } else {
            self.search.open = true;
            self.search.focus = true;
        }
    }

    pub(super) fn close_search(&mut self) {
        if let Some(flag) = self.search.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.search = Search::default();
    }

    fn cancel_search(&mut self) {
        if let Some(flag) = self.search.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.search.rx = None;
        self.search.running = false;
    }

    fn start_search(&mut self, waker: Waker) {
        self.cancel_search();
        self.search.outcome = None;
        self.search.notice = None;
        self.search.export_pending = None;
        let query = self.search.query.trim().to_lowercase();
        if query.is_empty() {
            return;
        }
        if self.cwd.is_empty() {
            self.search.notice = Some("没有可搜索的项目目录".into());
            return;
        }
        let filters: Vec<String> = self
            .search
            .filter
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_lowercase)
            .collect();
        let cwd = self.cwd.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.search.cancel = Some(cancel);
        self.search.rx = Some(rx);
        self.search.running = true;
        thread::spawn(move || {
            let result = search_project(&cwd, &query, &filters, &flag);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    /// 项目内容搜索条与结果面板：回车或点「搜索」才读取文件，关闭或切会话取消后台任务。
    pub(super) fn search_ui(&mut self, ui: &mut Ui<'_>, max_h: f32) {
        if !self.search.open {
            return;
        }
        let mut unavailable = false;
        if let Some(choice) = ui.file_dialog_outcome(EXPORT_DIALOG_KEY)
            && let Some(text) = self.search.export_pending.take()
        {
            match choice {
                FileDialogOutcome::Chosen([path]) => {
                    let path = path.clone();
                    let (tx, rx) = mpsc::channel();
                    let waker = ui.waker();
                    self.export_rx = Some(rx);
                    thread::spawn(move || {
                        let result = write_export_file(&path, &text);
                        let _ = tx.send(result);
                        waker.wake();
                    });
                }
                FileDialogOutcome::Unavailable => unavailable = true,
                _ => {}
            }
        }
        if unavailable {
            ui.toast("导出失败：无法打开保存窗口，请重试").danger();
        }
        let t = ui.theme();
        let mut start = false;
        let mut close = false;
        let mut clicked_file: Option<String> = None;
        ui.column().w_fill().gap(6).children(|ui| {
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let input = ui
                    .text_input(&mut self.search.query)
                    .small()
                    .w_fill()
                    .icon(Icon::Search)
                    .placeholder("在项目内容里查找")
                    .aria_label("项目内容查找")
                    .response();
                if std::mem::take(&mut self.search.focus) {
                    ui.focus(&input);
                }
                if input.submitted() {
                    start = true;
                }
                if ui
                    .button("搜索项目内容")
                    .icon(Icon::Search)
                    .icon_only()
                    .small()
                    .outline()
                    .aria_label("搜索项目内容")
                    .tooltip("搜索")
                    .clicked()
                {
                    start = true;
                }
                if let Some(outcome) = &self.search.outcome
                    && !outcome.hits.is_empty()
                {
                    let tooltip = if outcome.truncated {
                        "将当前结果另存为新 TXT 文件（结果不完整）"
                    } else {
                        "将当前结果另存为新 TXT 文件"
                    };
                    if ui
                        .button("导出结果")
                        .icon(Icon::Download)
                        .icon_only()
                        .small()
                        .ghost()
                        .disabled(self.export_rx.is_some() || self.search.export_pending.is_some())
                        .aria_label("导出结果")
                        .tooltip(tooltip)
                        .clicked()
                    {
                        self.search.export_pending = Some(export_text(outcome));
                        ui.show_file_dialog(
                            EXPORT_DIALOG_KEY,
                            FileDialog::save_file()
                                .title("导出搜索结果")
                                .filter("TXT 文本", &["txt"])
                                .file_name(EXPORT_FILE_NAME),
                        );
                    }
                }
                if ui
                    .button("关闭搜索")
                    .icon(Icon::Close)
                    .icon_only()
                    .small()
                    .ghost()
                    .aria_label("关闭搜索")
                    .tooltip("关闭搜索")
                    .clicked()
                {
                    close = true;
                }
            });
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let filter = ui
                    .text_input(&mut self.search.filter)
                    .small()
                    .w(180.)
                    .placeholder("文件过滤（空格分隔）")
                    .aria_label("文件过滤")
                    .response();
                if filter.submitted() {
                    start = true;
                }
                if let Some(notice) = &self.search.notice {
                    ui.text(notice)
                        .text_sm()
                        .text_color(t.danger)
                        .w_fill()
                        .truncate()
                        .tooltip(notice.as_str());
                } else if self.search.running {
                    ui.text("正在搜索项目内容…").text_sm().muted().w_fill();
                } else if let Some(outcome) = &self.search.outcome {
                    let files = distinct_files(&outcome.hits);
                    let mut summary = format!(
                        "命中 {} 处 · {files} 个文件 · 扫描 {} 个文件",
                        outcome.hits.len(),
                        outcome.files_scanned
                    );
                    if outcome.truncated {
                        summary.push_str(" · 已达上限，结果不完整");
                    }
                    ui.text(&summary)
                        .text_sm()
                        .muted()
                        .w_fill()
                        .truncate()
                        .tooltip(summary.as_str());
                    if !outcome.hits.is_empty()
                        && ui
                            .button("复制结果")
                            .small()
                            .ghost()
                            .aria_label("复制结果")
                            .tooltip("复制全部命中到剪贴板")
                            .clicked()
                    {
                        ui.copy_text(format_hits(&outcome.hits));
                    }
                } else {
                    ui.text("回车或点搜索开始；只读取 cwd 内普通文本文件")
                        .text_sm()
                        .muted()
                        .w_fill()
                        .truncate();
                }
            });
            if let Some(outcome) = &self.search.outcome
                && !outcome.hits.is_empty()
            {
                ui.scroll().w_fill().max_h(max_h).children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        let mut last = String::new();
                        for hit in &outcome.hits {
                            if hit.rel != last {
                                last = hit.rel.clone();
                                ui.text(&hit.rel)
                                    .text_sm()
                                    .font_semibold()
                                    .w_fill()
                                    .truncate()
                                    .tooltip(hit.rel.as_str());
                            }
                            let (_, response) = ui
                                .row()
                                .w_fill()
                                .items_center()
                                .gap(8)
                                .px(4)
                                .py(2)
                                .rounded(4)
                                .hover(|s| s.bg(t.muted.alpha(0.35)))
                                .children_with_response(|ui| {
                                    ui.text(hit.line)
                                        .mono()
                                        .text_sm()
                                        .tabular_nums(true)
                                        .text_align(Align::End)
                                        .w(40.)
                                        .text_color(t.muted_foreground);
                                    ui.text(&hit.text)
                                        .mono()
                                        .text_sm()
                                        .w_fill()
                                        .truncate()
                                        .tooltip(hit.text.as_str());
                                });
                            if response.clicked() {
                                clicked_file = Some(hit.rel.clone());
                            }
                        }
                    });
                });
            }
        });
        if ui.key_pressed(Key::Escape) && ui.take_key(Key::Escape) {
            close = true;
        }
        if start {
            self.start_search(ui.waker());
        }
        if close {
            self.close_search();
        }
        if let Some(rel) = clicked_file {
            self.close_search();
            self.open_tab(&rel, ui.waker());
        }
    }

    /// 命令面板文件快速打开：只对非空查询在后台遍历当前会话 cwd 的路径，结果按最近打开排前。
    /// 返回匹配路径与是否仍在搜索；没有查询词时直接清空，不扫描磁盘。
    pub(super) fn palette_files(&mut self, cwd: &str, query: &str, waker: Waker) -> (Vec<String>, bool) {
        let raw = query.trim().to_lowercase();
        if raw.is_empty() || cwd.trim().is_empty() {
            self.palette.cancel();
            self.palette.cwd.clear();
            self.palette.raw.clear();
            self.palette.hits.clear();
            return (Vec::new(), false);
        }
        if let Some(hits) = self.palette_pump() {
            self.palette.hits = hits;
        }
        if self.palette.cwd == cwd && self.palette.raw == raw {
            return (self.palette.hits.clone(), self.palette.loading);
        }
        self.palette.cancel();
        self.palette.cwd = cwd.to_owned();
        self.palette.raw = raw.clone();
        self.palette.hits.clear();
        self.palette.loading = true;
        let recent = if self.palette.recent_cwd == cwd { self.palette.recent.clone() } else { Vec::new() };
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.palette.cancel = Some(cancel);
        self.palette.rx = Some(rx);
        let cwd = cwd.to_owned();
        thread::spawn(move || {
            let hits = find_palette_files(&cwd, &raw, &recent, &flag);
            let _ = tx.send(hits);
            waker.wake();
        });
        (Vec::new(), true)
    }

    fn palette_pump(&mut self) -> Option<Vec<String>> {
        let rx = self.palette.rx.as_ref()?;
        match rx.try_recv() {
            Ok(hits) => {
                self.palette.rx = None;
                self.palette.cancel = None;
                self.palette.loading = false;
                Some(hits)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.palette.rx = None;
                self.palette.cancel = None;
                self.palette.loading = false;
                Some(Vec::new())
            }
        }
    }

    pub(super) fn reveal(&mut self, rel: &str, waker: Waker) {
        self.open_path(rel, true, waker);
    }

    pub(super) fn open_default(&mut self, rel: &str, waker: Waker) {
        self.open_path(rel, false, waker);
    }

    fn open_path(&mut self, rel: &str, reveal: bool, waker: Waker) {
        self.notice = None;
        let cwd = self.cwd.clone();
        let rel = rel.to_owned();
        let (tx, rx) = mpsc::channel();
        self.open_rx = Some(rx);
        thread::spawn(move || {
            let result = run_open(&cwd, &rel, reveal);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    /// 预览查找条开关；面板关闭、换会话时一并清空。
    pub(super) fn find_open(&self) -> bool {
        self.find.open
    }

    pub(super) fn open_find(&mut self) {
        self.find.open = true;
        self.find.active = 0;
        self.find.scroll = true;
        self.find.focus = true;
        self.find.stale = true;
    }

    pub(super) fn close_find(&mut self) {
        self.find = Find::default();
    }

    #[cfg(test)]
    pub(super) fn find_hits(&mut self) -> &[usize] {
        self.ensure_find();
        &self.find.hits
    }

    /// 命中行之间循环：到尾回到首条，到头回到末条。
    pub(super) fn step_find(&mut self, forward: bool) {
        self.ensure_find();
        let count = self.find.hits.len();
        if count == 0 {
            return;
        }
        self.find.active = if forward {
            (self.find.active + 1) % count
        } else {
            (self.find.active + count - 1) % count
        };
        self.find.scroll = true;
    }

    fn file_text(&self) -> Option<&str> {
        match &self.file {
            Some(FileState::Ready(FileData::Text { text, .. })) => Some(text),
            _ => None,
        }
    }

    /// 只在查询串或预览内容变过时重扫一次正文：记下每行起始偏移与命中行号，大小写不敏感。
    fn ensure_find(&mut self) {
        let query = self.find.query.trim().to_lowercase();
        if !self.find.stale && self.find.scanned == query {
            return;
        }
        if self.find.scanned != query {
            self.find.active = 0;
            self.find.scroll = true;
        }
        let mut lines = Vec::new();
        let mut hits = Vec::new();
        if !query.is_empty()
            && let Some(text) = self.file_text()
        {
            for (index, line) in text.lines().enumerate() {
                lines.push(line.as_ptr() as usize - text.as_ptr() as usize);
                if line.to_lowercase().contains(&query) {
                    hits.push(index);
                }
            }
        }
        self.find.lines = lines;
        self.find.hits = hits;
        self.find.scanned = query;
        self.find.stale = false;
        if self.find.active >= self.find.hits.len() {
            self.find.active = 0;
        }
    }

    /// 预览上方的查找条：输入即计数，回车或上下按钮循环跳命中行，Esc 只关查找。
    pub(super) fn find_ui(&mut self, ui: &mut Ui<'_>) {
        if !self.find.open {
            return;
        }
        self.ensure_find();
        let t = ui.theme();
        let hits = self.find.hits.len();
        let mut step = None;
        let mut close = false;
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            ui.icon(Icon::Search).size(13).text_color(t.muted_foreground);
            let input = ui
                .text_input(&mut self.find.query)
                .small()
                .w_fill()
                .placeholder("在预览里查找")
                .aria_label("预览查找")
                .response();
            if std::mem::take(&mut self.find.focus) {
                ui.focus(&input);
            }
            if input.submitted() {
                step = Some(true);
            }
            let (count, ink) = if hits > 0 {
                (format!("{}/{hits}", self.find.active + 1), t.muted_foreground)
            } else if self.find.query.trim().is_empty() {
                ("0/0".to_owned(), t.muted_foreground)
            } else {
                ("无命中".to_owned(), t.danger)
            };
            ui.text(count).mono().text_sm().tabular_nums(true).text_color(ink);
            if ui
                .button("上一处")
                .icon(Icon::ChevronUp)
                .icon_only()
                .small()
                .ghost()
                .aria_label("上一处")
                .tooltip("上一处")
                .clicked()
            {
                step = Some(false);
            }
            if ui
                .button("下一处")
                .icon(Icon::ChevronDown)
                .icon_only()
                .small()
                .ghost()
                .aria_label("下一处")
                .tooltip("下一处")
                .clicked()
            {
                step = Some(true);
            }
            if ui
                .button("关闭查找")
                .icon(Icon::Close)
                .icon_only()
                .small()
                .ghost()
                .aria_label("关闭查找")
                .tooltip("关闭查找 · Esc")
                .clicked()
            {
                close = true;
            }
        });
        // 先于输入区抢下 Esc：查找打开时 Esc 只关查找，不触发停止生成。
        if ui.key_pressed(Key::Escape) && ui.take_key(Key::Escape) {
            close = true;
        }
        if let Some(forward) = step {
            self.step_find(forward);
        }
        if close {
            self.close_find();
        }
    }

    /// 预览唯一滚动层：查找走虚拟列表，Markdown 保持内层滚动，其余代码交给代码预览滚动入口；
    /// 调用方只给高度上限 `max_h`，截断提示与内容合计不超过它。
    pub(super) fn preview(&mut self, ui: &mut Ui<'_>, max_h: f32) {
        // 查找打开且有查询词时按源码行列出正文：命中行加底色，当前命中滚进视口。
        let searching = self.find.open && !self.find.query.trim().is_empty();
        if searching {
            self.ensure_find();
        }
        let Some(selected) = self.selected.as_deref() else {
            return;
        };
        match &self.file {
            None | Some(FileState::Loading) => {
                ui.text("正在读取文件…").text_sm().muted().w_fill();
            }
            Some(FileState::Error(error)) => {
                ui.text(error)
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip(error.as_str());
            }
            Some(FileState::Ready(FileData::Binary)) => {
                ui.text("二进制文件，无法预览").text_sm().muted().w_fill();
            }
            Some(FileState::Ready(FileData::Text { text, truncated })) => {
                if searching {
                    // 只有正文就绪且行起点建立后才消耗跳转标记，加载中不提前消费首帧定位。
                    let scroll_find = !self.find.lines.is_empty() && std::mem::take(&mut self.find.scroll);
                    find_rows(ui, text, &self.find, *truncated, scroll_find, max_h);
                } else if is_markdown(selected) {
                    let jump = self.toc_jump.take();
                    ui.scroll().w_fill().max_h(max_h).children(|ui| {
                        if *truncated {
                            truncated_notice(ui);
                        }
                        markdown_preview(ui, &mut self.typeset, &self.headings, text, jump);
                    });
                } else {
                    let t = ui.theme();
                    let language = Path::new(selected)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or_default();
                    let card_bg = if t.is_dark() {
                        t.background.mix(t.surface, 0.55)
                    } else {
                        t.surface.mix(t.muted, 0.22)
                    };
                    let notice_h = if *truncated { small_text_height(ui, false) } else { 0. };
                    // 卡片边框不占布局高度，只从限高里扣除截断提示。
                    let inner_max = (max_h - notice_h).max(0.);
                    ui.column().w_fill().gap(0.).children(|ui| {
                        if *truncated {
                            truncated_notice(ui);
                        }
                        ui.column()
                            .w_fill()
                            .rounded(8)
                            .bg(card_bg)
                            .border(1, t.border)
                            .children(|ui| {
                                markdown::code_preview_list(ui, &mut self.typeset, language, text, inner_max);
                            });
                    });
                }
            }
        }
    }

    /// Markdown 预览顶部的可折叠「目录」：无标题时不渲染，点标题由预览滚到对应位置。
    pub(super) fn toc_ui(&mut self, ui: &mut Ui<'_>) {
        if self.headings.is_empty() {
            self.toc_open = false;
            return;
        }
        let t = ui.theme();
        let open = self.toc_open;
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            if ui
                .button("目录")
                .icon(if open { Icon::ChevronDown } else { Icon::ChevronRight })
                .small()
                .ghost()
                .aria_label("目录")
                .clicked()
            {
                self.toc_open = !open;
            }
        });
        if !self.toc_open {
            return;
        }
        let mut clicked = None;
        {
            let headings = &self.headings;
            ui.scroll().w_fill().max_h(TOC_MAX_HEIGHT).children(|ui| {
                for (index, heading) in headings.iter().enumerate() {
                    let row = ui
                        .row()
                        .w_fill()
                        .items_center()
                        .py(1.)
                        .pl(4. + f32::from(heading.level - 1) * 10.)
                        .pr(4.)
                        .rounded(4.)
                        .hover(|s| s.bg(t.muted.alpha(0.35)));
                    let (_, response) = row.children_with_response(|ui| {
                        ui.text(&heading.text)
                            .text_sm()
                            .w_fill()
                            .truncate()
                            .tooltip(heading.text.as_str());
                    });
                    if response.clicked() {
                        clicked = Some(index);
                    }
                }
            });
        }
        if let Some(index) = clicked {
            self.jump_to(index);
        }
    }

    /// 点目录项：下一帧预览把该标题滚进视口；越界索引直接忽略。
    fn jump_to(&mut self, index: usize) {
        if index < self.headings.len() {
            self.toc_jump = Some(index);
        }
    }

    #[cfg(test)]
    pub(super) fn take_toc_jump(&mut self) -> Option<usize> {
        self.toc_jump.take()
    }

    /// 测试用：跳过 2 秒间隔立即比对一次 mtime。
    #[cfg(test)]
    pub(super) fn force_poll(&mut self, waker: Waker) {
        self.last_poll = None;
        self.poll(waker);
    }

    pub(super) fn toc_open(&self) -> bool {
        self.toc_open
    }

    #[cfg(test)]
    pub(super) fn headings(&self) -> &[Heading] {
        &self.headings
    }
}

/// 按标题行把 Markdown 源分段渲染：每段一个可定位控件，点击目录即可滚到对应标题。
fn markdown_preview(
    ui: &mut Ui<'_>,
    typeset: &mut markdown::Typeset,
    headings: &[Heading],
    text: &str,
    jump: Option<usize>,
) {
    if headings.is_empty() {
        markdown::prose_cached(ui, typeset, text);
        return;
    }
    let base = ui.theme().font_size;
    let mut bounds: Vec<usize> = Vec::with_capacity(headings.len() + 2);
    if headings[0].offset > 0 {
        // 第一个标题之前可能还有正文，单独占一段，标题段的序号从此补偿。
        bounds.push(0);
    }
    let prefix = bounds.len();
    bounds.extend(headings.iter().map(|heading| heading.offset));
    bounds.push(text.len());
    for (index, window) in bounds.windows(2).enumerate() {
        let column = ui.column().w_fill().gap(0.);
        // 分段后首块没有前一整块，补回整篇渲染时标题块的上间距，保证排版不变。
        let column = if index > 0 { column.mt(base * 1.5) } else { column };
        let (_, response) = column.children_with_response(|ui| {
            markdown::prose_cached(ui, typeset, &text[window[0]..window[1]]);
        });
        if jump == Some(index.saturating_sub(prefix)) {
            ui.scroll_into_view(&response);
        }
    }
}

/// 小字文本行的自然高度，与 CPUI 行盒一致；用于扣掉截断提示高度并按原行距设列表行高。
fn small_text_height(ui: &Ui<'_>, mono: bool) -> f32 {
    let size = ui.theme().font_size_sm;
    let font = if mono { Font::mono(size) } else { Font::ui(size) };
    let metrics = ui.font_system().metrics(font);
    (metrics.ascent + metrics.descent).ceil()
}

/// 按 ensure_find 记下的行起点切出第 index 行，与 str::lines 行为一致。
fn line_at<'a>(text: &'a str, starts: &[usize], index: usize) -> &'a str {
    text[starts[index]..].lines().next().unwrap_or_default()
}

fn truncated_notice(ui: &mut Ui<'_>) {
    let warning = ui.theme().warning;
    ui.text("文件过大，已截断")
        .text_sm()
        .text_color(warning)
        .w_fill();
}

/// 查找命中视图：按源码行列出正文，命中行加底色，当前命中用虚拟列表滚进视口。
/// Markdown 在查找期间也按源码行显示，因此定位到的是源码行而不是渲染后的行。
fn find_rows(ui: &mut Ui<'_>, text: &str, find: &Find, truncated: bool, scroll: bool, max_h: f32) {
    let t = ui.theme();
    let notice_h = if truncated { small_text_height(ui, false) } else { 0. };
    let row_h = small_text_height(ui, true);
    let count = find.lines.len();
    let avail = (max_h - notice_h).max(0.);
    let current = find.hits.get(find.active).copied();
    ui.column().w_fill().gap(0.).children(|ui| {
        if truncated {
            truncated_notice(ui);
        }
        // 列表自带纵向滚动，小文件按内容高度收紧，不撑到 max_h。
        if count == 0 || avail <= 0. {
            return;
        }
        let list = ui
            .list(count)
            .row_height(row_h)
            .style(cpui::Style::column().w_fill().max_h(avail))
            .show(|ui, index| {
                let hit = find.hits.binary_search(&index).is_ok();
                let is_current = current == Some(index);
                let row = ui.row().w_fill().gap(10.).px(2.);
                let row = if is_current {
                    row.bg(t.accent.alpha(0.22)).rounded(4.)
                } else if hit {
                    row.bg(t.warning.alpha(0.16)).rounded(4.)
                } else {
                    row
                };
                row.children(|ui| {
                    ui.text(index + 1)
                        .mono()
                        .text_sm()
                        .tabular_nums(true)
                        .text_align(Align::End)
                        .w(44.)
                        .text_color(t.muted_foreground);
                    ui.text(line_at(text, &find.lines, index))
                        .mono()
                        .text_sm()
                        .w_fill()
                        .truncate();
                });
            });
        if scroll && let Some(row) = current {
            ui.scroll_to_row(&list, row);
        }
    });
}

fn spawn_dir_task(cwd: String, rel: String, waker: Waker) -> DirTask {
    let (tx, rx) = mpsc::channel();
    let key = rel.clone();
    thread::spawn(move || {
        let result = list_dir(&cwd, &rel);
        let _ = tx.send(result);
        waker.wake();
    });
    DirTask { key, rx }
}

fn spawn_file_task(cwd: String, rel: String, waker: Waker) -> FileTask {
    let (tx, rx) = mpsc::channel();
    let key = rel.clone();
    thread::spawn(move || {
        let result = read_file(&cwd, &rel);
        let _ = tx.send(result);
        waker.wake();
    });
    FileTask { key, rx }
}

/// 只取 mtime 做变化判据；路径越界、文件被删或无权限都是 `None`，与上次比对后触发重读。
fn mtime_of(cwd: &str, rel: &str) -> Option<SystemTime> {
    let target = resolve_in_cwd(cwd, rel).ok()?;
    fs::metadata(target).ok()?.modified().ok()
}

/// 抽 H1–H6 标题：跳过围栏代码块，忽略空标题，记录行首字节偏移。
pub(super) fn extract_headings(text: &str) -> Vec<Heading> {
    let mut headings = Vec::new();
    let mut offset = 0;
    let mut fence: Option<&str> = None;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim_start();
        let indented = body.len() - trimmed.len() <= 3;
        let marker = ["```", "~~~"]
            .into_iter()
            .find(|marker| trimmed.starts_with(marker));
        if let Some(marker) = marker.filter(|_| indented) {
            match fence {
                None => fence = Some(marker),
                Some(open) if open == marker => fence = None,
                Some(_) => {}
            }
        } else if fence.is_none()
            && indented
        {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            let rest = &trimmed[hashes..];
            if (1..=6).contains(&hashes) && (rest.is_empty() || rest.starts_with([' ', '\t'])) {
                let title = rest.trim().trim_end_matches('#').trim_end();
                if !title.is_empty() {
                    headings.push(Heading {
                        level: hashes as u8,
                        text: title.to_owned(),
                        offset,
                    });
                }
            }
        }
        offset += line.len();
    }
    headings
}

pub(super) fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

fn run_open(cwd: &str, rel: &str, reveal: bool) -> Result<(), String> {
    let target = resolve_in_cwd(cwd, rel)?;
    let mut command = Command::new("open");
    if reveal {
        command.arg("-R");
    }
    command.arg(&target).stdin(Stdio::null());
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let bytes = if output.stderr.is_empty() { &output.stdout } else { &output.stderr };
            let text = String::from_utf8_lossy(bytes);
            let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("打开失败");
            Err(format!("打开失败：{line}"))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err("未找到 open".into()),
        Err(error) => Err(format!("打开失败：{error}")),
    }
}

fn cwd_base(cwd: &str) -> Result<PathBuf, String> {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return Err("目录不存在".into());
    }
    fs::canonicalize(cwd).map_err(|_| "目录不存在".into())
}

/// 只接受 cwd 内的相对路径：拒绝绝对路径和 `..`，canonicalize 后仍须落在 cwd 内。
fn resolve_in_cwd(cwd: &str, rel: &str) -> Result<PathBuf, String> {
    let base = cwd_base(cwd)?;
    let path = Path::new(rel);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err("路径越界".into());
    }
    let target = fs::canonicalize(base.join(path)).map_err(|_| "文件不存在".to_owned())?;
    if !target.starts_with(&base) {
        return Err("文件不存在".into());
    }
    Ok(target)
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

pub(super) fn list_dir(cwd: &str, rel: &str) -> Result<Vec<Entry>, String> {
    let base = cwd_base(cwd)?;
    let target = resolve_in_cwd(cwd, rel).map_err(|_| "目录不存在".to_owned())?;
    if !target.is_dir() {
        return Err("目录不存在".into());
    }
    let mut entries = Vec::new();
    let read = fs::read_dir(&target).map_err(|error| format!("无法读取目录：{error}"))?;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        // 逐项解析符号链接；逃出 cwd 或断链按不存在处理，不列出。
        let Ok(canonical) = fs::canonicalize(entry.path()) else {
            continue;
        };
        if !canonical.starts_with(&base) {
            continue;
        }
        let Ok(metadata) = fs::metadata(&canonical) else {
            continue;
        };
        entries.push(Entry {
            name: name.clone(),
            rel: join_rel(rel, &name),
            is_dir: metadata.is_dir(),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

pub(super) fn read_file(cwd: &str, rel: &str) -> Result<FileData, String> {
    if rel.is_empty() {
        return Err("文件不存在".into());
    }
    let target = resolve_in_cwd(cwd, rel)?;
    if !target.is_file() {
        return Err("文件不存在".into());
    }
    let mut file = File::open(&target).map_err(|error| format!("无法读取文件：{error}"))?;
    let mut data = Vec::new();
    let mut truncated = false;
    let mut buffer = [0u8; 8192];
    while data.len() <= MAX_FILE_BYTES {
        let want = (MAX_FILE_BYTES + 1 - data.len()).min(buffer.len());
        let read = match file.read(&mut buffer[..want]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(format!("无法读取文件：{error}")),
        };
        data.extend_from_slice(&buffer[..read]);
    }
    if data.len() > MAX_FILE_BYTES {
        data.truncate(MAX_FILE_BYTES);
        truncated = true;
    }
    if data.contains(&0) {
        return Ok(FileData::Binary);
    }
    Ok(FileData::Text { text: String::from_utf8_lossy(&data).into_owned(), truncated })
}

fn distinct_files(hits: &[SearchHit]) -> usize {
    let mut count = 0;
    let mut last = "";
    for hit in hits {
        if hit.rel != last {
            count += 1;
            last = hit.rel.as_str();
        }
    }
    count
}

fn format_hits(hits: &[SearchHit]) -> String {
    hits.iter()
        .map(|hit| format!("{}:{}: {}", hit.rel, hit.line, hit.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 导出内容复用复制格式；截断时单独一行标明不完整，不写查询词或绝对源路径。
fn export_text(outcome: &SearchOutcome) -> String {
    let mut text = format_hits(&outcome.hits);
    if outcome.truncated {
        text.push_str("\n\n（已达上限，结果不完整）");
    }
    text
}

/// 只在选定的绝对 .txt 上写：同目录临时文件写完 sync 后 noclobber 落位，不覆盖已有文件或符号链接。
fn write_export_file(path: &Path, text: &str) -> Result<(), String> {
    let is_txt = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"));
    if !path.is_absolute() || !is_txt {
        return Err("导出失败：请选择绝对路径的 .txt 文件".into());
    }
    let parent = path.parent().ok_or("导出失败：无法确定保存目录")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "导出失败：保存目录不存在，请换一个已有目录".to_owned(),
        std::io::ErrorKind::PermissionDenied => "导出失败：没有写入该目录的权限，请换一个位置".to_owned(),
        kind => format!("导出失败：无法在该目录新建文件（{kind:?}），请换一个位置"),
    })?;
    file.as_file_mut()
        .write_all(text.as_bytes())
        .and_then(|()| file.as_file().sync_all())
        .map_err(|error| format!("导出失败：写入出错（{:?}），请检查磁盘空间后重试", error.kind()))?;
    file.persist_noclobber(path).map(|_| ()).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            "导出失败：文件已存在，未覆盖，请换个文件名".into()
        } else {
            format!("导出失败：无法保存到目标位置（{:?}），请换一个文件名或目录", error.error.kind())
        }
    })
}

fn truncate_line(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.chars().count() <= SEARCH_MAX_LINE_CHARS {
        return trimmed.to_owned();
    }
    let mut text: String = trimmed.chars().take(SEARCH_MAX_LINE_CHARS).collect();
    text.push('…');
    text
}

/// 读取有上限的文本：超过 `limit` 截断并标记 `cut`，含 NUL 视为二进制。返回实际读取字节数。
struct TextRead {
    text: Option<String>,
    used: usize,
    cut: bool,
}

fn read_text_limited(path: &Path, limit: usize) -> TextRead {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return TextRead { text: None, used: 0, cut: false },
    };
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    while data.len() < limit {
        let want = (limit - data.len()).min(buffer.len());
        match file.read(&mut buffer[..want]) {
            Ok(0) => break,
            Ok(read) => data.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return TextRead { text: None, used: data.len(), cut: false },
        }
    }
    let mut cut = false;
    if data.len() == limit {
        let mut probe = [0u8; 1];
        if matches!(file.read(&mut probe), Ok(read) if read > 0) {
            cut = true;
        }
    }
    let used = data.len();
    if data.contains(&0) {
        return TextRead { text: None, used, cut };
    }
    TextRead { text: Some(String::from_utf8_lossy(&data).into_owned()), used, cut }
}

fn reserve_budget(total: &AtomicUsize, max: usize) -> usize {
    loop {
        let current = total.load(Ordering::Relaxed);
        if current == 0 {
            return 0;
        }
        let take = current.min(max);
        if total
            .compare_exchange(current, current - take, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return take;
        }
    }
}

/// 收集 cwd 内普通文件相对路径：跳过隐藏目录与常见构建目录，不跟随符号链接，按预算截断。
fn collect_text_files(
    base: &Path,
    filters: &[String],
    cancel: &Arc<AtomicBool>,
    max_files: usize,
) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    let mut stack = vec![(base.to_path_buf(), String::new(), 0usize)];
    'walk: while let Some((dir, rel, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                break 'walk;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = join_rel(&rel, &name);
            if kind.is_dir() {
                if name.starts_with('.') || SEARCH_SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if depth < SEARCH_MAX_DEPTH {
                    stack.push((entry.path(), child_rel, depth + 1));
                }
            } else if kind.is_file() {
                let lower = child_rel.to_lowercase();
                if !filters.iter().all(|token| lower.contains(token)) {
                    continue;
                }
                // canonicalize 后再确认落在 cwd 内，防止符号链接中途替换。
                let Ok(canonical) = fs::canonicalize(entry.path()) else { continue };
                if !canonical.starts_with(base) {
                    continue;
                }
                // 只有真的还有第 max_files+1 个候选文件时才标记不完整。
                if out.len() >= max_files {
                    truncated = true;
                    break 'walk;
                }
                out.push(child_rel);
            }
        }
    }
    out.sort();
    (out, truncated)
}

fn search_project(
    cwd: &str,
    needle: &str,
    filters: &[String],
    cancel: &Arc<AtomicBool>,
) -> Result<SearchOutcome, String> {
    search_project_with(cwd, needle, filters, cancel, SEARCH_LIMITS)
}

fn search_project_with(
    cwd: &str,
    needle: &str,
    filters: &[String],
    cancel: &Arc<AtomicBool>,
    limits: SearchLimits,
) -> Result<SearchOutcome, String> {
    let base = cwd_base(cwd)?;
    let (files, mut truncated) = collect_text_files(&base, filters, cancel, limits.max_files);
    if files.is_empty() {
        return Ok(SearchOutcome { hits: Vec::new(), files_scanned: 0, truncated });
    }
    let total = Arc::new(AtomicUsize::new(limits.total_bytes));
    let scanned = Arc::new(AtomicUsize::new(0));
    let hits = Arc::new(Mutex::new(Vec::<SearchHit>::new()));
    let capped = Arc::new(AtomicBool::new(false));
    let workers = SEARCH_WORKERS.min(files.len()).max(1);
    let chunk = files.len().div_ceil(workers).max(1);
    let needle = needle.to_owned();
    thread::scope(|scope| {
        for part in files.chunks(chunk) {
            let total = Arc::clone(&total);
            let scanned = Arc::clone(&scanned);
            let hits = Arc::clone(&hits);
            let capped = Arc::clone(&capped);
            let cancel = Arc::clone(cancel);
            let base = &base;
            let needle = &needle;
            scope.spawn(move || {
                for rel in part {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    if hits.lock().map_or(false, |slot| slot.len() >= limits.max_results) {
                        capped.store(true, Ordering::Relaxed);
                        return;
                    }
                    let Ok(canonical) = fs::canonicalize(base.join(rel)) else { continue };
                    if !canonical.starts_with(base) {
                        continue;
                    }
                    let Ok(meta) = fs::metadata(&canonical) else { continue };
                    if !meta.is_file() {
                        continue;
                    }
                    // 按文件实际大小预留，避免并行 worker 虚占 file_bytes 卡死后续文件。
                    let size = usize::try_from(meta.len()).unwrap_or(usize::MAX).min(limits.file_bytes);
                    let reserved = reserve_budget(&total, size.max(1));
                    if reserved == 0 {
                        capped.store(true, Ordering::Relaxed);
                        return;
                    }
                    scanned.fetch_add(1, Ordering::Relaxed);
                    let text = read_text_limited(&canonical, reserved);
                    total.fetch_add(reserved - text.used, Ordering::Relaxed);
                    if text.cut {
                        capped.store(true, Ordering::Relaxed);
                    }
                    let Some(text) = text.text else { continue };
                    for (index, line) in text.lines().enumerate() {
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        if !line.to_lowercase().contains(needle.as_str()) {
                            continue;
                        }
                        let Ok(mut slot) = hits.lock() else { return };
                        if slot.len() >= limits.max_results {
                            capped.store(true, Ordering::Relaxed);
                            break;
                        }
                        slot.push(SearchHit {
                            rel: rel.clone(),
                            line: index + 1,
                            text: truncate_line(line),
                        });
                    }
                }
            });
        }
    });
    let mut hits = hits.lock().map(|guard| guard.clone()).unwrap_or_default();
    hits.sort_by(|a, b| a.rel.cmp(&b.rel).then(a.line.cmp(&b.line)));
    truncated |= capped.load(Ordering::Relaxed);
    Ok(SearchOutcome { hits, files_scanned: scanned.load(Ordering::Relaxed), truncated })
}

/// 命令面板文件搜索：只遍历相对路径，不读内容；跳过隐藏与构建目录，不跟随符号链接。
fn find_palette_files(
    cwd: &str,
    query: &str,
    recent: &[String],
    cancel: &Arc<AtomicBool>,
) -> Vec<String> {
    let Ok(base) = cwd_base(cwd) else { return Vec::new() };
    let terms: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut visited = 0usize;
    let mut stack = vec![(base.clone(), String::new(), 0usize)];
    while let Some((dir, rel, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = read.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if cancel.load(Ordering::Relaxed) || visited >= PALETTE_MAX_FILES {
                break;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = join_rel(&rel, &name);
            if kind.is_dir() {
                if name.starts_with('.') || SEARCH_SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if depth < PALETTE_MAX_DEPTH {
                    stack.push((entry.path(), child_rel, depth + 1));
                }
            } else if kind.is_file() {
                visited += 1;
                let lower = child_rel.to_lowercase();
                if terms.iter().all(|term| lower.contains(term)) {
                    matches.push(child_rel);
                }
            }
        }
    }
    matches.sort_by(|a, b| {
        let rank = |rel: &str| recent.iter().position(|item| item == rel).unwrap_or(usize::MAX);
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.matches('/').count().cmp(&b.matches('/').count()))
            .then_with(|| a.cmp(b))
    });
    matches.truncate(PALETTE_MAX_RESULTS);
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{App, Context, Offscreen, Theme};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "doggy-ai-files-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn write(&self, rel: &str, content: &[u8]) {
            let path = self.path.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, content).unwrap();
        }

        fn path(&self) -> &str {
            self.path.to_str().unwrap()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready() {
            assert!(std::time::Instant::now() < until, "后台读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn directory_listing_skips_git_sorts_dirs_first_and_stays_shallow() {
        let dir = TempDir::new();
        dir.write(".git/config", b"x");
        dir.write("b.txt", b"b");
        dir.write("A.txt", b"a");
        dir.write("zeta/child.txt", b"child");
        dir.write("Alpha/one.txt", b"one");
        let entries = list_dir(dir.path(), "").unwrap();
        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "zeta", "A.txt", "b.txt"]);
        assert!(entries[0].is_dir && entries[1].is_dir);
        assert!(!entries.iter().any(|entry| entry.name == "child.txt" || entry.rel == "zeta/child.txt"));
        let nested = list_dir(dir.path(), "zeta").unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].rel, "zeta/child.txt");
        assert!(!nested[0].is_dir);
    }

    #[test]
    fn markdown_and_code_files_are_read_as_text() {
        let dir = TempDir::new();
        dir.write("README.md", "# 标题\n\n正文".as_bytes());
        dir.write("notes.markdown", "## 小节".as_bytes());
        dir.write("main.rs", "fn main() {}\n".as_bytes());
        assert!(is_markdown("README.md") && is_markdown("docs/notes.markdown"));
        assert!(!is_markdown("main.rs"));
        let md = read_file(dir.path(), "README.md").unwrap();
        assert_eq!(
            md,
            FileData::Text { text: "# 标题\n\n正文".into(), truncated: false }
        );
        let code = read_file(dir.path(), "main.rs").unwrap();
        assert_eq!(code, FileData::Text { text: "fn main() {}\n".into(), truncated: false });
    }

    #[test]
    fn large_file_is_truncated_and_nul_is_binary() {
        let dir = TempDir::new();
        let large = "a".repeat(MAX_FILE_BYTES + 64);
        dir.write("large.txt", large.as_bytes());
        let data = read_file(dir.path(), "large.txt").unwrap();
        match data {
            FileData::Text { text, truncated } => {
                assert!(truncated);
                assert_eq!(text.len(), MAX_FILE_BYTES);
                assert!(text.bytes().all(|byte| byte == b'a'));
            }
            FileData::Binary => panic!("文本大文件不应被当作二进制"),
        }
        dir.write("blob.bin", b"abc\0def");
        assert_eq!(read_file(dir.path(), "blob.bin").unwrap(), FileData::Binary);
    }

    #[test]
    fn rejects_parent_and_symlink_escape_and_missing_cwd() {
        let root = TempDir::new();
        let cwd = root.path.join("cwd");
        fs::create_dir_all(&cwd).unwrap();
        root.write("secret.txt", b"outside");
        root.write("cwd/inside.txt", b"inside");
        let cwd_text = cwd.to_str().unwrap();
        assert!(read_file(cwd_text, "../secret.txt").is_err());
        assert!(read_file(cwd_text, "/etc/passwd").is_err());
        assert!(list_dir(cwd_text, "..").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path.join("secret.txt"), cwd.join("link.txt")).unwrap();
            assert!(read_file(cwd_text, "link.txt").is_err());
            let entries = list_dir(cwd_text, "").unwrap();
            assert!(!entries.iter().any(|entry| entry.name == "link.txt"));
        }
        assert_eq!(
            read_file(cwd_text, "inside.txt").unwrap(),
            FileData::Text { text: "inside".into(), truncated: false }
        );
        let missing = root.path.join("missing");
        let missing_text = missing.to_str().unwrap();
        assert!(list_dir(missing_text, "").is_err());
        assert!(read_file(missing_text, "a.txt").is_err());
    }

    #[test]
    fn panel_loads_lazily_and_shows_notice_for_missing_path() {
        let dir = TempDir::new();
        dir.write("root.md", b"# Root");
        dir.write("sub/child.txt", b"child");
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(dir.path(), waker.clone());
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state(""), Some(DirState::Ready(_)))
        });
        let DirState::Ready(entries) = panel.dir_state("").unwrap() else { unreachable!() };
        assert!(entries.iter().any(|entry| entry.name == "sub" && entry.is_dir));
        assert!(entries.iter().any(|entry| entry.name == "root.md" && !entry.is_dir));
        assert!(panel.dir_state("sub").is_none(), "未展开的子目录不应提前读取");
        panel.toggle_dir("sub", waker.clone());
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state("sub"), Some(DirState::Ready(_)))
        });
        panel.toggle_file("root.md", waker.clone());
        wait_until(|| {
            panel.pump();
            matches!(panel.file, Some(FileState::Ready(FileData::Text { .. })))
        });
        panel.toggle_file("root.md", Waker::new(|| {}));
        assert!(panel.selected().is_none() && panel.file.is_none());
        panel.reveal("missing.txt", waker);
        wait_until(|| {
            panel.pump();
            panel.notice().is_some()
        });
        assert!(panel.notice().is_some_and(|notice| notice.contains("文件不存在")), "{:?}", panel.notice());
        panel.on_switch();
        assert!(panel.selected().is_none() && panel.dir_state("").is_none() && panel.notice().is_none());
        panel.close();
        assert!(!panel.is_open() && panel.dir_state("").is_none());
    }

    #[test]
    fn panel_open_result_only_shows_notice_on_failure() {
        let mut panel = Panel::default();
        panel.open = true;
        let (tx, rx) = mpsc::channel();
        panel.notice = Some("旧提示".into());
        panel.open_rx = Some(rx);
        tx.send(Ok(())).unwrap();
        panel.pump();
        assert!(panel.notice().is_none(), "打开成功不应留下提示");
        let (tx, rx) = mpsc::channel();
        panel.open_rx = Some(rx);
        tx.send(Err("打开失败：找不到文件".into())).unwrap();
        panel.pump();
        assert_eq!(panel.notice(), Some("打开失败：找不到文件"));
    }

    #[test]
    fn panel_missing_cwd_reports_error_without_panic() {
        let missing = std::env::temp_dir().join(format!(
            "doggy-ai-files-missing-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(missing.to_str().unwrap(), waker);
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state(""), Some(DirState::Error(_)))
        });
        let Some(DirState::Error(error)) = panel.dir_state("") else { unreachable!() };
        assert!(error.contains("目录不存在"), "{error}");
    }

    fn open_panel(dir: &TempDir) -> Panel {
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(dir.path(), waker);
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state(""), Some(DirState::Ready(_)))
        });
        panel
    }

    fn open_file(panel: &mut Panel, rel: &str) {
        panel.toggle_file(rel, Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            !matches!(panel.file, Some(FileState::Loading) | None)
        });
    }

    fn file_text(panel: &Panel) -> &str {
        match &panel.file {
            Some(FileState::Ready(FileData::Text { text, .. })) => text,
            _ => panic!("预览不是文本"),
        }
    }

    #[test]
    fn poll_refreshes_changed_file_and_skips_unchanged() {
        let dir = TempDir::new();
        dir.write("doc.md", "# 标题\n\n旧内容".as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "doc.md");
        assert!(file_text(&panel).contains("旧内容"));

        // mtime 未变时不得重读。
        panel.force_poll(Waker::new(|| {}));
        assert!(panel.file_rx.is_none(), "mtime 未变不应重读");
        assert!(file_text(&panel).contains("旧内容"));

        // 外部改写后 mtime 变化，重读并替换内容。
        dir.write("doc.md", "# 标题\n\n新内容".as_bytes());
        let newer = SystemTime::now() + Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(dir.path.join("doc.md"))
            .unwrap()
            .set_modified(newer)
            .unwrap();
        panel.force_poll(Waker::new(|| {}));
        assert!(panel.file_rx.is_some(), "mtime 变化应重读");
        wait_until(|| {
            panel.pump();
            matches!(&panel.file, Some(FileState::Ready(FileData::Text { text, .. })) if text.contains("新内容"))
        });
        assert!(file_text(&panel).contains("新内容"));
        assert_eq!(panel.headings().len(), 1, "刷新后目录应同步");
    }

    #[test]
    fn poll_skips_files_over_the_size_limit() {
        let dir = TempDir::new();
        dir.write("big.txt", "a".repeat(MAX_FILE_BYTES + 1).as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "big.txt");
        let Some(FileState::Ready(FileData::Text { truncated, .. })) = &panel.file else {
            panic!("大文件应为截断文本")
        };
        assert!(truncated);

        let newer = SystemTime::now() + Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(dir.path.join("big.txt"))
            .unwrap()
            .set_modified(newer)
            .unwrap();
        panel.force_poll(Waker::new(|| {}));
        assert!(panel.file_rx.is_none(), "超过 128 KiB 的文件不参与轮询");
    }

    #[test]
    fn poll_refreshes_changed_dir_and_keeps_it_expanded() {
        let dir = TempDir::new();
        dir.write("sub/old.txt", b"old");
        let mut panel = open_panel(&dir);
        panel.toggle_dir("sub", Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state("sub"), Some(DirState::Ready(_)))
        });
        assert!(panel.is_expanded("sub"));

        // 外部在子目录内新建文件：只有子目录的 mtime 变化。
        std::thread::sleep(Duration::from_millis(20));
        dir.write("sub/new.txt", b"new");
        panel.force_poll(Waker::new(|| {}));
        assert!(panel.dir_rx.is_some(), "目录 mtime 变化应重读");
        wait_until(|| {
            panel.pump();
            matches!(panel.dir_state("sub"), Some(DirState::Ready(entries)) if entries.iter().any(|entry| entry.name == "new.txt"))
        });
        assert!(panel.is_expanded("sub"), "刷新后保留展开态");
    }

    #[test]
    fn poll_reports_deleted_file_as_single_line_state() {
        let dir = TempDir::new();
        dir.write("gone.md", "# 标题".as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "gone.md");
        fs::remove_file(dir.path.join("gone.md")).unwrap();
        panel.force_poll(Waker::new(|| {}));
        assert!(panel.file_rx.is_some(), "文件被删应重读并得到错误态");
        wait_until(|| {
            panel.pump();
            matches!(panel.file, Some(FileState::Error(_)))
        });
        let Some(FileState::Error(error)) = &panel.file else { unreachable!() };
        assert!(!error.contains('\n'), "说明应为单行：{error:?}");
        assert!(panel.headings().is_empty(), "读不到内容时目录也清空");
    }

    #[test]
    fn extracts_h1_to_h6_and_skips_fences_and_empty_titles() {
        let text = "# 一级\n正文\n## 二级 ##\n```sh\n# 不是标题\necho x\n```\n####### 七级不算\n#\n\t### 缩进三级\n";
        let headings = extract_headings(text);
        let levels: Vec<u8> = headings.iter().map(|heading| heading.level).collect();
        assert_eq!(levels, [1, 2, 3], "只收 H1–H6 且有字的标题");
        let titles: Vec<&str> = headings.iter().map(|heading| heading.text.as_str()).collect();
        assert_eq!(titles, ["一级", "二级", "缩进三级"]);
        for heading in &headings {
            assert!(
                text[heading.offset..].trim_start().starts_with('#'),
                "偏移应指向标题行首"
            );
        }
        assert!(extract_headings("没有标题\n只有正文\n").is_empty());
        assert!(extract_headings("~~~\n# 围栏内\n~~~\n").is_empty());
    }

    #[test]
    fn jump_to_ignores_out_of_range_index() {
        let dir = TempDir::new();
        dir.write("guide.md", "# 一\n\n## 二\n".as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "guide.md");
        assert_eq!(panel.headings().len(), 2);
        panel.jump_to(1);
        assert_eq!(panel.take_toc_jump(), Some(1));
        assert_eq!(panel.take_toc_jump(), None, "跳转只消费一次");
        panel.jump_to(9);
        assert_eq!(panel.take_toc_jump(), None, "越界索引不滚动");
    }

    struct TocApp {
        panel: Panel,
    }

    impl App for TocApp {
        /// 与 `workspace::files_panel` 的卡片同款外观，截图能对照实窗里的位置与层次。
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let t = ui.theme();
            ui.column()
                .w(842.)
                .h_fill()
                .p(10.)
                .children(|ui| {
                    ui.column()
                        .w_fill()
                        .gap(8.)
                        .p(10.)
                        .rounded(14.)
                        .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
                        .border(1, t.border.alpha(0.85))
                        .children(|ui| {
                            self.panel.toc_ui(ui);
                            self.panel.preview(ui, 240.);
                        });
                });
        }
    }

    fn nodes(ctx: &Context) -> Vec<cpui::accesskit::Node> {
        ctx.accessibility().nodes.into_iter().map(|(_, node)| node).collect()
    }

    fn node_bounds(ctx: &Context, value: &str) -> Option<cpui::accesskit::Rect> {
        ctx.accessibility()
            .nodes
            .into_iter()
            .filter(|(_, node)| node.value() == Some(value) || node.label() == Some(value))
            .filter_map(|(_, node)| node.bounds())
            .min_by(|a, b| a.y0.total_cmp(&b.y0))
    }

    fn click_button<A: App>(ctx: &mut Context, target: &mut Offscreen, app: &mut A, label: &str) {
        let id = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, node)| (node.role() == Role::Button && node.label() == Some(label)).then_some(id))
            .unwrap_or_else(|| panic!("找不到按钮 {label:?}"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        }));
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    /// 点标题行：取最靠上的一处（目录在预览上方，与预览里的同名标题区分）。
    fn pointer_click_value(ctx: &mut Context, target: &mut Offscreen, app: &mut TocApp, value: &str) {
        let rect = node_bounds(ctx, value).unwrap_or_else(|| panic!("找不到节点 {value:?}"));
        ctx.input.pointer = Some((
            ((rect.x0 + rect.x1) / 2.0) as f32,
            ((rect.y0 + rect.y1) / 2.0) as f32,
        ));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    fn save_png(target: &Offscreen, path: &std::path::Path) {
        let snap = target.snapshot();
        let rgba: Vec<_> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        std::fs::write(path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
    }

    #[test]
    fn toc_button_lists_headings_and_click_scrolls_preview() {
        let dir = TempDir::new();
        let mut text = String::from("# 指南\n\n开头正文。\n");
        for index in 1..=8 {
            text.push_str(&format!("\n## 小节 {index}\n\n段落 {index} 正文。\n"));
        }
        dir.write("guide.md", text.as_bytes());
        let shots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase11");
        std::fs::create_dir_all(&shots).unwrap();

        for (name, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
            let mut panel = open_panel(&dir);
            open_file(&mut panel, "guide.md");
            assert_eq!(panel.headings().len(), 9);
            let mut ctx = Context::new(Theme { motion: 0., ..theme });
            let mut target = Offscreen::new(842., 900., 1.).unwrap();
            let mut app = TocApp { panel };
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);

            let labels: Vec<String> = nodes(&ctx)
                .iter()
                .filter_map(|node| node.value().map(str::to_owned))
                .collect();
            assert!(labels.iter().any(|label| label == "小节 8"), "{name}: 缺少预览标题");
            assert_eq!(
                labels.iter().filter(|label| *label == "小节 8").count(),
                1,
                "{name}: 折叠时只显示预览里的标题，目录不列项"
            );
            assert!(!app.panel.toc_open(), "{name}: 默认应折叠");

            click_button(&mut ctx, &mut target, &mut app, "目录");
            assert!(app.panel.toc_open(), "{name}: 点目录按钮应展开");
            let listed: Vec<String> = nodes(&ctx)
                .iter()
                .filter_map(|node| node.value().map(str::to_owned))
                .collect();
            assert_eq!(
                listed.iter().filter(|label| *label == "小节 8").count(),
                2,
                "{name}: 展开后目录与预览各有一份标题"
            );
            save_png(&target, &shots.join(format!("files-toc-{name}.png")));

            let before = node_bounds(&ctx, "段落 8 正文。");
            pointer_click_value(&mut ctx, &mut target, &mut app, "小节 8");
            let after = node_bounds(&ctx, "段落 8 正文。").unwrap_or_else(|| panic!("{name}: 滚动后缺少末尾段落"));
            assert!(after.y0 >= 0. && after.y1 <= 900., "{name}: 末尾段落应在视口内 {after:?}");
            if let Some(before) = before {
                assert!(after.y0 < before.y0 - 20., "{name}: 点目录应把标题滚进视口 {} → {}", before.y0, after.y0);
            }
        }
    }

    #[test]
    fn find_counts_case_insensitive_lines_and_cycles_through_hits() {
        let dir = TempDir::new();
        dir.write(
            "code.rs",
            "fn main() {\n    let Needle = 1;\n}\n// needle 注释\nlet other = 2;\n".as_bytes(),
        );
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "code.rs");
        panel.open_find();
        assert!(panel.find_open(), "⌘F 后查找条应打开");
        panel.find.query = "needle".into();
        assert_eq!(panel.find_hits().to_vec(), vec![1, 3], "大小写不敏感，按 0 起行号记录");
        assert_eq!(panel.find.active, 0);

        panel.step_find(true);
        assert_eq!(panel.find.active, 1);
        assert!(panel.find.scroll, "步进后要把命中行滚进视口");
        panel.step_find(true);
        assert_eq!(panel.find.active, 0, "末条再下一处循环到首条");
        panel.step_find(false);
        assert_eq!(panel.find.active, 1, "首条再上一处循环到末条");

        // 换文件保留查询词，命中序号从头算。
        dir.write("other.rs", "// needle 也在这里\n".as_bytes());
        open_file(&mut panel, "other.rs");
        assert_eq!(panel.find_hits().to_vec(), vec![0]);
        assert_eq!(panel.find.active, 0);

        panel.close_find();
        assert!(!panel.find_open());
        assert_eq!(panel.find_hits().len(), 0, "关闭后不再匹配");
    }

    #[test]
    fn find_positions_markdown_by_source_line() {
        let dir = TempDir::new();
        dir.write(
            "guide.md",
            "# 标题\n\n第一段内容。\n\n## 关键小节\n\n包含 关键字 的段落。\n".as_bytes(),
        );
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "guide.md");
        panel.open_find();
        panel.find.query = "关键字".into();
        assert_eq!(
            panel.find_hits().to_vec(),
            vec![6],
            "Markdown 命中按源码行定位（第 7 行渲染后可能占据不同行数）"
        );
        panel.find.query = "标题".into();
        assert_eq!(panel.find_hits().to_vec(), vec![0], "标题行也算命中");
        panel.find.query = "不存在的词".into();
        assert!(panel.find_hits().is_empty());
        panel.step_find(true);
        assert_eq!(panel.find.active, 0, "零命中时步进不越界");
    }

    #[test]
    fn find_line_starts_match_lines_on_edge_cases_and_rebuild_on_refresh() {
        let text = "甲\r\n\r\n乙\n\n丙\r";
        let dir = TempDir::new();
        dir.write("edge.txt", text.as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "edge.txt");
        panel.open_find();
        panel.find.query = "乙".into();
        assert_eq!(panel.find_hits().to_vec(), vec![2], "空行与 CRLF 不改变行号");
        assert_eq!(panel.find.lines, vec![0, 5, 7, 11, 12], "只存每行起始偏移");
        let rendered: Vec<&str> = (0..panel.find.lines.len())
            .map(|index| line_at(text, &panel.find.lines, index))
            .collect();
        assert_eq!(rendered, text.lines().collect::<Vec<_>>(), "行切分与 str::lines 一致");
        assert_eq!(rendered[4], "丙\r", "末尾孤立回车留在行内");

        panel.find.query = "丙".into();
        assert_eq!(panel.find_hits().to_vec(), vec![4], "中文按行起点切分命中");

        // 刷新正文后只重建偏移与命中，不复制正文。
        let refreshed = "新一行\n命中\n\n";
        panel.file = Some(FileState::Ready(FileData::Text { text: refreshed.into(), truncated: false }));
        panel.find.stale = true;
        panel.find.query = "命中".into();
        assert_eq!(panel.find_hits().to_vec(), vec![1]);
        assert_eq!(panel.find.lines.len(), 3, "尾换行不多出空行");
        assert_eq!(line_at(refreshed, &panel.find.lines, 2), "");
    }

    #[test]
    fn find_virtual_list_jumps_navigates_switches_and_stays_bounded() {
        let make = |lines: usize, at: usize, needle: &str| {
            let mut text = String::new();
            for index in 0..lines {
                if index == at {
                    text.push_str(needle);
                } else {
                    text.push_str(&format!("普通行 {index}"));
                }
                text.push('\n');
            }
            text
        };
        let small = make(800, 699, "唯一命中标记 800");
        let big = make(4000, 3799, "唯一命中标记 4000");
        let other = make(600, 444, "唯一命中标记 445");
        let dir = TempDir::new();
        dir.write("far800.rs", small.as_bytes());
        dir.write("far4000.rs", big.as_bytes());
        dir.write("other.rs", other.as_bytes());
        let open_app = |file: &str| {
            let mut panel = open_panel(&dir);
            open_file(&mut panel, file);
            panel.open_find();
            panel.find.query = "唯一命中标记".into();
            FindApp { panel }
        };

        // 未打开查找时 4000 行代码预览同样首行可见且节点数受限。
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "far4000.rs");
        let mut app = FindApp { panel };
        let mut ctx = Context::new(Theme { motion: 0., ..Theme::light() });
        let mut target = Offscreen::new(842., 700., 1.).unwrap();
        ctx.frame(&mut target, &mut app);
        let first = node_bounds(&ctx, "普通行 0").expect("未查找时代码预览应显示首行");
        assert!(first.y0 >= 0. && first.y1 <= 380., "首行应在预览视口内 {first:?}");
        let preview_nodes = nodes(&ctx).len();
        assert!(
            preview_nodes < 140,
            "未查找时 4000 行代码预览节点数应受限：{preview_nodes}"
        );

        // 800 行与 4000 行都首帧跳到远处命中，节点数不应随行数线性增长。
        let mut counts = Vec::new();
        for (file, needle) in [("far800.rs", "唯一命中标记 800"), ("far4000.rs", "唯一命中标记 4000")] {
            let mut app = open_app(file);
            let mut ctx = Context::new(Theme { motion: 0., ..Theme::light() });
            let mut target = Offscreen::new(842., 700., 1.).unwrap();
            ctx.frame(&mut target, &mut app);
            let values: Vec<String> = nodes(&ctx)
                .iter()
                .filter_map(|node| node.value().map(str::to_owned))
                .collect();
            let hit = node_bounds(&ctx, needle)
                .unwrap_or_else(|| panic!("{file}: 首帧应滚到远处命中：{values:?}"));
            assert!(hit.y0 >= 0. && hit.y1 <= 380., "{file}: 命中应在预览视口内 {hit:?}");
            assert!(
                !values.iter().any(|value| value.contains("普通行 0")),
                "{file}: 跳转后不应构建行首"
            );
            counts.push(nodes(&ctx).len());
            if file == "far4000.rs" {
                // 同词刷新只重建行起点，不重新抢滚动。
                app.panel.file = Some(FileState::Ready(FileData::Text {
                    text: format!("{big}追加一行\n"),
                    truncated: false,
                }));
                app.panel.find.stale = true;
                ctx.frame(&mut target, &mut app);
                assert!(!app.panel.find.scroll, "刷新不重新置跳转标记");
                assert!(node_bounds(&ctx, needle).is_some(), "刷新后远处命中仍在视口");

                // 同词切到另一文件：加载中不消耗定位，首次有效结果回到第一处。
                app.panel.open_tab("other.rs", Waker::new(|| {}));
                assert!(app.panel.find.scroll, "切换文件应重新定位第一处");
                ctx.frame(&mut target, &mut app);
                assert!(matches!(app.panel.file, Some(FileState::Loading)));
                assert!(app.panel.find.scroll, "加载中不消耗跳转标记");
                wait_until(|| {
                    app.panel.pump();
                    matches!(app.panel.file, Some(FileState::Ready(_)))
                });
                ctx.frame(&mut target, &mut app);
                assert_eq!(app.panel.find.active, 0, "同词切换后回到第一处");
                let hit = node_bounds(&ctx, "唯一命中标记 445").expect("B 首次有效结果应定位到第 445 行");
                assert!(hit.y0 >= 0. && hit.y1 <= 380., "B 命中应在预览视口内 {hit:?}");
                let values: Vec<String> = nodes(&ctx)
                    .iter()
                    .filter_map(|node| node.value().map(str::to_owned))
                    .collect();
                assert!(
                    !values.iter().any(|value| value.as_str() == needle),
                    "切走后不应残留旧文件行"
                );
            }
        }
        assert!(
            counts.iter().all(|count| *count < 140),
            "虚拟列表只建视口附近行，节点数应远少于 4000 行：{counts:?}"
        );
        assert!(
            counts[1].abs_diff(counts[0]) <= 8,
            "4000 行与 800 行节点数不应随行数线性增长：{counts:?}"
        );
    }
    struct FindApp {
        panel: Panel,
    }

    impl App for FindApp {
        /// 与 `workspace::files_panel` 同款外观：查找条在预览上方，预览自带滚动并受高度上限约束。
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let t = ui.theme();
            ui.column().w(842.).h_fill().p(10.).children(|ui| {
                ui.column()
                    .w_fill()
                    .gap(8.)
                    .p(10.)
                    .rounded(14.)
                    .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
                    .border(1, t.border.alpha(0.85))
                    .children(|ui| {
                        self.panel.find_ui(ui);
                        self.panel.preview(ui, 300.);
                    });
            });
        }
    }

    #[test]
    fn find_bar_shows_count_and_cycles_hits_in_both_themes() {
        let dir = TempDir::new();
        let mut code = String::from("fn main() {\n");
        for index in 1..=40 {
            code.push_str(&format!("    // 命中行 {index}\n"));
            if index == 20 {
                code.push_str("    let needle = 1;\n");
            }
        }
        code.push_str("}\n");
        dir.write("long.rs", code.as_bytes());
        let shots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase12");
        std::fs::create_dir_all(&shots).unwrap();

        for (name, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
            let mut panel = open_panel(&dir);
            open_file(&mut panel, "long.rs");
            panel.open_find();
            panel.find.query = "命中行 2".into();
            let total = panel.find_hits().len();
            assert!(total >= 2, "命中行数 {total}");
            assert_eq!(panel.find_hits()[0], 2, "首个命中按源码行号（第 3 行）");
            let mut ctx = Context::new(Theme { motion: 0., ..theme });
            let mut target = Offscreen::new(842., 700., 1.).unwrap();
            let mut app = FindApp { panel };
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            let text: Vec<String> = nodes(&ctx).iter().filter_map(|node| node.value().map(str::to_owned)).collect();
            assert!(
                text.iter().any(|value| *value == format!("1/{total}")),
                "{name}: 应显示首个命中与总数 {text:?}"
            );
            assert!(
                text.iter().any(|value| value.contains("命中行 2")),
                "{name}: 查找期间按源码行列出命中行 {text:?}"
            );
            save_png(&target, &shots.join(format!("files-find-{name}.png")));

            click_button(&mut ctx, &mut target, &mut app, "下一处");
            let text: Vec<String> = nodes(&ctx).iter().filter_map(|node| node.value().map(str::to_owned)).collect();
            assert!(
                text.iter().any(|value| *value == format!("2/{total}")),
                "{name}: 下一处应到 2/{total} {text:?}"
            );

            // Esc 只关查找条，预览回到渲染态。
            ctx.input.push_key(Key::Escape);
            ctx.frame(&mut target, &mut app);
            assert!(!app.panel.find_open(), "{name}: Esc 应关闭查找条");
        }
    }

    #[test]
    fn markdown_without_headings_shows_no_toc_button() {
        let dir = TempDir::new();
        dir.write("plain.md", "只有正文，没有标题。\n".as_bytes());
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "plain.md");
        assert!(panel.headings().is_empty());
        let mut ctx = Context::new(Theme::light());
        let mut target = Offscreen::new(842., 400., 1.).unwrap();
        let mut app = TocApp { panel };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let labels: Vec<String> = nodes(&ctx)
            .iter()
            .filter_map(|node| node.label().map(str::to_owned))
            .collect();
        assert!(!labels.iter().any(|label| label == "目录"), "无标题时不显示目录按钮：{labels:?}");
        assert!(!app.panel.toc_open());
    }

    #[test]
    fn search_project_finds_text_skips_binary_symlink_and_honors_limits() {
        let dir = TempDir::new();
        dir.write("src/a.rs", b"Needle one\nother\nneedle two\n");
        dir.write("src/bin.dat", b"needle\0binary");
        dir.write(".git/config", b"needle ignored");
        let outside = TempDir::new();
        outside.write("secret.txt", b"needle escaped");
        let link = PathBuf::from(dir.path()).join("escape");
        let _ = std::os::unix::fs::symlink(outside.path(), &link);
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        let all: Vec<(String, usize, String)> = outcome
            .hits
            .iter()
            .map(|hit| (hit.rel.clone(), hit.line, hit.text.clone()))
            .collect();
        assert_eq!(
            all,
            vec![
                ("src/a.rs".into(), 1, "Needle one".into()),
                ("src/a.rs".into(), 3, "needle two".into()),
            ],
            "只命中去源码文本，跳过二进制、隐藏目录与逃逸符号链接"
        );
        assert!(!outcome.truncated);
        let limited = search_project_with(
            dir.path(),
            "needle",
            &[],
            &cancel,
            SearchLimits { max_results: 1, ..SEARCH_LIMITS },
        )
        .unwrap();
        assert_eq!(limited.hits.len(), 1);
        assert!(limited.truncated, "超过结果数上限时标记不完整");
        let filtered = search_project_with(
            dir.path(),
            "needle",
            &["bin".into()],
            &cancel,
            SEARCH_LIMITS,
        )
        .unwrap();
        assert!(filtered.hits.is_empty(), "文件过滤只扫描匹配路径");
    }

    #[test]
    fn search_trims_lines_and_truncates_long_snippets_by_chars() {
        let dir = TempDir::new();
        let long = format!("needle {}", "汉".repeat(SEARCH_MAX_LINE_CHARS + 20));
        dir.write("a.txt", format!("  needle short \n{long}\n").as_bytes());
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        assert_eq!(outcome.hits.len(), 2);
        assert_eq!(outcome.hits[0].text, "needle short", "片段掐掉首尾空白");
        let expected: String = long
            .chars()
            .take(SEARCH_MAX_LINE_CHARS)
            .chain(std::iter::once('…'))
            .collect();
        assert_eq!(outcome.hits[1].text, expected, "按字符截断，不切坏多字节字符");
        assert_eq!(outcome.hits[1].text.chars().count(), SEARCH_MAX_LINE_CHARS + 1);
    }

    #[test]
    fn search_enforces_file_and_total_read_budgets_and_returns_leftovers() {
        let dir = TempDir::new();
        dir.write("a.txt", b"line\nline\nline\nline\nneedle late\n");
        let cancel = Arc::new(AtomicBool::new(false));
        // 命中在 27 字节之后：单文件预算 16 字节读不到，且标记不完整。
        let small_file = SearchLimits { file_bytes: 16, ..SEARCH_LIMITS };
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, small_file).unwrap();
        assert!(outcome.hits.is_empty(), "超出单文件预算的部分不参与匹配");
        assert!(outcome.truncated, "单文件被截断应标记不完整");
        assert_eq!(outcome.files_scanned, 1);

        // 总预算小于单文件上限时只读剩余预算：前 8 字节已含 needle，命中且标记截断。
        dir.write("b.txt", b"needle here and more text\n");
        let tight_total = SearchLimits { file_bytes: 128, total_bytes: 8, ..SEARCH_LIMITS };
        let outcome =
            search_project_with(dir.path(), "needle", &["b.txt".into()], &cancel, tight_total).unwrap();
        assert_eq!(outcome.hits.len(), 1, "总预算内的前缀仍能命中");
        assert!(outcome.truncated, "总读取量耗尽应标记不完整");
        assert_eq!(outcome.files_scanned, 1);

        // 预算够覆盖全部文件时不误报，且未用完的预留会归还给后续文件。
        dir.write("c.txt", b"needle\n");
        let enough = SearchLimits { file_bytes: 64, total_bytes: 100, ..SEARCH_LIMITS };
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, enough).unwrap();
        assert_eq!(outcome.hits.len(), 3, "三个文件都在总预算内读到命中");
        assert_eq!(outcome.files_scanned, 3);
        assert!(!outcome.truncated);
    }

    #[test]
    fn search_flags_truncation_only_when_extra_files_or_hits_are_skipped() {
        let dir = TempDir::new();
        dir.write("a.txt", b"needle\n");
        dir.write("b.txt", b"needle\n");
        fs::create_dir_all(PathBuf::from(dir.path()).join("empty")).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        // 文件数恰好等于上限、尾部还有空目录：不得误报截断。
        let exact_files = SearchLimits { max_files: 2, ..SEARCH_LIMITS };
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, exact_files).unwrap();
        assert_eq!(outcome.files_scanned, 2);
        assert!(!outcome.truncated, "没有跳过候选文件时不应标记不完整");

        // 再多一个候选文件才标记截断，且只扫描预算内的前两个文件。
        dir.write("c.txt", b"needle\n");
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, exact_files).unwrap();
        assert_eq!(outcome.files_scanned, 2);
        assert!(outcome.truncated, "出现第 max_files+1 个候选文件才标记不完整");
        let rels: Vec<&str> = outcome.hits.iter().map(|hit| hit.rel.as_str()).collect();
        assert_eq!(rels, ["a.txt", "b.txt"]);

        // 命中数恰好等于上限且没有多余命中：不标记截断。
        let exact_hits = SearchLimits { max_results: 1, ..SEARCH_LIMITS };
        let outcome =
            search_project_with(dir.path(), "needle", &["c.txt".into()], &cancel, exact_hits).unwrap();
        assert_eq!(outcome.hits.len(), 1);
        assert!(!outcome.truncated);
    }

    #[test]
    fn search_sorts_hits_by_relative_path_then_line_across_workers() {
        let dir = TempDir::new();
        dir.write("z.txt", b"needle z1\nneedle z2\n");
        dir.write("a/b.txt", b"needle b1\n");
        dir.write("a/a.txt", b"needle a1\nneedle a2\n");
        dir.write("m.txt", b"needle m1\n");
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        let pairs: Vec<(&str, usize)> = outcome
            .hits
            .iter()
            .map(|hit| (hit.rel.as_str(), hit.line))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("a/a.txt", 1),
                ("a/a.txt", 2),
                ("a/b.txt", 1),
                ("m.txt", 1),
                ("z.txt", 1),
                ("z.txt", 2),
            ],
            "命中按相对路径再按行号稳定排序，不随并行线程完成顺序变化"
        );
        assert_eq!(outcome.files_scanned, 4);
        assert!(!outcome.truncated);
    }

    #[test]
    fn search_stops_when_cancelled_and_rejects_missing_cwd() {
        let dir = TempDir::new();
        dir.write("a.txt", b"needle\n");
        let cancel = Arc::new(AtomicBool::new(true));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        assert!(outcome.hits.is_empty());
        assert_eq!(outcome.files_scanned, 0);
        assert!(!outcome.truncated);
        let missing = PathBuf::from(dir.path()).join("missing");
        let fresh = Arc::new(AtomicBool::new(false));
        assert!(search_project(missing.to_str().unwrap(), "needle", &[], &fresh).is_err());
    }

    #[test]
    fn search_skips_hidden_and_build_dirs_and_symlinked_files() {
        let dir = TempDir::new();
        dir.write("visible.txt", b"needle visible\n");
        dir.write(".hidden/secret.txt", b"needle hidden dir\n");
        dir.write("node_modules/pkg/index.js", b"needle dependency\n");
        dir.write("target/debug/out.txt", b"needle build\n");
        let outside = TempDir::new();
        outside.write("secret.txt", b"needle outside\n");
        let _ = std::os::unix::fs::symlink(outside.path.join("secret.txt"), PathBuf::from(dir.path()).join("link.txt"));
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        let rels: Vec<&str> = outcome.hits.iter().map(|hit| hit.rel.as_str()).collect();
        assert_eq!(
            rels,
            ["visible.txt"],
            "隐藏目录、构建目录与指向 cwd 外的文件符号链接都不参与搜索"
        );
        assert_eq!(outcome.files_scanned, 1);
    }

    #[test]
    fn search_keeps_prefix_hit_when_file_is_cut_by_budget() {
        let dir = TempDir::new();
        let content = format!("needle prefix\n{}", "汉".repeat(32));
        dir.write("cut.txt", content.as_bytes());
        let cancel = Arc::new(AtomicBool::new(false));
        // 预算在第二个汉字的 UTF-8 字节中间截断，前缀行仍须完整命中。
        let limits = SearchLimits { file_bytes: 18, ..SEARCH_LIMITS };
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, limits).unwrap();
        assert_eq!(outcome.hits.len(), 1, "截断前缀内的命中仍然保留");
        assert_eq!(outcome.hits[0].rel, "cut.txt");
        assert_eq!(outcome.hits[0].line, 1);
        assert_eq!(outcome.hits[0].text, "needle prefix");
        assert_eq!(outcome.files_scanned, 1);
        assert!(outcome.truncated, "文件超过单文件预算应标记不完整");
    }

    #[test]
    fn search_limits_total_scan_across_parallel_workers() {
        let dir = TempDir::new();
        for name in ["a", "b", "c", "d", "e", "f"] {
            let content = format!("needle\n{}", "x".repeat(120));
            dir.write(&format!("{name}.txt"), content.as_bytes());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        // 单文件预算 64、总预算 128：每个文件都会吃满预留，只够扫描两个文件。
        let limits = SearchLimits { file_bytes: 64, total_bytes: 128, ..SEARCH_LIMITS };
        let outcome = search_project_with(dir.path(), "needle", &[], &cancel, limits).unwrap();
        assert_eq!(outcome.files_scanned, 2, "总预算 128 按单文件 64 只够读两个文件");
        assert_eq!(outcome.hits.len(), 2, "只命中实际读到前缀的文件");
        assert!(outcome.hits.iter().all(|hit| hit.line == 1 && hit.text == "needle"));
        assert!(outcome.truncated, "还有文件因总预算耗尽未读应标记不完整");
    }

    #[test]
    fn search_decodes_lossy_utf8_and_strips_crlf_snippets() {
        let dir = TempDir::new();
        dir.write("mixed.txt", b"needle \xff\xfe raw\nplain\r\nneedle crlf\r\n");
        let cancel = Arc::new(AtomicBool::new(false));
        let outcome = search_project(dir.path(), "needle", &[], &cancel).unwrap();
        assert_eq!(outcome.hits.len(), 2, "非法 UTF-8 不 panic，CRLF 按行匹配");
        assert_eq!(outcome.hits[0].line, 1);
        assert!(outcome.hits[0].text.starts_with("needle "));
        assert!(!outcome.hits[0].text.contains('\r'));
        assert_eq!(outcome.hits[1].line, 3);
        assert_eq!(outcome.hits[1].text, "needle crlf", "片段去掉行尾回车");
    }

    #[test]
    fn panel_search_normalizes_query_and_ands_filters() {
        let dir = TempDir::new();
        dir.write("src/a.rs", b"let NEEDLE = 1;\n");
        dir.write("src/b.rs", b"needle b\n");
        dir.write("docs/a.md", b"needle docs\n");
        let mut panel = open_panel(&dir);
        panel.toggle_search();
        panel.search.query = "  NEEDLE  ".into();
        panel.search.filter = "SRC a.rs".into();
        panel.start_search(Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            panel.search.outcome.is_some()
        });
        let outcome = panel.search.outcome.as_ref().unwrap();
        assert_eq!(outcome.hits.len(), 1, "查询与过滤词都大小写不敏感，多词按 AND");
        assert_eq!(outcome.hits[0].rel, "src/a.rs");
        assert_eq!(outcome.hits[0].text, "let NEEDLE = 1;");
        assert_eq!(outcome.files_scanned, 1, "被过滤掉的文件不读取");

        // 空白查询清掉旧结果，不启动后台扫描。
        panel.search.query = "   ".into();
        panel.start_search(Waker::new(|| {}));
        assert!(panel.search.outcome.is_none(), "空白查询应清掉旧结果");
        assert!(!panel.search.running && panel.search.rx.is_none(), "空白查询不启动后台搜索");
    }

    #[test]
    fn panel_search_runs_off_thread_and_switch_discards_old_result() {
        let dir = TempDir::new();
        dir.write("guide.md", b"alpha needle beta\n");
        let mut panel = open_panel(&dir);
        panel.toggle_search();
        panel.search.query = "needle".into();
        panel.start_search(Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            panel.search.outcome.is_some()
        });
        let hits = &panel.search.outcome.as_ref().unwrap().hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel, "guide.md");
        panel.open_tab("guide.md", Waker::new(|| {}));
        panel.on_switch();
        assert!(!panel.search_open(), "切会话丢弃旧搜索结果并关闭搜索");
        assert!(panel.tabs().is_empty(), "切会话清空旧文件标签");
        assert!(panel.selected().is_none());
    }

    #[test]
    fn tabs_support_multi_open_neighbor_close_reorder_and_close_all() {
        let dir = TempDir::new();
        dir.write("a.md", b"# A\n");
        dir.write("b.md", b"# B\n");
        dir.write("c.md", b"# C\n");
        let mut panel = open_panel(&dir);
        open_file(&mut panel, "a.md");
        open_file(&mut panel, "b.md");
        open_file(&mut panel, "c.md");
        assert_eq!(panel.tabs(), ["a.md", "b.md", "c.md"]);
        panel.select_tab("a.md", Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            matches!(panel.file, Some(FileState::Ready(_)))
        });
        assert_eq!(panel.selected(), Some("a.md"));
        assert_eq!(file_text(&panel), "# A\n");
        panel.close_tab("a.md", Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            matches!(panel.file, Some(FileState::Ready(_)))
        });
        assert_eq!(panel.tabs(), ["b.md", "c.md"]);
        assert_eq!(panel.selected(), Some("b.md"), "关闭当前标签后切到相邻标签");
        panel.move_tab(0, 1);
        assert_eq!(panel.tabs(), ["c.md", "b.md"]);
        panel.close_all_tabs();
        assert!(panel.tabs().is_empty());
        assert!(panel.selected().is_none());
        assert!(panel.file.is_none());
    }

    #[test]
    fn palette_files_ranks_recent_and_skips_symlinks() {
        let dir = TempDir::new();
        dir.write("a.md", b"a");
        dir.write("b.md", b"b");
        dir.write("src/main.rs", b"fn main() {}");
        let outside = TempDir::new();
        outside.write("secret.rs", b"fn secret() {}");
        let _ = std::os::unix::fs::symlink(outside.path(), PathBuf::from(dir.path()).join("link"));
        let cancel = Arc::new(AtomicBool::new(false));
        let hits = find_palette_files(dir.path(), ".md", &["b.md".into()], &cancel);
        assert_eq!(hits, ["b.md", "a.md"], "最近打开排前，再接路径相近的");
        let rs = find_palette_files(dir.path(), "main", &[], &cancel);
        assert_eq!(rs, ["src/main.rs"]);
        let escaped = find_palette_files(dir.path(), "secret", &[], &cancel);
        assert!(escaped.is_empty(), "符号链接指向 cwd 外时不出现在命令面板");
        let mut panel = Panel::default();
        let (empty, loading) = panel.palette_files(dir.path(), "  ", Waker::new(|| {}));
        assert!(empty.is_empty() && !loading, "空查询不扫描磁盘");
        let (first, loading) = panel.palette_files(dir.path(), "rs", Waker::new(|| {}));
        assert!(first.is_empty() && loading);
        wait_until(|| panel.palette_pump().is_some());
        panel.palette.cancel();
    }

    struct SearchApp {
        panel: Panel,
    }
    impl App for SearchApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.panel.poll_export(ui);
            ui.column().w(600).h_fill().p(8).children(|ui| self.panel.search_ui(ui, 200.));
        }
    }

    fn click_export(ctx: &mut Context, target: &mut Offscreen, app: &mut SearchApp) -> (cpui::Id, FileDialog) {
        let id = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.role() == Role::Button && node.label() == Some("导出结果")).then_some(id)
            })
            .expect("缺少导出结果按钮");
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        }));
        ctx.frame(target, app).file_dialog.expect("点击导出应打开保存对话框")
    }

    fn search_with_outcome(panel: &mut Panel, query: &str) {
        panel.search.query = query.into();
        panel.start_search(Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            panel.search.outcome.is_some()
        });
    }

    #[test]
    fn export_text_matches_copy_and_marks_truncated_results() {
        let hits = vec![SearchHit { rel: "src/a.rs".into(), line: 2, text: "needle".into() }];
        let complete = SearchOutcome { hits: hits.clone(), files_scanned: 1, truncated: false };
        assert_eq!(export_text(&complete), format_hits(&hits), "未截断时与复制一致");
        let partial = SearchOutcome { truncated: true, ..complete };
        let text = export_text(&partial);
        assert_eq!(text.lines().count(), 3, "提示单独占一行");
        assert!(text.lines().last().unwrap().contains("结果不完整"), "{text}");
    }

    #[test]
    fn write_export_file_requires_absolute_txt_and_never_clobbers() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.path()).join("out.txt");
        assert!(write_export_file(Path::new("out.txt"), "x").is_err());
        assert!(write_export_file(&PathBuf::from(dir.path()).join("out.md"), "x").is_err());
        write_export_file(&path, "line").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "line");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            let link = PathBuf::from(dir.path()).join("link.txt");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(write_export_file(&link, "x").is_err(), "符号链接不得覆盖");
        }
        let error = write_export_file(&path, "覆盖").unwrap_err();
        assert!(error.contains("未覆盖") && error.contains("请换个文件名"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "line");
        let missing = PathBuf::from(dir.path()).join("missing/out.txt");
        let error = write_export_file(&missing, "x").unwrap_err();
        assert!(error.contains("导出失败") && !error.contains(".tmp"), "{error}");
    }

    #[test]
    fn search_ui_export_writes_chosen_txt_and_clears_pending_on_new_search() {
        let dir = TempDir::new();
        dir.write("a.txt", b"needle alpha\n");
        let output = TempDir::new();
        let target = PathBuf::from(output.path()).join("result.txt");
        let mut panel = open_panel(&dir);
        panel.toggle_search();
        search_with_outcome(&mut panel, "needle");
        let mut ctx = Context::new(Theme::light());
        let mut target_ui = Offscreen::new(620., 400., 1.).unwrap();
        let mut app = SearchApp { panel };
        ctx.frame(&mut target_ui, &mut app);
        ctx.frame(&mut target_ui, &mut app);
        assert!(node_bounds(&ctx, "导出结果").is_some(), "缺少导出结果按钮");
        assert!(node_bounds(&ctx, "复制结果").is_some(), "保留复制结果");
        let (dialog_id, dialog) = click_export(&mut ctx, &mut target_ui, &mut app);
        assert_eq!(dialog.file_name.as_deref(), Some(EXPORT_FILE_NAME));
        ctx.input.file_dialog = Some((dialog_id, vec![target.clone()]));
        ctx.frame(&mut target_ui, &mut app);
        wait_until(|| {
            ctx.frame(&mut target_ui, &mut app);
            app.panel.export_rx.is_none() && target.exists()
        });
        ctx.frame(&mut target_ui, &mut app);
        assert_eq!(fs::read_to_string(&target).unwrap(), "a.txt:1: needle alpha");
        assert!(node_bounds(&ctx, "已导出搜索结果").is_some(), "应提示已导出");

        let late = PathBuf::from(output.path()).join("late.txt");
        let (dialog_id, _) = click_export(&mut ctx, &mut target_ui, &mut app);
        search_with_outcome(&mut app.panel, "alpha");
        assert!(app.panel.search.export_pending.is_none(), "重新搜索清掉 pending");
        ctx.input.file_dialog = Some((dialog_id, vec![late.clone()]));
        ctx.frame(&mut target_ui, &mut app);
        ctx.frame(&mut target_ui, &mut app);
        assert!(!late.exists(), "重新搜索后的迟到响应不得导出");

        let (dialog_id, _) = click_export(&mut ctx, &mut target_ui, &mut app);
        ctx.input.file_dialog = Some((dialog_id, vec![target.clone()]));
        ctx.frame(&mut target_ui, &mut app);
        app.panel.on_switch();
        wait_until(|| {
            ctx.frame(&mut target_ui, &mut app);
            app.panel.export_rx.is_none()
        });
        assert!(
            node_bounds(&ctx, "导出失败：文件已存在，未覆盖，请换个文件名").is_some(),
            "切会话关闭搜索后仍提示导出失败"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "a.txt:1: needle alpha");
    }

    #[test]
    fn search_ui_shows_hits_and_click_opens_tab() {
        let dir = TempDir::new();
        dir.write("guide.md", b"alpha needle beta\n");
        let mut panel = open_panel(&dir);
        panel.toggle_search();
        panel.search.query = "needle".into();
        panel.start_search(Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            panel.search.outcome.is_some()
        });
        let mut ctx = Context::new(Theme::light());
        let mut target = Offscreen::new(620., 400., 1.).unwrap();
        let mut app = SearchApp { panel };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let text = nodes(&ctx)
            .iter()
            .filter_map(|n| n.value().or_else(|| n.label()).map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("命中 1 处 · 1 个文件"), "{text}");
        assert!(text.contains("alpha needle beta"), "{text}");
        let rect = nodes(&ctx)
            .iter()
            .find(|n| n.value() == Some("alpha needle beta"))
            .and_then(|n| n.bounds())
            .expect("搜索结果行可点击");
        ctx.input.pointer = Some(((rect.x0 + 8.0) as f32, ((rect.y0 + rect.y1) / 2.0) as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(!app.panel.search_open(), "点结果后关闭搜索");
        assert_eq!(app.panel.tabs(), ["guide.md"], "点结果打开对应文件标签");
    }

    #[test]
    fn search_ui_escape_closes_results_without_opening_tab() {
        let dir = TempDir::new();
        dir.write("guide.md", b"alpha needle beta\n");
        let mut panel = open_panel(&dir);
        panel.toggle_search();
        panel.search.query = "needle".into();
        panel.start_search(Waker::new(|| {}));
        wait_until(|| {
            panel.pump();
            panel.search.outcome.is_some()
        });
        let mut ctx = Context::new(Theme::light());
        let mut target = Offscreen::new(620., 400., 1.).unwrap();
        let mut app = SearchApp { panel };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(!app.panel.search_open(), "Esc 关闭搜索结果面板");
        assert!(app.panel.tabs().is_empty(), "Esc 不打开任何文件");
    }
}
