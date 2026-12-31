//! AI 页只读项目文件面板：目录和文件内容都在后台线程读取，不写任何文件。

use super::messages::markdown;
use cpui::{Ui, Waker};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

pub(super) const MAX_FILE_BYTES: usize = 128 * 1024;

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

enum FileState {
    Loading,
    Ready(FileData),
    Error(String),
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
    notice: Option<String>,
    typeset: markdown::Typeset,
    reload: bool,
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
        let cwd = self.cwd.clone();
        let key = rel.clone();
        let (tx, rx) = mpsc::channel();
        self.dir_rx = Some(DirTask { key: rel, rx });
        thread::spawn(move || {
            let result = list_dir(&cwd, &key);
            let _ = tx.send(result);
            waker.wake();
        });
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
        let cwd = self.cwd.clone();
        let key = rel.clone();
        let (tx, rx) = mpsc::channel();
        self.file_rx = Some(FileTask { key: rel, rx });
        thread::spawn(move || {
            let result = read_file(&cwd, &key);
            let _ = tx.send(result);
            waker.wake();
        });
    }

    pub(super) fn toggle_file(&mut self, rel: &str, waker: Waker) {
        if self.selected.as_deref() == Some(rel) {
            self.selected = None;
            self.file = None;
            self.file_rx = None;
            return;
        }
        self.selected = Some(rel.to_owned());
        self.file = Some(FileState::Loading);
        self.start_file(rel.to_owned(), waker);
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

    /// 在受控滚动区内渲染当前选中文件内容，复用消息区 Markdown 与代码块渲染和缓存。
    pub(super) fn preview(&mut self, ui: &mut Ui<'_>) {
        let Some(selected) = self.selected.as_deref() else {
            return;
        };
        let t = ui.theme();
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
                if *truncated {
                    ui.text("文件过大，已截断")
                        .text_sm()
                        .text_color(t.warning)
                        .w_fill();
                }
                if is_markdown(selected) {
                    markdown::prose_cached(ui, &mut self.typeset, text);
                } else {
                    let language = Path::new(selected)
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .unwrap_or_default()
                        .to_owned();
                    let card_bg = if t.is_dark() {
                        t.background.mix(t.surface, 0.55)
                    } else {
                        t.surface.mix(t.muted, 0.22)
                    };
                    ui.column()
                        .w_fill()
                        .rounded(8)
                        .bg(card_bg)
                        .border(1, t.border)
                        .children(|ui| {
                            markdown::code_block_mode_cached(ui, &mut self.typeset, &language, text, true);
                        });
                }
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
