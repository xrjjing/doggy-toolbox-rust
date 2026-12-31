//! AI 页只读 Git 仓库面板：状态和差异都在后台线程读取，不写仓库、不常驻轮询。

use super::Change;
use cpui::Waker;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

pub(super) const MAX_FILE_DIFF: usize = 64 * 1024;
pub(super) const MAX_TOTAL_DIFF: usize = 256 * 1024;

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
    #[cfg(test)]
    injected: Option<Injected>,
    #[cfg(test)]
    injected_error: Option<(String, String)>,
}

#[cfg(test)]
struct Injected {
    cwd: String,
    status: RepoStatus,
    diffs: HashMap<FileKey, Vec<Change>>,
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
        self.start_status(waker);
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.cwd.clear();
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
        if self.reload || (self.status.is_none() && self.status_rx.is_none()) {
            self.reload = false;
            self.start_status(waker);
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
        self.start_status(waker);
    }

    fn clear_state(&mut self) {
        self.status = None;
        self.status_rx = None;
        self.expanded.clear();
        self.diffs.clear();
        self.diff_rx.clear();
        self.diff_used = 0;
        self.diff_pending = 0;
        self.reload = false;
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

    pub(super) fn status(&self) -> Option<&StatusState> {
        self.status.as_ref()
    }

    pub(super) fn is_expanded(&self, key: &FileKey) -> bool {
        self.expanded.contains(key)
    }

    pub(super) fn diff(&self, key: &FileKey) -> Option<&DiffState> {
        self.diffs.get(key)
    }

    pub(super) fn toggle_file(&mut self, group: Group, file: &File, waker: Waker) {
        let key = file.key(group);
        if !self.expanded.insert(key.clone()) {
            self.expanded.remove(&key);
            return;
        }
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
        thread::spawn(move || {
            let result = read_file_diff(&cwd, group, &path, old.as_deref(), limit);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    /// 每帧把已完成的线程结果收回面板；未完成的继续等待，不阻塞界面。
    pub(super) fn pump(&mut self) {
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
        let keys: Vec<FileKey> = self.diff_rx.keys().cloned().collect();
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
            panel.pump();
            if let Some(StatusState::Ready(status)) = panel.status() {
                assert_eq!(status.branch, "main");
                break status.unstaged[0].clone();
            }
            assert!(std::time::Instant::now() < until, "后台状态读取超时");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        panel.toggle_file(Group::Unstaged, &file, waker);
        let key = file.key(Group::Unstaged);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            panel.pump();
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
            panel.pump();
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
            panel.pump();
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
}
