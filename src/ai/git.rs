//! AI 页只读 Git 仓库面板：状态和差异都在后台线程读取，不写仓库、不常驻轮询。

use super::Change;
use cpui::Waker;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

pub(super) const MAX_FILE_DIFF: usize = 64 * 1024;
pub(super) const MAX_TOTAL_DIFF: usize = 256 * 1024;
pub(super) const MAX_GH_OUTPUT: usize = 64 * 1024;
const GH_TIMEOUT: Duration = Duration::from_secs(10);
/// 历史页只读 git log：默认 80 条、最多 4 条泳道，输出和字段都有上限。
pub(super) const MAX_HISTORY_COMMITS: usize = 80;
pub(super) const HISTORY_MAX_LANES: usize = 4;
pub(super) const HISTORY_LANE_SPACING: f32 = 14.;
pub(super) const HISTORY_ROW_HEIGHT: f32 = 26.;
pub(super) const HISTORY_DOT_RADIUS: f32 = 4.4;
const MAX_HISTORY_OUTPUT: usize = 256 * 1024;
const MAX_HISTORY_FIELD_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Group {
    Staged,
    Unstaged,
    Untracked,
}

impl Group {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Staged => "已暂存",
            Self::Unstaged => "未暂存",
            Self::Untracked => "未跟踪",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct File {
    pub status: char,
    pub path: String,
    pub old_path: Option<String>,
}

impl File {
    pub(super) fn display_path(&self) -> String {
        self.old_path
            .as_ref()
            .map_or_else(|| self.path.clone(), |old| format!("{old} → {}", self.path))
    }

    pub(super) fn key(&self, group: Group) -> FileKey {
        FileKey { group, path: self.path.clone() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct FileKey {
    pub group: Group,
    pub path: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RepoStatus {
    pub branch: String,
    pub upstream: Option<(u32, u32)>,
    pub staged: Vec<File>,
    pub unstaged: Vec<File>,
    pub untracked: Vec<File>,
}

impl RepoStatus {
    pub(super) fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

pub(super) enum StatusState {
    Loading,
    Ready(RepoStatus),
    Error(String),
}

pub(super) enum DiffState {
    Ready(Vec<Change>),
    Error(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CheckCounts {
    pub pass: usize,
    pub fail: usize,
    pub pending: usize,
    pub skip: usize,
}

impl CheckCounts {
    pub(super) fn total(&self) -> usize {
        self.pass + self.fail + self.pending + self.skip
    }

    pub(super) fn summary(&self) -> String {
        format!(
            "通过 {} · 失败 {} · 进行中 {} · 跳过 {}",
            self.pass, self.fail, self.pending, self.skip
        )
    }

    pub(super) fn badge(&self) -> String {
        if self.total() == 0 {
            return "无检查".into();
        }
        if self.fail > 0 {
            return format!("{} 项失败", self.fail);
        }
        if self.pending > 0 {
            return "检查中".into();
        }
        if self.pass > 0 {
            return "检查通过".into();
        }
        "已跳过".into()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
    #[default]
    None,
}

impl ReviewDecision {
    fn from_raw(raw: Option<&str>) -> Self {
        match raw.unwrap_or("").trim().to_ascii_uppercase().as_str() {
            "APPROVED" => Self::Approved,
            "CHANGES_REQUESTED" => Self::ChangesRequested,
            "REVIEW_REQUIRED" => Self::ReviewRequired,
            _ => Self::None,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Approved => "已批准",
            Self::ChangesRequested => "需要修改",
            Self::ReviewRequired => "等待评审",
            Self::None => "无要求",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PullRequest {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub url: String,
    pub base: String,
    pub head: String,
    pub review: ReviewDecision,
    pub checks: CheckCounts,
}

impl PullRequest {
    pub(super) fn state_label(&self) -> &'static str {
        match self.state.trim().to_ascii_uppercase().as_str() {
            "MERGED" => "已合并",
            "CLOSED" => "已关闭",
            _ if self.draft => "草稿",
            _ => "待合并",
        }
    }

    pub(super) fn heading(&self) -> String {
        let title = self.title.trim();
        if title.is_empty() {
            format!("#{} 未命名 PR", self.number)
        } else {
            format!("#{} {title}", self.number)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PrState {
    Loading,
    Ready(PullRequest),
    None,
    Unavailable(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GitTab {
    #[default]
    Changes,
    History,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub time: String,
    pub subject: String,
    pub parents: Vec<String>,
}

/// 提交行在图上需要的信息：所在泳道、与上下的连线、合并到其它泳道与旁路贯穿泳道。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HistoryRow {
    pub commit: Commit,
    pub lane: usize,
    pub incoming: bool,
    pub continues: bool,
    pub merges: Vec<usize>,
    pub side: [bool; HISTORY_MAX_LANES],
    pub head: bool,
    pub merge: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HistoryGraph {
    pub rows: Vec<HistoryRow>,
    pub truncated: bool,
}

pub(super) enum HistoryState {
    Loading,
    Ready(HistoryGraph),
    Error(String),
}

struct DiffOutput {
    changes: Vec<Change>,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    cwd: String,
    status: Option<StatusState>,
    status_rx: Option<Receiver<Result<RepoStatus, String>>>,
    expanded: HashSet<FileKey>,
    diffs: HashMap<FileKey, DiffState>,
    // 每个进行中的 diff 先预留字节额度，避免并发展开时突破总上限。
    diff_rx: HashMap<FileKey, (usize, Receiver<Result<DiffOutput, String>>)>,
    diff_used: usize,
    diff_pending: usize,
    reload: bool,
    pr: Option<PrState>,
    pr_rx: Option<Receiver<PrState>>,
    tab: GitTab,
    history: Option<HistoryState>,
    history_rx: Option<Receiver<HistoryState>>,
    // 逐块步进只记当前文件的当前块；换文件、收起或刷新都会回到第 1 块。
    hunk: Option<(FileKey, usize)>,
    hunk_scroll: bool,
    // 跨文件步进只记按界面顺序的候选下标与方向；差异未就绪时保留到下一次 pump。
    pending_step: Option<(usize, bool)>,
    #[cfg(test)]
    injected: Option<Injected>,
    #[cfg(test)]
    injected_error: Option<(String, String)>,
    #[cfg(test)]
    injected_pr: Option<(String, PrState)>,
    #[cfg(test)]
    injected_history: Option<(String, HistoryGraph)>,
    #[cfg(test)]
    gh_dirs: Option<Vec<PathBuf>>,
    #[cfg(test)]
    gh_timeout: Option<Duration>,
}

#[cfg(test)]
struct Injected {
    cwd: String,
    status: RepoStatus,
    diffs: HashMap<FileKey, Vec<Change>>,
}

/// 纯截断占位只可能单独一个块，不算可步进块。
pub(super) fn pure_placeholder(changes: &[Change]) -> bool {
    matches!(changes, [only] if only.truncated && only.before.is_empty() && only.after.is_empty())
}

impl Panel {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub(super) fn inject_for_test(
        &mut self,
        cwd: &str,
        status: RepoStatus,
        diffs: Vec<(FileKey, Vec<Change>)>,
    ) {
        self.injected = Some(Injected {
            cwd: cwd.to_owned(),
            status,
            diffs: diffs.into_iter().collect(),
        });
    }

    #[cfg(test)]
    pub(super) fn inject_error_for_test(&mut self, cwd: &str, error: &str) {
        self.injected_error = Some((cwd.to_owned(), error.to_owned()));
    }

    #[cfg(test)]
    pub(super) fn inject_pr_for_test(&mut self, cwd: &str, pr: PrState) {
        self.injected_pr = Some((cwd.to_owned(), pr));
    }

    #[cfg(test)]
    pub(super) fn inject_history_for_test(&mut self, cwd: &str, graph: HistoryGraph) {
        self.injected_history = Some((cwd.to_owned(), graph));
    }

    #[cfg(test)]
    pub(super) fn use_gh_for_test(&mut self, dirs: Vec<PathBuf>, timeout: Duration) {
        self.gh_dirs = Some(dirs);
        self.gh_timeout = Some(timeout);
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
        self.start_status(waker.clone());
        self.start_pr(waker.clone());
        if self.tab == GitTab::History {
            self.start_history(waker);
        }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.cwd.clear();
        self.tab = GitTab::Changes;
        self.clear_state();
    }

    /// 切换会话时保留面板开关，但丢弃旧仓库结果，下一帧重新读取。
    pub(super) fn on_switch(&mut self) {
        if self.open {
            self.clear_state();
            self.reload = true;
        }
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
            self.reload = true;
        }
        let reload = self.reload;
        let need_status = reload || (self.status.is_none() && self.status_rx.is_none());
        let need_pr = reload || (self.pr.is_none() && self.pr_rx.is_none());
        let need_history = self.tab == GitTab::History
            && (reload || (self.history.is_none() && self.history_rx.is_none()));
        if need_status || need_pr || need_history {
            self.reload = false;
            if need_status {
                self.start_status(waker.clone());
            }
            if need_pr {
                self.start_pr(waker.clone());
            }
            if need_history {
                self.start_history(waker);
            }
        }
    }

    pub(super) fn refresh(&mut self, waker: Waker) {
        if !self.open {
            return;
        }
        self.expanded.clear();
        self.diffs.clear();
        self.diff_rx.clear();
        self.diff_used = 0;
        self.diff_pending = 0;
        self.status = None;
        self.status_rx = None;
        self.pr = None;
        self.pr_rx = None;
        self.history = None;
        self.history_rx = None;
        self.hunk = None;
        self.hunk_scroll = false;
        self.pending_step = None;
        self.start_status(waker.clone());
        self.start_pr(waker.clone());
        if self.tab == GitTab::History {
            self.start_history(waker);
        }
    }

    fn clear_state(&mut self) {
        self.status = None;
        self.status_rx = None;
        self.pr = None;
        self.pr_rx = None;
        self.history = None;
        self.history_rx = None;
        self.expanded.clear();
        self.diffs.clear();
        self.diff_rx.clear();
        self.diff_used = 0;
        self.diff_pending = 0;
        self.reload = false;
        self.hunk = None;
        self.hunk_scroll = false;
        self.pending_step = None;
    }

    fn start_status(&mut self, waker: Waker) {
        #[cfg(test)]
        if let Some((cwd, error)) = &self.injected_error
            && cwd == &self.cwd
        {
            self.status = Some(StatusState::Error(error.clone()));
            self.status_rx = None;
            return;
        }
        #[cfg(test)]
        if let Some(injected) = &self.injected
            && injected.cwd == self.cwd
        {
            self.status = Some(StatusState::Ready(injected.status.clone()));
            self.status_rx = None;
            return;
        }
        let cwd = self.cwd.clone();
        let (tx, rx) = mpsc::channel();
        self.status = Some(StatusState::Loading);
        self.status_rx = Some(rx);
        thread::spawn(move || {
            let result = read_status(&cwd);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    fn start_pr(&mut self, waker: Waker) {
        #[cfg(test)]
        {
            if let Some((cwd, pr)) = &self.injected_pr
                && cwd == &self.cwd
            {
                self.pr = Some(pr.clone());
                self.pr_rx = None;
                return;
            }
            if self.injected.as_ref().is_some_and(|injected| injected.cwd == self.cwd)
                || self.injected_error.as_ref().is_some_and(|(cwd, _)| cwd == &self.cwd)
            {
                self.pr = Some(PrState::None);
                self.pr_rx = None;
                return;
            }
        }
        let cwd = self.cwd.clone();
        #[cfg(test)]
        let (dirs, timeout) = (
            self.gh_dirs.clone().unwrap_or_else(gh_search_dirs),
            self.gh_timeout.unwrap_or(GH_TIMEOUT),
        );
        #[cfg(not(test))]
        let (dirs, timeout) = (gh_search_dirs(), GH_TIMEOUT);
        let (tx, rx) = mpsc::channel();
        self.pr = Some(PrState::Loading);
        self.pr_rx = Some(rx);
        thread::spawn(move || {
            let state = read_pr_with(&cwd, &dirs, timeout);
            let _ = tx.send(state);
            waker.wake();
        });
    }

    pub(super) fn status(&self) -> Option<&StatusState> {
        self.status.as_ref()
    }

    pub(super) fn tab(&self) -> GitTab {
        self.tab
    }

    /// 切到「历史」页时才在后台读取一次 git log；同一页重复点击不重复起进程。
    pub(super) fn set_tab(&mut self, tab: GitTab, waker: Waker) {
        if self.tab != tab {
            self.pending_step = None;
        }
        self.tab = tab;
        if tab == GitTab::History && self.history.is_none() && self.history_rx.is_none() {
            self.start_history(waker);
        }
    }

    pub(super) fn history(&self) -> Option<&HistoryState> {
        self.history.as_ref()
    }

    fn start_history(&mut self, waker: Waker) {
        #[cfg(test)]
        if let Some((cwd, graph)) = &self.injected_history
            && cwd == &self.cwd
        {
            self.history = Some(HistoryState::Ready(graph.clone()));
            self.history_rx = None;
            return;
        }
        let cwd = self.cwd.clone();
        let (tx, rx) = mpsc::channel();
        self.history = Some(HistoryState::Loading);
        self.history_rx = Some(rx);
        thread::spawn(move || {
            let state = match read_history(&cwd) {
                Ok(graph) => HistoryState::Ready(graph),
                Err(error) => HistoryState::Error(error),
            };
            let _ = tx.send(state);
            waker.wake();
        });
    }

    pub(super) fn pr(&self) -> Option<&PrState> {
        self.pr.as_ref()
    }

    pub(super) fn is_expanded(&self, key: &FileKey) -> bool {
        self.expanded.contains(key)
    }

    pub(super) fn diff(&self, key: &FileKey) -> Option<&DiffState> {
        self.diffs.get(key)
    }

    /// 当前文件的块序号（从 0 起）；换到别的文件时从头算。
    pub(super) fn hunk_index(&self, key: &FileKey) -> usize {
        match &self.hunk {
            Some((owner, index)) if owner == key => *index,
            _ => 0,
        }
    }

    /// 切到某文件的第 `index` 块，按块数夹紧；差异还没读到（块数为 0）时不动作。
    pub(super) fn set_hunk(&mut self, key: FileKey, index: usize, count: usize) -> bool {
        self.pending_step = None;
        if count == 0 {
            return false;
        }
        let index = index.min(count - 1);
        if self.hunk.as_ref().is_some_and(|(owner, at)| owner == &key && *at == index) {
            return false;
        }
        self.hunk = Some((key, index));
        self.hunk_scroll = true;
        true
    }

    /// 上一块 / 下一块：到头后停在首块或末块，不绕回另一头，也不重复滚动。
    pub(super) fn step_hunk(&mut self, key: FileKey, forward: bool, count: usize) -> bool {
        self.pending_step = None;
        if count == 0 {
            return false;
        }
        let current = self.hunk_index(&key).min(count - 1);
        let target = if forward { current.saturating_add(1) } else { current.saturating_sub(1) };
        // 向前夹紧到末块，避免 set_hunk 对非当前文件把同一块当成移动。
        let target = target.min(count - 1);
        if target == current {
            return false;
        }
        self.set_hunk(key, target, count)
    }

    /// 步进后要滚到当前块；渲染时消费一次，避免每帧抢滚动。
    pub(super) fn take_hunk_scroll(&mut self) -> bool {
        std::mem::take(&mut self.hunk_scroll)
    }

    /// 键盘当前步进所在的文件（最近展开或步进到的文件）。
    pub(super) fn active_file(&self) -> Option<&FileKey> {
        self.hunk.as_ref().map(|(key, _)| key)
    }

    /// 上一块 / 下一块：先沿用 step_hunk 在当前文件内步进，越界后按界面顺序
    /// （已暂存→未暂存，不含未跟踪）按需逐个查找，一次只加载一个差异。
    pub(super) fn navigate_hunk(&mut self, key: FileKey, forward: bool, waker: Waker) {
        self.pending_step = None;
        if !self.open || self.tab != GitTab::Changes {
            return;
        }
        let count = match self.diffs.get(&key) {
            Some(DiffState::Ready(changes)) if !changes.is_empty() && !pure_placeholder(changes) => {
                changes.len()
            }
            _ => 0,
        };
        if self.step_hunk(key.clone(), forward, count) {
            return;
        }
        let index = {
            let Some(StatusState::Ready(status)) = &self.status else { return; };
            let mut entries = status
                .staged
                .iter()
                .map(|file| (Group::Staged, file))
                .chain(status.unstaged.iter().map(|file| (Group::Unstaged, file)));
            entries.position(|(group, file)| group == key.group && file.path == key.path)
        };
        let Some(index) = index else { return; };
        let next = index.checked_add_signed(if forward { 1 } else { -1 });
        self.pending_step = next.map(|next| (next, forward));
        self.drive_step(&waker);
    }

    /// 按界面顺序取单个候选，不复制整个文件列表。
    fn candidate_at(&self, index: usize) -> Option<(Group, File)> {
        let Some(StatusState::Ready(status)) = &self.status else { return None; };
        if index < status.staged.len() {
            status.staged.get(index).cloned().map(|file| (Group::Staged, file))
        } else {
            status
                .unstaged
                .get(index - status.staged.len())
                .cloned()
                .map(|file| (Group::Unstaged, file))
        }
    }

    /// 按候选下标逐个查找：空文本跳过，读取错误或占位展开提示并停止；
    /// 异步未就绪时保留 pending，由下一次 pump 回收后继续。
    fn drive_step(&mut self, waker: &Waker) {
        while let Some((index, forward)) = self.pending_step.take() {
            let Some((group, file)) = self.candidate_at(index) else { return; };
            let key = file.key(group);
            self.expanded.insert(key.clone());
            self.start_file_diff(group, &file, waker);
            match self.diffs.get(&key) {
                Some(DiffState::Ready(changes)) if changes.is_empty() => {
                    self.pending_step = index
                        .checked_add_signed(if forward { 1 } else { -1 })
                        .map(|next| (next, forward));
                }
                Some(DiffState::Ready(changes)) if pure_placeholder(changes) => return,
                Some(DiffState::Error(_)) => return,
                Some(DiffState::Ready(changes)) => {
                    self.hunk = Some((key, if forward { 0 } else { changes.len() - 1 }));
                    self.hunk_scroll = true;
                    return;
                }
                None => {
                    self.pending_step = Some((index, forward));
                    return;
                }
            }
        }
    }

    pub(super) fn toggle_file(&mut self, group: Group, file: &File, waker: Waker) {
        // 手动展开或收起都取消未完成的跨文件步进，避免迟到的结果抢回定位。
        self.pending_step = None;
        let key = file.key(group);
        if self.expanded.remove(&key) {
            if self.hunk.as_ref().is_some_and(|(owner, _)| owner == &key) {
                self.hunk = None;
                self.hunk_scroll = false;
            }
            return;
        }
        self.expanded.insert(key.clone());
        if group == Group::Untracked {
            return;
        }
        // 展开即选为当前文件并回到首块；其他已展开文件保留。
        self.hunk = Some((key, 0));
        self.start_file_diff(group, file, &waker);
    }

    fn start_file_diff(&mut self, group: Group, file: &File, waker: &Waker) {
        let key = file.key(group);
        if group == Group::Untracked || self.diffs.contains_key(&key) || self.diff_rx.contains_key(&key) {
            return;
        }
        #[cfg(test)]
        {
            let injected = self
                .injected
                .as_mut()
                .filter(|i| i.cwd == self.cwd)
                .map(|i| i.diffs.remove(&key));
            if let Some(changes) = injected {
                self.diffs.insert(key, DiffState::Ready(changes.unwrap_or_default()));
                return;
            }
        }
        let remaining = MAX_TOTAL_DIFF.saturating_sub(self.diff_used + self.diff_pending);
        let limit = MAX_FILE_DIFF.min(remaining);
        if limit == 0 {
            self.diffs.insert(
                key,
                DiffState::Ready(vec![Change {
                    path: file.path.clone(),
                    start: 1,
                    before: String::new(),
                    after: String::new(),
                    truncated: true,
                }]),
            );
            return;
        }
        let cwd = self.cwd.clone();
        let path = file.path.clone();
        let old = file.old_path.clone();
        let (tx, rx) = mpsc::channel();
        self.diff_rx.insert(key, (limit, rx));
        self.diff_pending += limit;
        let waker = waker.clone();
        thread::spawn(move || {
            let result = read_file_diff(&cwd, group, &path, old.as_deref(), limit);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    /// 每帧把已完成的线程结果收回面板；未完成的继续等待，不阻塞界面。
    pub(super) fn pump(&mut self, waker: Waker) {
        if !self.open {
            return;
        }
        let status_result = match &self.status_rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("读取 Git 状态的后台任务中断".into())),
            },
            None => None,
        };
        if let Some(result) = status_result {
            self.status_rx = None;
            self.status = Some(match result {
                Ok(status) => StatusState::Ready(status),
                Err(error) => StatusState::Error(error),
            });
        }
        let pr_result = match &self.pr_rx {
            Some(rx) => match rx.try_recv() {
                Ok(state) => Some(state),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(PrState::Unavailable("无法读取 PR 状态：后台任务中断".into()))
                }
            },
            None => None,
        };
        if let Some(state) = pr_result {
            self.pr_rx = None;
            self.pr = Some(state);
        }
        let history_result = match &self.history_rx {
            Some(rx) => match rx.try_recv() {
                Ok(state) => Some(state),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(HistoryState::Error("读取提交历史的后台任务中断".into()))
                }
            },
            None => None,
        };
        if let Some(state) = history_result {
            self.history_rx = None;
            self.history = Some(state);
        }
        let keys: Vec<FileKey> = self.diff_rx.keys().cloned().collect();
        let mut settled = false;
        for key in keys {
            let received = match self.diff_rx.get(&key) {
                Some((_, rx)) => match rx.try_recv() {
                    Ok(result) => Some(result),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => {
                        Some(Err("读取 Git 差异的后台任务中断".into()))
                    }
                },
                None => None,
            };
            let Some(result) = received else { continue };
            settled = true;
            let Some((reserved, _)) = self.diff_rx.remove(&key) else { continue };
            self.diff_pending = self.diff_pending.saturating_sub(reserved);
            match result {
                Ok(output) => {
                    self.diff_used = self.diff_used.saturating_add(output.bytes);
                    self.diffs.insert(key, DiffState::Ready(output.changes));
                }
                Err(error) => {
                    self.diffs.insert(key, DiffState::Error(error));
                }
            }
        }
        if settled && self.pending_step.is_some() {
            self.drive_step(&waker);
        }
    }
}

// 只允许只读子命令；写操作不在可用命令面内。
fn git(cwd: &str) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .arg("-c")
        .arg("core.pager=cat");
    cmd
}

fn ensure_dir(cwd: &str) -> Result<(), String> {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return Err("目录不存在".into());
    }
    Ok(())
}

fn spawn_error(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "未找到 git".into()
    } else {
        format!("无法启动 git：{error}")
    }
}

fn command_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lower = text.to_lowercase();
    if lower.contains("not a git repository") {
        "不在 Git 仓库内".into()
    } else if lower.contains("cannot change to") {
        "目录不存在".into()
    } else {
        let line = text.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            "读取 Git 状态失败".into()
        } else {
            format!("读取 Git 状态失败：{line}")
        }
    }
}

fn run_git(cwd: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = git(cwd)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| spawn_error(&error))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(command_error(&output.stderr))
    }
}

/// 带输出上限的只读 git 调用；超限后继续排空管道但不再缓存。
fn run_git_limited(cwd: &str, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
    let mut cmd = git(cwd);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|error| spawn_error(&error))?;
    let stdout = child.stdout.take().ok_or_else(|| "无法读取 Git 输出".to_owned())?;
    let (data, _) = read_limited(stdout, limit);
    let stderr = match child.stderr.take() {
        Some(pipe) => read_limited(pipe, 4096).0,
        None => Vec::new(),
    };
    let status = child.wait().map_err(|error| format!("等待 git 失败：{error}"))?;
    if status.success() {
        Ok(data)
    } else {
        Err(command_error(&stderr))
    }
}

fn read_status(cwd: &str) -> Result<RepoStatus, String> {
    ensure_dir(cwd)?;
    let status_bytes = run_git(cwd, &["status", "--porcelain=v1", "-z"])?;
    let (staged, unstaged, untracked) = parse_status(&status_bytes);
    let branch = read_branch(cwd);
    let upstream = read_upstream(cwd);
    Ok(RepoStatus { branch, upstream, staged, unstaged, untracked })
}

fn read_branch(cwd: &str) -> String {
    let branch = run_git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
        .ok()
        .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
        .unwrap_or_default();
    if branch == "HEAD" || branch.is_empty() {
        return run_git(cwd, &["rev-parse", "--short", "HEAD"])
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
            .filter(|short| !short.is_empty())
            .unwrap_or_else(|| "HEAD".into());
    }
    branch
}

fn read_upstream(cwd: &str) -> Option<(u32, u32)> {
    let out = run_git(cwd, &["rev-list", "--left-right", "--count", "HEAD...@{u}"]).ok()?;
    let text = String::from_utf8_lossy(&out);
    let mut parts = text.split_whitespace();
    let ahead = parts.next()?.parse().ok()?;
    let behind = parts.next()?.parse().ok()?;
    Some((ahead, behind))
}

fn gh_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    let mut extra = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/opt/local/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        extra.push(PathBuf::from(home).join(".local/bin"));
    }
    for dir in extra {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_gh(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join("gh")).find(|path| executable(path))
}

fn first_line(text: &str) -> String {
    const MAX_CHARS: usize = 160;
    let line = text.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(MAX_CHARS).collect();
    if line.chars().count() > MAX_CHARS {
        out.push('…');
    }
    out
}

fn read_limited(mut reader: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut data = Vec::with_capacity(limit.min(16 * 1024));
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if data.len() < limit {
                    let take = (limit - data.len()).min(n);
                    data.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (data, truncated)
}

struct GhOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
    success: bool,
}

fn run_gh(
    gh: &Path,
    dirs: &[PathBuf],
    cwd: &str,
    timeout: Duration,
) -> Result<GhOutput, String> {
    let mut command = Command::new(gh);
    command
        .current_dir(cwd)
        .args([
            "pr",
            "view",
            "--json",
            "number,title,state,isDraft,url,baseRefName,headRefName,reviewDecision,statusCheckRollup",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_remove("GIT_TERMINAL_PROMPT")
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1");
    if let Ok(path) = std::env::join_paths(dirs) {
        command.env("PATH", path);
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "未找到 gh 命令".to_owned()
        } else {
            format!("无法启动 gh：{}", first_line(&error.to_string()))
        }
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 gh 输出".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "无法读取 gh 错误输出".to_owned())?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_reader = thread::spawn(move || {
        let _ = out_tx.send(read_limited(stdout, MAX_GH_OUTPUT));
    });
    let err_reader = thread::spawn(move || {
        let _ = err_tx.send(read_limited(stderr, MAX_GH_OUTPUT));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 gh 失败：{}", first_line(&error.to_string())));
            }
        }
    };
    // 超时或读线程未结束时不 join：管道可能还被孙进程持有，丢弃句柄避免界面等待超过超时。
    let Some(status) = status else {
        drop(out_reader);
        drop(err_reader);
        return Err("gh 读取超时".into());
    };
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(100));
    let Ok((stdout, truncated)) = out_rx.recv_timeout(remaining) else {
        drop(out_reader);
        drop(err_reader);
        return Err("gh 读取超时".into());
    };
    let stderr = err_rx
        .recv_timeout(Duration::from_millis(200))
        .unwrap_or_default()
        .0;
    drop(out_reader);
    drop(err_reader);
    Ok(GhOutput {
        stdout,
        stderr,
        truncated,
        success: status.success(),
    })
}

fn parse_checks(value: Option<&serde_json::Value>) -> CheckCounts {
    let mut counts = CheckCounts::default();
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return counts;
    };
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw = obj
            .get("conclusion")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .or_else(|| {
                obj.get("state")
                    .and_then(|value| value.as_str())
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or("");
        match raw.trim().to_ascii_uppercase().as_str() {
            "SUCCESS" | "NEUTRAL" => counts.pass += 1,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                counts.fail += 1
            }
            "SKIPPED" | "CANCELLED" | "STALE" => counts.skip += 1,
            _ => counts.pending += 1,
        }
    }
    counts
}

fn parse_pr_output(data: &[u8], truncated: bool) -> Result<PullRequest, String> {
    if truncated {
        return Err(format!("gh 输出超过 {} KiB 已截断", MAX_GH_OUTPUT / 1024));
    }
    let text = String::from_utf8_lossy(data);
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("解析失败：{}", first_line(&error.to_string())))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "解析失败：PR 状态不是 JSON 对象".to_owned())?;
    let field = |key: &str| obj.get(key);
    let string = |key: &str| {
        field(key)
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    Ok(PullRequest {
        number: field("number").and_then(|value| value.as_u64()).unwrap_or(0),
        title: string("title"),
        state: field("state")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("OPEN")
            .to_owned(),
        draft: field("isDraft").and_then(|value| value.as_bool()).unwrap_or(false),
        url: string("url"),
        base: string("baseRefName"),
        head: string("headRefName"),
        review: ReviewDecision::from_raw(field("reviewDecision").and_then(|value| value.as_str())),
        checks: parse_checks(field("statusCheckRollup")),
    })
}

fn read_pr_with(cwd: &str, dirs: &[PathBuf], timeout: Duration) -> PrState {
    if cwd.is_empty() || !Path::new(cwd).is_dir() {
        return PrState::Unavailable("无法读取 PR 状态：目录不存在".into());
    }
    let Some(gh) = find_gh(dirs) else {
        return PrState::Unavailable("无法读取 PR 状态：未找到 gh 命令".into());
    };
    let output = match run_gh(&gh, dirs, cwd, timeout) {
        Ok(output) => output,
        Err(error) => return PrState::Unavailable(format!("无法读取 PR 状态：{error}")),
    };
    if output.truncated {
        return PrState::Unavailable(format!(
            "无法读取 PR 状态：gh 输出超过 {} KiB",
            MAX_GH_OUTPUT / 1024
        ));
    }
    if !output.success {
        let text = String::from_utf8_lossy(&output.stderr);
        let lower = text.to_ascii_lowercase();
        if lower.contains("no pull requests found")
            || lower.contains("no pull request found")
            || lower.contains("no open pull requests found")
            || lower.contains("no open pull request found")
            || lower.contains("could not find a pull request")
        {
            return PrState::None;
        }
        let line = first_line(&text);
        return PrState::Unavailable(if line.is_empty() {
            "无法读取 PR 状态：读取 PR 失败".into()
        } else {
            format!("无法读取 PR 状态：{line}")
        });
    }
    match parse_pr_output(&output.stdout, false) {
        Ok(pr) => PrState::Ready(pr),
        Err(error) => PrState::Unavailable(format!("无法读取 PR 状态：{error}")),
    }
}

fn read_history(cwd: &str) -> Result<HistoryGraph, String> {
    ensure_dir(cwd)?;
    // 只读子命令：最近 80 条（多取 1 条判断是否还有更早提交），不写仓库、不带 --graph。
    let limit = format!("--max-count={}", MAX_HISTORY_COMMITS + 1);
    let data = match run_git_limited(
        cwd,
        &[
            "log",
            "--no-color",
            &limit,
            "--pretty=format:%H%x1f%P%x1f%h%x1f%an%x1f%ar%x1f%s",
        ],
        MAX_HISTORY_OUTPUT,
    ) {
        Ok(data) => data,
        Err(error) if error.contains("does not have any commits") => {
            return Ok(HistoryGraph::default());
        }
        Err(error) => return Err(error),
    };
    Ok(history_graph(&data))
}

/// 字段清洗：去掉控制字符并限制长度，避免异常提交信息占满界面或输出。
fn clip_field(text: &str, max: usize) -> String {
    let mut chars = text.trim().chars().filter(|c| !c.is_control());
    let mut out: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

fn parse_history(data: &[u8]) -> Vec<Commit> {
    String::from_utf8_lossy(data)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let hash = clip_field(parts.next()?, 128);
            if hash.is_empty() {
                return None;
            }
            // 固定 6 段；没有分隔符的残行或异常文本直接丢弃。
            let parents = parts
                .next()?
                .split_whitespace()
                .map(|parent| clip_field(parent, 128))
                .collect();
            let short = clip_field(parts.next().unwrap_or(""), 32);
            let author = clip_field(parts.next().unwrap_or(""), MAX_HISTORY_FIELD_CHARS);
            let time = clip_field(parts.next().unwrap_or(""), MAX_HISTORY_FIELD_CHARS);
            let subject = clip_field(parts.next().unwrap_or(""), MAX_HISTORY_FIELD_CHARS);
            Some(Commit { hash, short, author, time, subject, parents })
        })
        .collect()
}

/// 按父子关系计算只读提交图：最多 4 条泳道，超出时并入最后一条，不丢失提交行。
fn layout_history(mut commits: Vec<Commit>, truncated: bool) -> HistoryGraph {
    if commits.len() > MAX_HISTORY_COMMITS {
        commits.truncate(MAX_HISTORY_COMMITS);
    }
    let mut lanes: Vec<Option<String>> = Vec::new();
    let mut rows: Vec<HistoryRow> = Vec::with_capacity(commits.len());
    for (index, commit) in commits.into_iter().enumerate() {
        let existing = lanes
            .iter()
            .position(|slot| slot.as_deref() == Some(commit.hash.as_str()));
        let (lane, incoming) = match existing {
            Some(lane) => (lane, true),
            None => {
                if let Some(free) = lanes.iter().position(Option::is_none) {
                    (free, false)
                } else if lanes.len() < HISTORY_MAX_LANES {
                    lanes.push(None);
                    (lanes.len() - 1, false)
                } else {
                    // 超过 4 条泳道时并入最后一条，保持最多 4 lane。
                    (HISTORY_MAX_LANES - 1, lanes.last().is_some_and(Option::is_some))
                }
            }
        };
        let side: [bool; HISTORY_MAX_LANES] = std::array::from_fn(|i| {
            i != lane && i < lanes.len() && lanes[i].is_some()
        });
        let merge = commit.parents.len() > 1;
        let mut merges = Vec::new();
        let mut continues = false;
        if let Some(first) = commit.parents.first() {
            if let Some(other) = lanes
                .iter()
                .position(|slot| slot.as_deref() == Some(first.as_str()))
            {
                if other == lane {
                    lanes[lane] = Some(first.clone());
                    continues = true;
                } else {
                    // 首父已在别的泳道：本泳道在此合回那条线，不重复占道。
                    lanes[lane] = None;
                    merges.push(other);
                }
            } else {
                lanes[lane] = Some(first.clone());
                continues = true;
            }
        } else {
            lanes[lane] = None;
        }
        for parent in commit.parents.iter().skip(1) {
            if let Some(other) = lanes
                .iter()
                .position(|slot| slot.as_deref() == Some(parent.as_str()))
            {
                if other != lane && !merges.contains(&other) {
                    merges.push(other);
                }
                continue;
            }
            let target = if let Some(free) = lanes.iter().position(Option::is_none) {
                free
            } else if lanes.len() < HISTORY_MAX_LANES {
                lanes.push(None);
                lanes.len() - 1
            } else {
                continue;
            };
            if target == lane {
                continue;
            }
            lanes[target] = Some(parent.clone());
            if !merges.contains(&target) {
                merges.push(target);
            }
        }
        rows.push(HistoryRow {
            commit,
            lane,
            incoming,
            continues,
            merges,
            side,
            head: index == 0,
            merge,
        });
    }
    HistoryGraph { rows, truncated }
}

fn history_graph(data: &[u8]) -> HistoryGraph {
    let commits = parse_history(data);
    let truncated = commits.len() > MAX_HISTORY_COMMITS;
    layout_history(commits, truncated)
}

fn parse_status(data: &[u8]) -> (Vec<File>, Vec<File>, Vec<File>) {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut untracked = Vec::new();
    let mut tokens = data.split(|&byte| byte == 0);
    while let Some(token) = tokens.next() {
        if token.len() < 3 {
            continue;
        }
        let x = token[0] as char;
        let y = token[1] as char;
        let path = String::from_utf8_lossy(&token[3..]).into_owned();
        let old_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            tokens
                .next()
                .filter(|old| !old.is_empty())
                .map(|old| String::from_utf8_lossy(old).into_owned())
        } else {
            None
        };
        if x == '?' && y == '?' {
            untracked.push(File { status: '?', path, old_path: None });
            continue;
        }
        if x == '!' && y == '!' {
            continue;
        }
        if x != ' ' {
            staged.push(File {
                status: x,
                path: path.clone(),
                old_path: if matches!(x, 'R' | 'C') { old_path.clone() } else { None },
            });
        }
        if y != ' ' {
            unstaged.push(File {
                status: y,
                path,
                old_path: if matches!(y, 'R' | 'C') { old_path } else { None },
            });
        }
    }
    (staged, unstaged, untracked)
}

fn diff_command(cwd: &str, group: Group, path: &str, old: Option<&str>) -> Command {
    let mut cmd = git(cwd);
    cmd.arg("diff");
    if group == Group::Staged {
        cmd.arg("--cached");
    }
    cmd.args(["--no-color", "--no-ext-diff", "-M", "-U0", "--"]);
    cmd.arg(path);
    if let Some(old) = old {
        cmd.arg(old);
    }
    cmd
}

fn read_file_diff(
    cwd: &str,
    group: Group,
    path: &str,
    old: Option<&str>,
    limit: usize,
) -> Result<DiffOutput, String> {
    ensure_dir(cwd)?;
    let mut cmd = diff_command(cwd, group, path, old);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|error| spawn_error(&error))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法读取 git diff 输出".to_owned())?;
    let mut data = Vec::with_capacity(limit.min(16 * 1024));
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    while data.len() < limit {
        let want = (limit - data.len()).min(buf.len());
        match stdout.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if data.len() >= limit {
        let mut probe = [0u8; 1];
        loop {
            match stdout.read(&mut probe) {
                Ok(0) => break,
                Ok(_) => {
                    truncated = true;
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
    drop(stdout);
    if truncated {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|error| format!("等待 git diff 失败：{error}"))?;
    let mut stderr = Vec::new();
    if let Some(mut pipe) = child.stderr.take() {
        let mut limited = (&mut pipe).take(4096);
        let _ = limited.read_to_end(&mut stderr);
    }
    if !status.success() && data.is_empty() {
        return Err(command_error(&stderr));
    }
    let (changes, bytes) = parse_diff(&data, path, truncated);
    Ok(DiffOutput { changes, bytes })
}

fn parse_diff(data: &[u8], path: &str, truncated: bool) -> (Vec<Change>, usize) {
    struct Hunk {
        start: usize,
        before: String,
        after: String,
    }
    fn push_line(target: &mut String, line: &str) {
        if !target.is_empty() {
            target.push('\n');
        }
        target.push_str(line);
    }
    fn flush(changes: &mut Vec<Change>, path: &str, hunk: Hunk) {
        if hunk.before.is_empty() && hunk.after.is_empty() {
            return;
        }
        changes.push(Change {
            path: path.to_owned(),
            start: hunk.start,
            before: hunk.before,
            after: hunk.after,
            truncated: false,
        });
    }
    let text = String::from_utf8_lossy(data);
    let mut changes = Vec::new();
    let mut current: Option<Hunk> = None;
    for line in text.split('\n') {
        if line.starts_with("diff --git ") {
            if let Some(hunk) = current.take() {
                flush(&mut changes, path, hunk);
            }
            continue;
        }
        if let Some((old_start, old_count, new_start)) = parse_hunk_header(line) {
            if let Some(hunk) = current.take() {
                flush(&mut changes, path, hunk);
            }
            current = Some(Hunk {
                start: if old_count == 0 { new_start.max(1) } else { old_start.max(1) },
                before: String::new(),
                after: String::new(),
            });
            continue;
        }
        let Some(hunk) = current.as_mut() else { continue };
        if let Some(rest) = line.strip_prefix('-') {
            push_line(&mut hunk.before, rest);
        } else if let Some(rest) = line.strip_prefix('+') {
            push_line(&mut hunk.after, rest);
        }
    }
    if let Some(hunk) = current.take() {
        flush(&mut changes, path, hunk);
    }
    if truncated {
        if let Some(last) = changes.last_mut() {
            last.truncated = true;
        } else {
            changes.push(Change {
                path: path.to_owned(),
                start: 1,
                before: String::new(),
                after: String::new(),
                truncated: true,
            });
        }
    }
    (changes, data.len())
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize)> {
    let rest = line.strip_prefix("@@ ")?;
    let mut parts = rest.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let (old_start, old_count) = parse_range(old)?;
    let (new_start, _) = parse_range(new)?;
    Some((old_start, old_count, new_start))
}

fn parse_range(value: &str) -> Option<(usize, usize)> {
    let mut parts = value.split(',');
    let start = parts.next()?.parse().ok()?;
    let count = match parts.next() {
        Some(count) => count.parse().ok()?,
        None => 1,
    };
    Some((start, count))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempRepo {
        dir: PathBuf,
    }

    impl TempRepo {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "doggy-ai-git-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        }

        fn init(&self) {
            self.git(&["init", "-q", "--initial-branch=main"]);
            self.git(&["config", "user.email", "test@example.com"]);
            self.git(&["config", "user.name", "Test"]);
        }

        fn write(&self, name: &str, content: &str) {
            fs::write(self.dir.join(name), content).unwrap();
        }

        fn commit_all(&self, message: &str) {
            self.git(&["add", "."]);
            self.git(&["commit", "-qm", message]);
        }

        fn path(&self) -> &str {
            self.dir.to_str().unwrap()
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn clean_repo_reports_branch_and_no_changes() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "hello\n");
        repo.commit_all("init");
        let status = read_status(repo.path()).unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(status.upstream, None);
        assert!(status.is_clean());
        repo.git(&["checkout", "-q", "--detach"]);
        let short = repo.git(&["rev-parse", "--short", "HEAD"]).trim().to_owned();
        let detached = read_status(repo.path()).unwrap();
        assert_eq!(detached.branch, short);
    }

    #[test]
    fn status_splits_staged_unstaged_and_untracked() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("tracked.txt", "one\ntwo\n");
        repo.commit_all("init");
        repo.write("tracked.txt", "one\nTWO\n");
        repo.git(&["add", "tracked.txt"]);
        repo.write("tracked.txt", "one\nTWO\nTHREE\n");
        repo.write("new.txt", "new\n");
        let status = read_status(repo.path()).unwrap();
        assert!(status.staged.iter().any(|file| file.path == "tracked.txt" && file.status == 'M'));
        assert!(status.unstaged.iter().any(|file| file.path == "tracked.txt" && file.status == 'M'));
        assert!(status.untracked.iter().any(|file| file.path == "new.txt" && file.status == '?'));
        assert!(status.staged.iter().all(|file| file.path != "new.txt"));
    }

    #[test]
    fn rename_keeps_old_path() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("old.txt", "one\ntwo\n");
        repo.commit_all("init");
        repo.git(&["mv", "old.txt", "new.txt"]);
        let status = read_status(repo.path()).unwrap();
        let renamed = status.staged.iter().find(|file| file.status == 'R').expect("缺少重命名条目");
        assert_eq!(renamed.path, "new.txt");
        assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));
        assert_eq!(renamed.display_path(), "old.txt → new.txt");
        assert!(status.unstaged.is_empty() && status.untracked.is_empty());
    }

    #[test]
    fn diff_hunks_become_changes() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "line1\nline2\nline3\n");
        repo.commit_all("init");
        repo.write("a.txt", "line1\nLINE2\nline3\n");
        let diff = read_file_diff(repo.path(), Group::Unstaged, "a.txt", None, MAX_FILE_DIFF).unwrap();
        assert_eq!(diff.changes.len(), 1);
        let change = &diff.changes[0];
        assert_eq!(change.path, "a.txt");
        assert_eq!(change.before, "line2");
        assert_eq!(change.after, "LINE2");
        assert!(!change.truncated);
        assert_eq!(change.start, 2);

        repo.write("new.txt", "a\nb\n");
        repo.git(&["add", "new.txt"]);
        let added = read_file_diff(repo.path(), Group::Staged, "new.txt", None, MAX_FILE_DIFF).unwrap();
        assert_eq!(added.changes.len(), 1);
        assert!(added.changes[0].before.is_empty());
        assert_eq!(added.changes[0].after, "a\nb");
        assert_eq!(added.changes[0].start, 1);
        assert!(!added.changes[0].truncated);
    }

    #[test]
    fn each_hunk_header_becomes_one_step_and_stepper_clamps_at_both_ends() {
        let data = b"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -3,2 +3,2 @@\n-old\n+new\n@@ -40 +40,2 @@\n-drop\n+keep\n+more\n";
        let (changes, bytes) = parse_diff(data, "a.txt", false);
        assert_eq!(bytes, data.len());
        assert_eq!(changes.len(), 2, "两个 hunk 头应各成一块");
        assert_eq!((changes[0].start, changes[1].start), (3, 40));
        assert_eq!(changes[1].after, "keep\nmore");

        let mut panel = Panel::default();
        let a = File { status: 'M', path: "a.txt".into(), old_path: None }.key(Group::Unstaged);
        let b = File { status: 'M', path: "b.txt".into(), old_path: None }.key(Group::Unstaged);
        assert_eq!(panel.hunk_index(&a), 0, "默认停在首块");
        assert!(!panel.take_hunk_scroll(), "未步进时不抢滚动");
        assert!(!panel.step_hunk(a.clone(), false, changes.len()), "首块再上一块不移动");
        assert!(panel.step_hunk(a.clone(), true, changes.len()));
        assert_eq!(panel.hunk_index(&a), 1);
        assert!(panel.take_hunk_scroll(), "步进后需要滚到当前块");
        assert!(!panel.take_hunk_scroll(), "滚动标记只消费一次");
        assert!(!panel.step_hunk(a.clone(), true, changes.len()), "末块再下一块停在末块");
        assert_eq!(panel.hunk_index(&a), 1);
        assert_eq!(panel.hunk_index(&b), 0, "切到另一个文件从首块开始");
        assert!(panel.set_hunk(b.clone(), 5, 2), "越界序号夹到末块");
        assert_eq!(panel.hunk_index(&b), 1);
        assert_eq!(panel.hunk_index(&a), 0, "步进跟着最后操作的文件，切回别的文件回到首块");
        assert!(!panel.set_hunk(a.clone(), 0, 0), "差异未读到时不动作");
        assert_eq!(panel.hunk_index(&a), 0);
    }

    fn hunk_change(path: &str, start: usize, after: &str) -> Change {
        Change {
            path: path.into(),
            start,
            before: "旧".into(),
            after: after.into(),
            truncated: false,
        }
    }

    #[test]
    fn navigate_hunk_skips_empty_diff_and_stops_on_placeholder() {
        let waker = Waker::new(|| {});
        let files: Vec<File> = ["a.txt", "bin.dat", "b.txt", "big.txt", "c.txt"]
            .iter()
            .map(|path| File { status: 'M', path: (*path).into(), old_path: None })
            .collect();
        let key = |index: usize| files[index].key(Group::Unstaged);
        let placeholder = Change {
            path: "big.txt".into(),
            start: 1,
            before: String::new(),
            after: String::new(),
            truncated: true,
        };
        let mut panel = Panel::default();
        panel.inject_for_test(
            "/tmp/hunk-empty",
            RepoStatus { branch: "main".into(), upstream: None, staged: vec![], unstaged: files.clone(), untracked: vec![] },
            vec![
                (key(0), vec![hunk_change("a.txt", 10, "a1")]),
                (key(1), Vec::new()),
                (key(2), vec![hunk_change("b.txt", 20, "b1"), hunk_change("b.txt", 30, "b2")]),
                (key(3), vec![placeholder]),
                (key(4), vec![hunk_change("c.txt", 40, "c1")]),
            ],
        );
        panel.toggle("/tmp/hunk-empty", waker.clone());
        panel.toggle_file(Group::Unstaged, &files[0], waker.clone());
        panel.navigate_hunk(key(0), true, waker.clone());
        assert_eq!(panel.active_file(), Some(&key(2)), "空文本差异跳过");
        assert!(panel.take_hunk_scroll());
        panel.navigate_hunk(key(2), true, waker.clone());
        assert_eq!(panel.hunk_index(&key(2)), 1);
        assert!(panel.take_hunk_scroll());
        panel.navigate_hunk(key(2), true, waker.clone());
        assert_eq!(panel.active_file(), Some(&key(2)), "占位提示并停止");
        assert!(panel.is_expanded(&key(3)) && !panel.is_expanded(&key(4)));
        assert!(!panel.take_hunk_scroll());
    }

    fn pending_panel() -> (
        Panel,
        Waker,
        FileKey,
        FileKey,
        std::sync::mpsc::Sender<Result<DiffOutput, String>>,
    ) {
        let waker = Waker::new(|| {});
        let mk = |path: &str| File { status: 'M', path: path.into(), old_path: None };
        let (cur, target) = (mk("cur.txt"), mk("target.txt"));
        let (cur_key, target_key) = (cur.key(Group::Unstaged), target.key(Group::Unstaged));
        let mut panel = Panel::default();
        let status = RepoStatus { branch: "main".into(), upstream: None, staged: vec![], unstaged: vec![cur.clone(), target], untracked: vec![] };
        panel.inject_for_test("/tmp/hunk-pending", status, vec![(cur_key.clone(), vec![hunk_change("cur.txt", 5, "cur")])]);
        panel.inject_history_for_test("/tmp/hunk-pending", HistoryGraph::default());
        panel.toggle("/tmp/hunk-pending", waker.clone());
        panel.toggle_file(Group::Unstaged, &cur, waker.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        panel.diff_rx.insert(target_key.clone(), (64, rx));
        (panel, waker, cur_key, target_key, tx)
    }

    #[test]
    fn navigate_hunk_waits_for_diff_then_lands_once() {
        let (mut panel, waker, cur_key, target_key, tx) = pending_panel();
        panel.navigate_hunk(cur_key.clone(), true, waker.clone());
        assert!(panel.pending_step.is_some());
        assert_eq!(panel.active_file(), Some(&cur_key));
        assert!(panel.is_expanded(&target_key));
        tx.send(Ok(DiffOutput { changes: vec![hunk_change("target.txt", 9, "t1")], bytes: 12 })).unwrap();
        panel.pump(waker.clone());
        assert_eq!(panel.active_file(), Some(&target_key));
        assert_eq!(panel.hunk_index(&target_key), 0);
        assert!(panel.take_hunk_scroll() && !panel.take_hunk_scroll());
        assert!(panel.pending_step.is_none());
    }

    #[test]
    fn pending_hunk_landing_is_cancelled_by_manual_actions() {
        let target = File { status: 'M', path: "target.txt".into(), old_path: None };
        for cancel in ["toggle", "refresh", "history", "close", "switch"] {
            let (mut panel, waker, cur_key, _, tx) = pending_panel();
            panel.navigate_hunk(cur_key.clone(), true, waker.clone());
            match cancel {
                "toggle" => panel.toggle_file(Group::Unstaged, &target, waker.clone()),
                "refresh" => panel.refresh(waker.clone()),
                "history" => panel.set_tab(GitTab::History, waker.clone()),
                "close" => panel.close(),
                _ => panel.on_switch(),
            }
            let _ = tx.send(Ok(DiffOutput { changes: vec![hunk_change("target.txt", 9, "t1")], bytes: 12 }));
            panel.pump(waker.clone());
            assert!(panel.pending_step.is_none(), "{cancel}");
            assert!(!panel.take_hunk_scroll(), "{cancel}");
            let expected = (cancel == "toggle" || cancel == "history").then_some(&cur_key);
            assert_eq!(panel.active_file(), expected, "{cancel}");
        }
    }

    #[test]
    fn oversized_diff_is_truncated_and_flagged() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("big.txt", "base\n");
        repo.commit_all("init");
        let line = "x".repeat(60);
        let body: String = (0..3000).map(|i| format!("{i}-{line}\n")).collect();
        repo.write("big.txt", &body);
        let diff = read_file_diff(repo.path(), Group::Unstaged, "big.txt", None, MAX_FILE_DIFF).unwrap();
        assert!(diff.bytes <= MAX_FILE_DIFF, "{}", diff.bytes);
        assert!(!diff.changes.is_empty());
        assert!(diff.changes.last().is_some_and(|change| change.truncated));
        assert!(diff.changes[..diff.changes.len() - 1].iter().all(|change| !change.truncated));
    }

    #[test]
    fn upstream_counts_follow_head_and_upstream() {
        let remote = TempRepo::new();
        remote.git(&["init", "-q", "--bare", "--initial-branch=main"]);
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "one\n");
        repo.commit_all("init");
        repo.git(&["remote", "add", "origin", remote.path()]);
        repo.git(&["push", "-q", "-u", "origin", "main"]);
        let clean = read_status(repo.path()).unwrap();
        assert_eq!(clean.upstream, Some((0, 0)));
        repo.write("a.txt", "one\ntwo\n");
        repo.commit_all("ahead");
        let ahead = read_status(repo.path()).unwrap();
        assert_eq!(ahead.upstream, Some((1, 0)));
    }

    #[test]
    fn panel_runs_git_commands_off_thread_and_collects_results() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "line1\nline2\nline3\n");
        repo.commit_all("init");
        repo.write("a.txt", "line1\nLINE2\nline3\n");
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(repo.path(), waker.clone());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let file = loop {
            panel.pump(waker.clone());
            if let Some(StatusState::Ready(status)) = panel.status() {
                assert_eq!(status.branch, "main");
                break status.unstaged[0].clone();
            }
            assert!(std::time::Instant::now() < until, "后台状态读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        panel.toggle_file(Group::Unstaged, &file, waker.clone());
        let key = file.key(Group::Unstaged);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            panel.pump(waker.clone());
            if let Some(DiffState::Ready(changes)) = panel.diff(&key) {
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].before, "line2");
                assert_eq!(changes[0].after, "LINE2");
                break;
            }
            assert!(std::time::Instant::now() < until, "后台差异读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.close();
        assert!(!panel.is_open());
        assert!(panel.status().is_none());
    }

    #[test]
    fn panel_shared_diff_budget_never_exceeds_total_limit() {
        let repo = TempRepo::new();
        repo.init();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            repo.write(name, "base\n");
        }
        repo.commit_all("init");
        let line = "y".repeat(50);
        let body: String = (0..2000).map(|i| format!("{i}-{line}\n")).collect();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            repo.write(name, &body);
        }
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(repo.path(), waker.clone());
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let files = loop {
            panel.pump(waker.clone());
            if let Some(StatusState::Ready(status)) = panel.status() {
                break status.unstaged.clone();
            }
            assert!(std::time::Instant::now() < until, "后台状态读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(files.len(), 5);
        for file in &files {
            panel.toggle_file(Group::Unstaged, file, waker.clone());
        }
        let last = files[4].key(Group::Unstaged);
        match panel.diff(&last) {
            Some(DiffState::Ready(changes)) => {
                assert_eq!(changes.len(), 1);
                assert!(changes[0].truncated);
                assert!(changes[0].before.is_empty() && changes[0].after.is_empty());
            }
            _ => panic!("超出总上限的文件应直接标记截断"),
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            panel.pump(waker.clone());
            let ready = files[..4]
                .iter()
                .all(|file| matches!(panel.diff(&file.key(Group::Unstaged)), Some(DiffState::Ready(_))));
            if ready {
                break;
            }
            assert!(std::time::Instant::now() < until, "后台差异读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for file in &files[..4] {
            match panel.diff(&file.key(Group::Unstaged)) {
                Some(DiffState::Ready(changes)) => {
                    assert!(changes.last().is_some_and(|change| change.truncated));
                }
                _ => panic!("文件差异未就绪"),
            }
        }
        assert_eq!(MAX_FILE_DIFF * 4, MAX_TOTAL_DIFF);
    }

    #[test]
    fn non_repo_and_missing_cwd_return_hints_without_panic() {
        let plain = TempRepo::new();
        let error = read_status(plain.path()).unwrap_err();
        assert!(error.contains("不在 Git 仓库内"), "{error}");

        let missing = std::env::temp_dir().join(format!(
            "doggy-ai-git-missing-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let error = read_status(missing.to_str().unwrap()).unwrap_err();
        assert!(error.contains("目录不存在"), "{error}");
        assert_eq!(spawn_error(&std::io::Error::from(std::io::ErrorKind::NotFound)), "未找到 git");
        let error = match read_file_diff(missing.to_str().unwrap(), Group::Staged, "a.txt", None, 64) {
            Ok(_) => panic!("缺失目录应返回错误"),
            Err(error) => error,
        };
        assert!(error.contains("目录不存在") || error.contains("未找到 git"), "{error}");
    }

    const PR_SAMPLE: &str = r#"{
        "number": 42,
        "title": "修复 PR 卡片",
        "state": "OPEN",
        "isDraft": false,
        "url": "https://github.com/example/repo/pull/42",
        "baseRefName": "main",
        "headRefName": "feature/pr-card",
        "reviewDecision": "APPROVED",
        "statusCheckRollup": [
            {"__typename": "CheckRun", "conclusion": "SUCCESS", "name": "build"},
            {"__typename": "CheckRun", "conclusion": "FAILURE", "status": "COMPLETED"},
            {"__typename": "CheckRun", "conclusion": "TIMED_OUT"},
            {"__typename": "StatusContext", "state": "PENDING"},
            {"__typename": "CheckRun", "conclusion": "SKIPPED"},
            {"__typename": "CheckRun", "conclusion": "NEUTRAL"},
            {"__typename": "CheckRun", "conclusion": "CANCELLED"}
        ]
    }"#;

    #[test]
    fn pr_json_parses_checks_review_and_lifecycle() {
        let pr = parse_pr_output(PR_SAMPLE.as_bytes(), false).unwrap();
        assert_eq!(pr.number, 42);
        assert_eq!(pr.title, "修复 PR 卡片");
        assert_eq!(pr.state_label(), "待合并");
        assert_eq!(pr.heading(), "#42 修复 PR 卡片");
        assert_eq!(pr.head, "feature/pr-card");
        assert_eq!(pr.base, "main");
        assert_eq!(pr.url, "https://github.com/example/repo/pull/42");
        assert_eq!(pr.review.label(), "已批准");
        assert_eq!(pr.checks, CheckCounts { pass: 2, fail: 2, pending: 1, skip: 2 });
        assert_eq!(pr.checks.total(), 7);
        assert_eq!(pr.checks.badge(), "2 项失败");
        assert_eq!(pr.checks.summary(), "通过 2 · 失败 2 · 进行中 1 · 跳过 2");

        for (raw, expected) in [
            (Some("APPROVED"), "已批准"),
            (Some("CHANGES_REQUESTED"), "需要修改"),
            (Some("REVIEW_REQUIRED"), "等待评审"),
            (Some(""), "无要求"),
            (None, "无要求"),
            (Some("SOMETHING_ELSE"), "无要求"),
        ] {
            assert_eq!(ReviewDecision::from_raw(raw).label(), expected, "raw={raw:?}");
        }

        for (state, draft, expected) in [
            ("OPEN", true, "草稿"),
            ("MERGED", false, "已合并"),
            ("CLOSED", false, "已关闭"),
            ("OPEN", false, "待合并"),
        ] {
            let json = format!(
                r#"{{"number":1,"title":"t","state":"{state}","isDraft":{draft}}}"#
            );
            let pr = parse_pr_output(json.as_bytes(), false).unwrap();
            assert_eq!(pr.state_label(), expected, "state={state} draft={draft}");
        }

        let passing = parse_pr_output(
            r#"{"number":2,"title":"通过","state":"OPEN","statusCheckRollup":[{"conclusion":"SUCCESS"},{"state":"SUCCESS"}]}"#.as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(passing.checks.badge(), "检查通过");
        let pending = parse_pr_output(
            r#"{"number":3,"title":"进行中","state":"OPEN","statusCheckRollup":[{"status":"IN_PROGRESS","conclusion":null}]}"#.as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(pending.checks.badge(), "检查中");
    }

    #[test]
    fn pr_empty_rollup_missing_fields_and_truncated_output_are_safe() {
        let empty = parse_pr_output(
            r#"{"number":5,"title":"空检查","state":"OPEN","statusCheckRollup":[]}"#.as_bytes(),
            false,
        )
        .unwrap();
        assert_eq!(empty.checks, CheckCounts::default());
        assert_eq!(empty.checks.badge(), "无检查");
        assert_eq!(empty.review.label(), "无要求");

        let missing = parse_pr_output(br#"{"number":7}"#, false).unwrap();
        assert_eq!(missing.number, 7);
        assert_eq!(missing.title, "");
        assert_eq!(missing.state_label(), "待合并");
        assert_eq!(missing.review.label(), "无要求");
        assert_eq!(missing.checks, CheckCounts::default());
        assert_eq!(missing.heading(), "#7 未命名 PR");

        let error = parse_pr_output(b"first line secret
second line leaked", false).unwrap_err();
        assert!(error.contains("解析失败"), "{error}");
        assert!(!error.contains("second line leaked"), "解析失败不应泄漏整段输出：{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(error.chars().count() <= 180, "{error}");

        let truncated = parse_pr_output(b"{}", true).unwrap_err();
        assert!(truncated.contains("64 KiB"), "{truncated}");

        let big = vec![b'x'; MAX_GH_OUTPUT + 1024];
        let (limited, cut) = read_limited(std::io::Cursor::new(big), MAX_GH_OUTPUT);
        assert!(cut);
        assert_eq!(limited.len(), MAX_GH_OUTPUT);
        let exact = vec![b'y'; MAX_GH_OUTPUT];
        let (limited, cut) = read_limited(std::io::Cursor::new(exact), MAX_GH_OUTPUT);
        assert!(!cut);
        assert_eq!(limited.len(), MAX_GH_OUTPUT);
        assert_eq!(first_line("首行说明\n其余内容"), "首行说明");
    }

    #[test]
    fn pr_gh_runner_reports_missing_gh_parses_fake_output_and_times_out() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "one\n");
        repo.commit_all("init");

        let empty_dir = TempRepo::new();
        match read_pr_with(repo.path(), &[PathBuf::from(empty_dir.path())], Duration::from_secs(1)) {
            PrState::Unavailable(message) => assert!(message.contains("未找到 gh 命令"), "{message}"),
            other => panic!("缺少 gh 时应给出说明行：{other:?}"),
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let repo_path = Path::new(repo.path());
            let bin = repo_path.join("fake-bin");
            fs::create_dir_all(&bin).unwrap();
            let json_path = repo_path.join("pr.json");
            fs::write(&json_path, PR_SAMPLE).unwrap();
            let args_path = repo_path.join("args.txt");
            let script = format!(
                "#!/bin/sh\nprintf '%s' \"$*\" > '{}'\n/bin/cat '{}'\n",
                args_path.display(),
                json_path.display()
            );
            let gh = bin.join("gh");
            fs::write(&gh, script).unwrap();
            fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
            let state = read_pr_with(repo.path(), &[bin.clone()], Duration::from_secs(2));
            match state {
                PrState::Ready(pr) => {
                    assert_eq!(pr.number, 42);
                    assert_eq!(pr.checks.fail, 2);
                }
                other => panic!("假 gh 应返回 PR：{other:?}"),
            }
            let args = fs::read_to_string(&args_path).unwrap();
            assert!(args.starts_with("pr view --json "), "{args}");
            assert!(
                args.contains("number,title,state,isDraft,url,baseRefName,headRefName,reviewDecision,statusCheckRollup"),
                "{args}"
            );

            let big_script = "#!/bin/sh\ni=0\nwhile [ $i -lt 70000 ]; do printf x; i=$((i+1)); done\n";
            fs::write(&gh, big_script).unwrap();
            match read_pr_with(repo.path(), &[bin.clone()], Duration::from_secs(2)) {
                PrState::Unavailable(message) => assert!(message.contains("64 KiB"), "{message}"),
                other => panic!("超限输出应截断并给出说明：{other:?}"),
            }

            fs::write(&gh, "#!/bin/sh\nexec /bin/sleep 5\n").unwrap();
            let started = Instant::now();
            match read_pr_with(repo.path(), &[bin], Duration::from_secs(1)) {
                PrState::Unavailable(message) => assert!(message.contains("超时"), "{message}"),
                other => panic!("超时应给出说明：{other:?}"),
            }
            assert!(started.elapsed() < Duration::from_secs(3), "超时应回收子进程并快速返回");
        }
    }

    #[test]
    fn pr_e2e_non_github_remote_panel_shows_hint_without_blocking() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "one\n");
        repo.commit_all("init");
        repo.git(&["remote", "add", "origin", "https://example.com/x.git"]);
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        // 真仓库无 GitHub 远端时 gh 本地即失败；这里仍限制超时保证测试不会等满 10 秒。
        panel.gh_timeout = Some(Duration::from_secs(3));
        let started = Instant::now();
        panel.toggle(repo.path(), waker.clone());
        let until = Instant::now() + Duration::from_secs(5);
        let state = loop {
            panel.pump(waker.clone());
            if let Some(state) = panel.pr()
                && !matches!(state, PrState::Loading)
            {
                break state.clone();
            }
            assert!(Instant::now() < until, "非 GitHub 远端 PR 读取不应阻塞");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(started.elapsed() < Duration::from_secs(5), "非 GitHub 远端不应阻塞");
        match state {
            PrState::None => {}
            PrState::Unavailable(message) => {
                assert!(message.starts_with("无法读取 PR 状态："), "{message}");
                assert_eq!(message.lines().count(), 1, "{message}");
                assert!(message.chars().count() <= 200, "{message}");
            }
            other => panic!("非 GitHub 远端不应返回 PR：{other:?}"),
        }
        panel.close();
        assert!(panel.pr().is_none());
    }

    fn history_line(hash: &str, parents: &str, short: &str, subject: &str) -> String {
        format!("{hash}\x1f{parents}\x1f{short}\x1fTester\x1f1 hour ago\x1f{subject}\n")
    }

    #[test]
    fn history_graph_parses_linear_merge_and_caps_four_lanes() {
        let mut data = String::new();
        data.push_str(&history_line("m", "d b", "mmmmmmm", "Merge branch 'topic'"));
        data.push_str(&history_line("d", "c", "ddddddd", "main change"));
        data.push_str(&history_line("b", "c", "bbbbbbb", "topic change"));
        data.push_str(&history_line("c", "a", "ccccccc", "base"));
        data.push_str(&history_line("a", "", "aaaaaaa", "root"));
        let graph = history_graph(data.as_bytes());
        assert_eq!(graph.rows.len(), 5);
        assert!(!graph.truncated);
        let m = &graph.rows[0];
        assert!(m.head && m.merge && m.lane == 0);
        assert_eq!(m.merges, vec![1], "合并提交把第二父接到另一泳道");
        assert_eq!(m.commit.subject, "Merge branch 'topic'");
        assert_eq!(m.commit.parents, ["d", "b"]);
        let d = &graph.rows[1];
        assert_eq!(d.lane, 0);
        assert!(d.incoming && d.continues && d.side[1], "另一条分支贯穿本行");
        let b = &graph.rows[2];
        assert_eq!(b.lane, 1);
        assert!(b.incoming && !b.continues);
        assert_eq!(b.merges, vec![0], "首父已在主线时合回主线");
        assert!(b.side[0]);
        let a = &graph.rows[4];
        assert!(a.incoming && !a.continues, "根提交是连接入的线但不再向下延伸");
        // 超过 4 条互不相连的提交也不会出现第 5 条泳道。
        let mut wide = String::new();
        for index in 0..6 {
            wide.push_str(&history_line(
                &format!("h{index}"),
                "",
                &format!("s{index}"),
                &format!("孤立 {index}"),
            ));
        }
        let graph = history_graph(wide.as_bytes());
        assert_eq!(graph.rows.len(), 6);
        assert!(graph.rows.iter().all(|row| row.lane < HISTORY_MAX_LANES));
        // 超过上限截断并标记。
        let mut long = String::new();
        for index in 0..=MAX_HISTORY_COMMITS {
            long.push_str(&history_line(&format!("x{index}"), "", "short", "many"));
        }
        let graph = history_graph(long.as_bytes());
        assert_eq!(graph.rows.len(), MAX_HISTORY_COMMITS);
        assert!(graph.truncated);
    }

    #[test]
    fn read_history_reads_real_log_and_empty_repo_has_no_rows() {
        let repo = TempRepo::new();
        repo.init();
        let empty = read_history(repo.path()).unwrap();
        assert!(empty.rows.is_empty() && !empty.truncated, "空仓库没有提交不算错误");
        repo.write("a.txt", "one\n");
        repo.commit_all("first commit");
        repo.write("a.txt", "two\n");
        repo.commit_all("second commit");
        let graph = read_history(repo.path()).unwrap();
        assert_eq!(graph.rows.len(), 2);
        assert_eq!(graph.rows[0].commit.subject, "second commit");
        assert_eq!(graph.rows[1].commit.subject, "first commit");
        assert_eq!(graph.rows[0].commit.parents, [graph.rows[1].commit.hash.clone()]);
        assert!(graph.rows[0].head);
        assert!(graph.rows.iter().all(|row| row.lane == 0), "线性历史只占一条泳道");
        assert_eq!(graph.rows[0].commit.author, "Test");

        // 面板切到历史页才在后台执行 git log，结果由 pump 回收。
        let waker = Waker::new(|| {});
        let mut panel = Panel::default();
        panel.toggle(repo.path(), waker.clone());
        panel.set_tab(GitTab::History, waker.clone());
        let until = Instant::now() + Duration::from_secs(5);
        let graph = loop {
            panel.pump(waker.clone());
            if let Some(HistoryState::Ready(graph)) = panel.history() {
                break graph.clone();
            }
            assert!(Instant::now() < until, "读取提交历史不应阻塞");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(graph.rows.len(), 2);
        assert!(matches!(panel.tab(), GitTab::History));
        panel.close();
        assert!(panel.history().is_none());
        assert!(matches!(panel.tab(), GitTab::Changes));
    }

    #[test]
    fn history_graph_accepts_malformed_input_and_clips_fields() {
        let mut data = Vec::new();
        data.extend_from_slice(b"not a commit\n\n\xff\xfe\n");
        data.extend_from_slice(
            format!(
                "abc123\x1f\x1fshort\x1f\x1b[31mTester\x1fnow\x1f{}\n",
                "长".repeat(MAX_HISTORY_FIELD_CHARS + 10)
            )
            .as_bytes(),
        );
        let graph = history_graph(&data);
        assert_eq!(graph.rows.len(), 1, "无分隔符的残行被丢弃，正常记录保留");
        assert!(!graph.truncated);
        let commit = &graph.rows[0].commit;
        assert_eq!(commit.hash, "abc123");
        assert_eq!(commit.short, "short");
        assert_eq!(commit.author, "[31mTester", "控制字符被过滤");
        assert_eq!(commit.subject.chars().count(), MAX_HISTORY_FIELD_CHARS + 1);
        assert!(commit.subject.ends_with('…'));
        assert!(commit.parents.is_empty());
    }

    #[test]
    fn read_history_reports_missing_and_non_repo_dirs() {
        let plain = TempRepo::new();
        let err = read_history(plain.path()).unwrap_err();
        assert!(err.contains("不在 Git 仓库内"), "{err}");
        let missing = plain.dir.join("nope");
        assert_eq!(read_history(missing.to_str().unwrap()).unwrap_err(), "目录不存在");
        assert_eq!(read_history("").unwrap_err(), "目录不存在");
    }

    #[test]
    fn read_history_parses_real_merge_into_two_lanes() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "base\n");
        repo.commit_all("base");
        repo.git(&["checkout", "-q", "-b", "topic"]);
        repo.write("b.txt", "topic\n");
        repo.commit_all("topic change");
        repo.git(&["checkout", "-q", "main"]);
        repo.write("a.txt", "main\n");
        repo.commit_all("main change");
        repo.git(&["merge", "-q", "--no-ff", "-m", "merge topic", "topic"]);
        let graph = read_history(repo.path()).unwrap();
        assert_eq!(graph.rows.len(), 4);
        assert!(!graph.truncated);
        let merge = &graph.rows[0];
        assert!(merge.head && merge.merge);
        assert_eq!(merge.commit.subject, "merge topic");
        assert_eq!(merge.commit.parents.len(), 2);
        assert_eq!(merge.lane, 0);
        assert!(graph.rows.iter().all(|row| row.lane < HISTORY_MAX_LANES));
        assert!(
            graph.rows.iter().skip(1).any(|row| row.lane == 1 || row.side[1]),
            "合并的历史中出现第二条泳道"
        );
    }

    #[test]
    fn read_history_caps_output_for_huge_commit_message() {
        let repo = TempRepo::new();
        repo.init();
        repo.write("a.txt", "1\n");
        repo.commit_all("base");
        let message = repo.dir.join("message.txt");
        fs::write(&message, format!("{}\n", "x".repeat(MAX_HISTORY_OUTPUT + 1024))).unwrap();
        repo.write("a.txt", "2\n");
        repo.git(&["add", "a.txt"]);
        repo.git(&["commit", "-q", "-F", message.to_str().unwrap()]);
        let graph = read_history(repo.path()).unwrap();
        assert_eq!(graph.rows.len(), 1, "输出上限截断后不再读更早提交");
        assert_eq!(graph.rows[0].commit.subject.chars().count(), MAX_HISTORY_FIELD_CHARS + 1);
        assert!(graph.rows[0].commit.subject.ends_with('…'));
    }
}
