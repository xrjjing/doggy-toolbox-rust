//! AI 页行式交互终端：每个标签常驻一个伪终端 shell，支持多标签、搜索、历史与进程组清理。
//! 只做行式交互，不模拟 ANSI 全屏光标寻址应用（如 vim/htop）。

use cpui::Waker;
use std::borrow::Cow;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};

pub(super) const MAX_OUTPUT: usize = 64 * 1024;
pub(super) const MAX_HISTORY: usize = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    NotStarted,
    Running,
    Exited(Option<i32>),
}

enum Event {
    Output(Vec<u8>),
    Exit(Option<i32>),
}

struct Session {
    pid: u32,
    stdin: Option<ChildStdin>,
    rx: Receiver<Event>,
    join: JoinHandle<()>,
}

struct Tab {
    name: String,
    status: Status,
    output: Vec<u8>,
    output_text: String,
    truncated: bool,
    session: Option<Session>,
    history: Vec<String>,
    history_pos: Option<usize>,
}

impl Tab {
    fn new(name: String) -> Self {
        Self {
            name,
            status: Status::NotStarted,
            output: Vec::new(),
            output_text: String::new(),
            truncated: false,
            session: None,
            history: Vec::new(),
            history_pos: None,
        }
    }

    fn reset_output(&mut self) {
        self.output.clear();
        self.output_text.clear();
        self.truncated = false;
    }

    fn append_output(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        if chunk.len() >= MAX_OUTPUT {
            self.output.clear();
            self.output.extend_from_slice(&chunk[chunk.len() - MAX_OUTPUT..]);
            self.truncated = true;
        } else {
            self.output.extend_from_slice(chunk);
            if self.output.len() > MAX_OUTPUT {
                let drop = self.output.len() - MAX_OUTPUT;
                self.output.drain(..drop);
                // 丢弃头部后若落在多字节字符中间，跳过续字节避免开头出现乱码。
                let mut skip = 0;
                while skip < self.output.len() && self.output[skip] & 0xC0 == 0x80 {
                    skip += 1;
                }
                if skip > 0 {
                    self.output.drain(..skip);
                }
                self.truncated = true;
            }
        }
        // 伪终端输出带回车与 ANSI 控制码；展示与搜索共用同一可读文本，原始尾缓冲仍按字节留 64 KiB。
        self.output_text = String::from_utf8_lossy(strip_terminal_escapes(&self.output).as_ref())
            .replace("\r\n", "\n")
            .replace('\r', "");
    }
}

pub(super) struct Panel {
    open: bool,
    cwd: String,
    input: String,
    search: String,
    search_case_sensitive: bool,
    search_regex: bool,
    search_current: usize,
    scroll_current: bool,
    notice: Option<String>,
    tabs: Vec<Tab>,
    active: usize,
    next_number: usize,
    scroll_end: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: false,
            cwd: String::new(),
            input: String::new(),
            search: String::new(),
            search_case_sensitive: false,
            search_regex: false,
            search_current: 0,
            scroll_current: false,
            notice: None,
            tabs: Vec::new(),
            active: 0,
            next_number: 1,
            scroll_end: true,
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        for tab in &mut self.tabs {
            if let Some(session) = tab.session.take() {
                terminate_session(session);
            }
        }
    }
}

impl Panel {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// 收起面板，不中断任何标签里的 shell。
    pub(super) fn close(&mut self) {
        self.open = false;
    }

    pub(super) fn toggle(&mut self, cwd: &str, waker: Waker) {
        if self.open {
            self.open = false;
            return;
        }
        if cwd.is_empty() {
            return;
        }
        self.open = true;
        if self.cwd != cwd {
            self.stop_and_clear();
            self.cwd = cwd.to_owned();
        }
        self.refresh_cwd_notice();
        if self.tabs.is_empty() {
            self.new_tab(waker);
        }
    }

    fn refresh_cwd_notice(&mut self) {
        if !Path::new(&self.cwd).is_dir() {
            self.notice = Some("当前目录不存在".into());
        } else if self.notice.as_deref() == Some("当前目录不存在") {
            self.notice = None;
        }
    }

    /// 切换会话或关闭所在会话时终止全部标签并清空状态。
    pub(super) fn on_switch(&mut self) {
        self.stop_and_clear();
    }

    pub(super) fn sync(&mut self, cwd: &str) {
        if !self.open {
            return;
        }
        if cwd.is_empty() {
            self.stop_and_clear();
            self.open = false;
            return;
        }
        if self.cwd != cwd {
            self.stop_and_clear();
            self.cwd = cwd.to_owned();
        }
        self.refresh_cwd_notice();
    }

    fn stop_and_clear(&mut self) {
        for tab in &mut self.tabs {
            if let Some(session) = tab.session.take() {
                terminate_session(session);
            }
        }
        self.tabs.clear();
        self.active = 0;
        self.next_number = 1;
        self.notice = None;
        self.input.clear();
        self.close_search();
        self.scroll_end = true;
    }

    pub(super) fn command(&self) -> &str {
        &self.input
    }

    pub(super) fn command_mut(&mut self) -> &mut String {
        &mut self.input
    }

    #[cfg(test)]
    pub(super) fn search(&self) -> &str {
        &self.search
    }

    pub(super) fn search_mut(&mut self) -> &mut String {
        &mut self.search
    }

    pub(super) fn search_active(&self) -> bool {
        !self.search.trim().is_empty()
    }

    pub(super) fn search_case_sensitive(&self) -> bool {
        self.search_case_sensitive
    }

    pub(super) fn search_regex(&self) -> bool {
        self.search_regex
    }

    /// 切换大小写敏感后命中集合随之改变，当前命中退回第一条。
    pub(super) fn toggle_search_case_sensitive(&mut self) {
        self.search_case_sensitive = !self.search_case_sensitive;
        self.reset_search_current();
    }

    /// 切换正则后当前命中退回第一条。
    pub(super) fn toggle_search_regex(&mut self) {
        self.search_regex = !self.search_regex;
        self.reset_search_current();
    }

    pub(super) fn reset_search_current(&mut self) {
        self.search_current = 0;
        self.scroll_current = false;
    }

    /// Esc 只关查找：清空查找词与当前命中，不动标签里的进程。
    pub(super) fn close_search(&mut self) {
        self.search.clear();
        self.reset_search_current();
    }

    /// 回车切到下一命中，末条之后回到第一条；提示界面把当前命中行滚进视口。
    pub(super) fn search_next(&mut self) {
        let matches = self.matches();
        let total = matches.lines.len();
        self.search_current = if total == 0 { 0 } else { (matches.current + 1) % total };
        self.scroll_current = true;
    }

    pub(super) fn take_scroll_current(&mut self) -> bool {
        std::mem::take(&mut self.scroll_current)
    }

    pub(super) fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub(super) fn active_tab(&self) -> usize {
        self.active
    }

    pub(super) fn tab_name(&self, index: usize) -> Option<&str> {
        self.tabs.get(index).map(|tab| tab.name.as_str())
    }

    pub(super) fn status(&self) -> Status {
        self.tabs.get(self.active).map_or(Status::NotStarted, |tab| tab.status)
    }

    pub(super) fn status_label(&self) -> Option<String> {
        Some(match self.status() {
            Status::NotStarted => "未启动".into(),
            Status::Running => "运行中".into(),
            Status::Exited(_) => "已结束".into(),
        })
    }

    pub(super) fn is_running(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(|tab| matches!(tab.status, Status::Running) && tab.session.is_some())
    }

    pub(super) fn output(&self) -> &str {
        self.tabs
            .get(self.active)
            .map_or("", |tab| tab.output_text.as_str())
    }

    pub(super) fn truncated(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|tab| tab.truncated)
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(super) fn take_scroll_end(&mut self) -> bool {
        std::mem::take(&mut self.scroll_end)
    }

    /// 查找命中：默认大小写不敏感、按子串匹配，开启正则后逐行匹配；非法正则在 `invalid` 里就地说明。
    pub(super) fn matches(&self) -> Matches {
        let Some(tab) = self.tabs.get(self.active) else {
            return Matches::default();
        };
        let needle = self.search.trim();
        if needle.is_empty() {
            return Matches::default();
        }
        let searcher = match self.searcher(needle) {
            Ok(searcher) => searcher,
            Err(message) => {
                return Matches { invalid: Some(message), ..Matches::default() };
            }
        };
        let lines: Vec<String> = tab
            .output_text
            .lines()
            .filter(|line| searcher.hit(line))
            .map(str::to_owned)
            .collect();
        let current = self.search_current.min(lines.len().saturating_sub(1));
        Matches { lines, current, invalid: None }
    }

    fn searcher(&self, needle: &str) -> Result<Searcher, String> {
        let fold = !self.search_case_sensitive;
        if self.search_regex {
            return Ok(Searcher::Regex { pattern: Pattern::parse(needle)?, fold });
        }
        Ok(Searcher::Literal {
            needle: if fold { needle.to_lowercase() } else { needle.to_owned() },
            fold,
        })
    }

    #[cfg(test)]
    pub(super) fn visible_output(&self) -> String {
        if self.search.trim().is_empty() {
            return self.output().to_owned();
        }
        self.matches().lines.join("\n")
    }

    #[cfg(test)]
    pub(super) fn search_count(&self) -> usize {
        self.matches().lines.len()
    }

    pub(super) fn select_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
            self.reset_search_current();
            self.scroll_end = true;
        }
    }

    pub(super) fn new_tab(&mut self, waker: Waker) {
        let name = format!("终端 {}", self.next_number);
        self.next_number += 1;
        let index = self.tabs.len();
        self.tabs.push(Tab::new(name));
        self.active = index;
        self.scroll_end = true;
        self.start_tab(index, waker);
    }

    pub(super) fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if let Some(session) = tab.session {
            terminate_session(session);
        }
        let old_active = self.active;
        if index < old_active {
            self.active = old_active - 1;
        } else if index == old_active {
            self.active = old_active.min(self.tabs.len().saturating_sub(1));
        }
        if self.tabs.is_empty() {
            self.active = 0;
            self.next_number = 1;
            self.input.clear();
            self.close_search();
        } else {
            self.active = self.active.min(self.tabs.len() - 1);
        }
        self.scroll_end = true;
    }

    /// 终止当前标签旧 shell 并在同一标签重新启动。
    pub(super) fn restart(&mut self, waker: Waker) {
        if self.tabs.is_empty() {
            self.new_tab(waker);
            return;
        }
        let index = self.active.min(self.tabs.len() - 1);
        self.active = index;
        self.start_tab(index, waker);
    }

    fn start_tab(&mut self, index: usize, waker: Waker) {
        if index >= self.tabs.len() {
            return;
        }
        if let Some(session) = self.tabs[index].session.take() {
            terminate_session(session);
        }
        self.tabs[index].reset_output();
        self.tabs[index].history_pos = None;
        let cwd = self.cwd.clone();
        if cwd.is_empty() || !Path::new(&cwd).is_dir() {
            self.tabs[index].status = Status::NotStarted;
            self.notice = Some("当前目录不存在".into());
            return;
        }
        self.notice = None;
        let mut command = Command::new("/usr/bin/script");
        command
            .args(["-q", "/dev/null", "/bin/sh", "-i"])
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.tabs[index].status = Status::NotStarted;
                self.notice = Some(format!("无法启动 shell：{error}"));
                return;
            }
        };
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (tx, rx) = mpsc::sync_channel(64);
        let out_tx = tx.clone();
        let out_waker = waker.clone();
        let out_reader = thread::spawn(move || forward(stdout, out_tx, out_waker));
        let err_tx = tx.clone();
        let err_waker = waker.clone();
        let err_reader = thread::spawn(move || forward(stderr, err_tx, err_waker));
        let join = thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = out_reader.join();
            let _ = err_reader.join();
            let _ = tx.send(Event::Exit(code));
            waker.wake();
        });
        self.tabs[index].session = Some(Session { pid, stdin, rx, join });
        self.tabs[index].status = Status::Running;
        self.scroll_end = true;
    }

    /// 发送当前输入框内容：空输入忽略，未启动或已结束的标签会自动新建/重启 shell。
    pub(super) fn send(&mut self, waker: Waker) {
        let cmd = self.input.trim().to_owned();
        if cmd.is_empty() {
            return;
        }
        if self.cwd.is_empty() || !Path::new(&self.cwd).is_dir() {
            self.notice = Some("当前目录不存在".into());
            return;
        }
        if self.tabs.is_empty() {
            self.new_tab(waker.clone());
        }
        if self.tabs.is_empty() {
            return;
        }
        let index = self.active.min(self.tabs.len() - 1);
        self.active = index;
        let needs_start = !matches!(self.tabs[index].status, Status::Running)
            || self.tabs[index].session.is_none();
        if needs_start {
            self.start_tab(index, waker);
        }
        let wrote = match self.tabs[index].session.as_mut().and_then(|session| session.stdin.as_mut())
        {
            Some(stdin) => {
                stdin.write_all(cmd.as_bytes()).is_ok()
                    && stdin.write_all(b"\n").is_ok()
                    && stdin.flush().is_ok()
            }
            None => false,
        };
        if !wrote {
            self.notice = Some("无法写入终端输入".into());
            return;
        }
        let tab = &mut self.tabs[index];
        tab.history.push(cmd);
        if tab.history.len() > MAX_HISTORY {
            let drop = tab.history.len() - MAX_HISTORY;
            tab.history.drain(..drop);
        }
        tab.history_pos = None;
        self.input.clear();
        self.notice = None;
        self.scroll_end = true;
    }

    /// 在活动标签执行一段代码（如消息区的代码块）：多行按 `\n` 一次写入 stdin 并补末尾换行，
    /// 未启动则先启动。不弹确认，也不记入输入历史、不改输入框。
    pub(super) fn run_snippet(&mut self, code: &str, waker: Waker) {
        if code.trim().is_empty() {
            return;
        }
        if self.cwd.is_empty() || !Path::new(&self.cwd).is_dir() {
            self.notice = Some("当前目录不存在".into());
            return;
        }
        if self.tabs.is_empty() {
            self.new_tab(waker.clone());
        }
        if self.tabs.is_empty() {
            return;
        }
        let index = self.active.min(self.tabs.len() - 1);
        self.active = index;
        let needs_start = !matches!(self.tabs[index].status, Status::Running)
            || self.tabs[index].session.is_none();
        if needs_start {
            self.start_tab(index, waker);
        }
        let mut payload = code.trim_end_matches(['\n', '\r']).to_owned();
        payload.push('\n');
        let wrote = match self.tabs[index].session.as_mut().and_then(|session| session.stdin.as_mut())
        {
            Some(stdin) => stdin.write_all(payload.as_bytes()).is_ok() && stdin.flush().is_ok(),
            None => false,
        };
        if !wrote {
            self.notice = Some("无法写入终端输入".into());
            return;
        }
        self.notice = None;
        self.scroll_end = true;
    }

    /// 写 ^C 给当前标签前台进程，不关闭 shell。
    pub(super) fn interrupt(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !matches!(tab.status, Status::Running) {
            return;
        }
        if let Some(stdin) = tab.session.as_mut().and_then(|session| session.stdin.as_mut()) {
            let _ = stdin.write_all(&[3]);
            let _ = stdin.flush();
            self.scroll_end = true;
        }
    }

    /// 停止当前标签的 shell 进程组并回收；标签保留并显示已结束。
    pub(super) fn stop(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(session) = tab.session.take() else {
            return;
        };
        terminate_session(session);
        tab.status = Status::Exited(None);
        self.scroll_end = true;
    }

    /// 同一标签内上下翻历史，最多保留最近 50 条。
    pub(super) fn history_step(&mut self, delta: i32) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.history.is_empty() {
            return;
        }
        let len = tab.history.len();
        let next = if delta < 0 {
            match tab.history_pos {
                None => Some(len - 1),
                Some(0) => Some(0),
                Some(index) => Some(index - 1),
            }
        } else {
            match tab.history_pos {
                None => None,
                Some(index) if index + 1 < len => Some(index + 1),
                Some(_) => None,
            }
        };
        tab.history_pos = next;
        let value = next.map(|index| tab.history[index].clone());
        self.input = value.unwrap_or_default();
        self.scroll_end = true;
    }

    /// 收回所有标签的输出与退出结果，不阻塞界面。
    pub(super) fn pump(&mut self) {
        let active = self.active;
        for index in 0..self.tabs.len() {
            let mut events = Vec::new();
            if let Some(session) = self.tabs[index].session.as_ref() {
                loop {
                    match session.rx.try_recv() {
                        Ok(event) => events.push(event),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            events.push(Event::Exit(None));
                            break;
                        }
                    }
                }
            }
            let mut exit = None;
            let mut got_output = false;
            for event in events {
                match event {
                    Event::Output(chunk) => {
                        self.tabs[index].append_output(&chunk);
                        got_output = true;
                    }
                    Event::Exit(code) => exit = Some(code),
                }
            }
            if got_output && index == active {
                self.scroll_end = true;
            }
            if let Some(code) = exit {
                if let Some(session) = self.tabs[index].session.take() {
                    drop(session.stdin);
                    drop(session.rx);
                    let _ = session.join.join();
                }
                self.tabs[index].status = Status::Exited(code);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn active_pid(&self) -> Option<u32> {
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.session.as_ref())
            .map(|session| session.pid)
    }

    #[cfg(test)]
    pub(super) fn active_history(&self) -> &[String] {
        self.tabs.get(self.active).map_or(&[], |tab| tab.history.as_slice())
    }
}

fn terminate_session(mut session: Session) {
    terminate(session.pid);
    drop(session.stdin.take());
    // 丢弃接收端让读流线程从同步通道退出，等待线程回收子进程后返回。
    drop(session.rx);
    let _ = session.join.join();
}

/// 当前查找在当前标签尾部输出上的命中。
#[derive(Default)]
pub(super) struct Matches {
    /// 命中行文本，按输出顺序。
    pub(super) lines: Vec<String>,
    /// 当前命中在 `lines` 里的下标；没有命中时为 0。
    pub(super) current: usize,
    /// 正则无效时的就地警示。
    pub(super) invalid: Option<String>,
}

impl Matches {
    pub(super) fn total(&self) -> usize {
        self.lines.len()
    }

    /// 「当前/总数」里的当前序号，从 1 开始；没有命中时为 0。
    pub(super) fn current_number(&self) -> usize {
        if self.lines.is_empty() { 0 } else { self.current + 1 }
    }
}

enum Searcher {
    Literal { needle: String, fold: bool },
    Regex { pattern: Pattern, fold: bool },
}

impl Searcher {
    fn hit(&self, line: &str) -> bool {
        match self {
            Searcher::Literal { needle, fold } => {
                if *fold { line.to_lowercase().contains(needle) } else { line.contains(needle) }
            }
            Searcher::Regex { pattern, fold } => pattern.is_match(line, *fold),
        }
    }
}

/// 终端查找用的受限正则：字面量、`.`、`^` `$`、字符类 `[...]`、`\d \w \s` 及其反向简写、
/// `*` `+` `?` `{m,n}`、`|` 与 `(...)`（含 `(?:...)`）。不引入额外依赖，只覆盖日志查找的常见写法。
struct Pattern {
    root: Node,
}

enum Node {
    Atom(Atom),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat { node: Box<Node>, min: usize, max: Option<usize> },
}

enum Atom {
    Char(char),
    Any,
    Shorthand(char),
    Class { negated: bool, items: Vec<ClassItem> },
    Start,
    End,
}

enum ClassItem {
    Range(char, char),
    Shorthand(char),
}

enum ClassAtom {
    Char(char),
    Shorthand(char),
}

impl Pattern {
    fn parse(pattern: &str) -> Result<Self, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut at = 0;
        let root = parse_alt(&chars, &mut at)?;
        if chars.get(at) == Some(&')') {
            return Err("多余的右括号".into());
        }
        Ok(Self { root })
    }

    fn is_match(&self, text: &str, fold: bool) -> bool {
        let chars: Vec<char> = text.chars().collect();
        // 步数预算随行长放大，避免病态回溯卡住界面；耗尽时按未命中处理。
        let mut budget = chars.len().saturating_mul(64).saturating_add(4096);
        let anchored = match &self.root {
            Node::Atom(Atom::Start) => true,
            Node::Seq(items) => matches!(items.first(), Some(Node::Atom(Atom::Start))),
            _ => false,
        };
        for start in 0..=chars.len() {
            if !ends(&self.root, &chars, start, fold, &mut budget).is_empty() {
                return true;
            }
            if anchored || budget == 0 {
                break;
            }
        }
        false
    }
}

fn parse_alt(chars: &[char], at: &mut usize) -> Result<Node, String> {
    let mut branches = vec![parse_seq(chars, at)?];
    while chars.get(*at) == Some(&'|') {
        *at += 1;
        branches.push(parse_seq(chars, at)?);
    }
    Ok(if branches.len() == 1 { branches.remove(0) } else { Node::Alt(branches) })
}

fn parse_seq(chars: &[char], at: &mut usize) -> Result<Node, String> {
    let mut items = Vec::new();
    while let Some(&c) = chars.get(*at) {
        if c == '|' || c == ')' {
            break;
        }
        items.push(parse_repeat(chars, at)?);
    }
    Ok(match items.len() {
        0 => Node::Seq(Vec::new()),
        1 => items.remove(0),
        _ => Node::Seq(items),
    })
}

fn parse_repeat(chars: &[char], at: &mut usize) -> Result<Node, String> {
    let mut node = parse_atom(chars, at)?;
    let mut quantified = false;
    loop {
        let (min, max) = match chars.get(*at) {
            Some('*') => {
                *at += 1;
                (0, None)
            }
            Some('+') => {
                *at += 1;
                (1, None)
            }
            Some('?') => {
                *at += 1;
                (0, Some(1))
            }
            Some('{') => match parse_braces(chars, at)? {
                Some(bounds) => bounds,
                None => break,
            },
            _ => break,
        };
        if quantified {
            return Err("量词不能连用".into());
        }
        quantified = true;
        node = Node::Repeat { node: Box::new(node), min, max };
    }
    Ok(node)
}

/// 解析 `{m}`、`{m,}`、`{m,n}`；不是合法量词时不移动位置，交给字面量处理。
fn parse_braces(chars: &[char], at: &mut usize) -> Result<Option<(usize, Option<usize>)>, String> {
    let digits = |at: &mut usize| {
        let start = *at;
        while chars.get(*at).is_some_and(|c| c.is_ascii_digit()) {
            *at += 1;
        }
        chars[start..*at].iter().collect::<String>()
    };
    let mut cursor = *at + 1;
    let min_text = digits(&mut cursor);
    if min_text.is_empty() {
        return Ok(None);
    }
    let mut comma = false;
    let mut max_text = String::new();
    if chars.get(cursor) == Some(&',') {
        comma = true;
        cursor += 1;
        max_text = digits(&mut cursor);
    }
    if chars.get(cursor) != Some(&'}') {
        return Ok(None);
    }
    let min_text = min_text.parse::<usize>().map_err(|_| "量词数字过大".to_owned())?;
    let max = if comma {
        if max_text.is_empty() {
            None
        } else {
            Some(max_text.parse::<usize>().map_err(|_| "量词数字过大".to_owned())?)
        }
    } else {
        Some(min_text)
    };
    if max.is_some_and(|max| min_text > max) {
        return Err("量词范围无效".into());
    }
    *at = cursor + 1;
    Ok(Some((min_text, max)))
}

fn parse_atom(chars: &[char], at: &mut usize) -> Result<Node, String> {
    let c = *chars.get(*at).ok_or_else(|| "表达式不完整".to_owned())?;
    let atom = match c {
        '(' => {
            *at += 1;
            if chars.get(*at) == Some(&'?') {
                if chars.get(*at + 1) == Some(&':') {
                    *at += 2;
                } else {
                    return Err("不支持 (? 开头的分组".into());
                }
            }
            let node = parse_alt(chars, at)?;
            if chars.get(*at) != Some(&')') {
                return Err("缺少右括号".into());
            }
            *at += 1;
            return Ok(node);
        }
        '[' => {
            *at += 1;
            return Ok(Node::Atom(parse_class(chars, at)?));
        }
        '.' => {
            *at += 1;
            Atom::Any
        }
        '^' => {
            *at += 1;
            Atom::Start
        }
        '$' => {
            *at += 1;
            Atom::End
        }
        '\\' => {
            *at += 1;
            let raw = *chars.get(*at).ok_or_else(|| "转义符后缺少字符".to_owned())?;
            *at += 1;
            if matches!(raw, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                Atom::Shorthand(raw)
            } else {
                Atom::Char(unescape(raw))
            }
        }
        '*' | '+' | '?' => return Err("量词前缺少内容".into()),
        other => {
            *at += 1;
            Atom::Char(other)
        }
    };
    Ok(Node::Atom(atom))
}

fn unescape(c: char) -> char {
    match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        other => other,
    }
}

fn class_atom(chars: &[char], at: &mut usize) -> Result<ClassAtom, String> {
    let c = *chars.get(*at).ok_or_else(|| "字符类缺少 ]".to_owned())?;
    *at += 1;
    if c != '\\' {
        return Ok(ClassAtom::Char(c));
    }
    let raw = *chars.get(*at).ok_or_else(|| "转义符后缺少字符".to_owned())?;
    *at += 1;
    Ok(match raw {
        'd' | 'w' | 's' => ClassAtom::Shorthand(raw),
        'D' | 'W' | 'S' => return Err("字符类内不支持反向简写".into()),
        other => ClassAtom::Char(unescape(other)),
    })
}

fn parse_class(chars: &[char], at: &mut usize) -> Result<Atom, String> {
    let mut negated = false;
    if chars.get(*at) == Some(&'^') {
        negated = true;
        *at += 1;
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        let c = *chars.get(*at).ok_or_else(|| "字符类缺少 ]".to_owned())?;
        if c == ']' && !first {
            *at += 1;
            return Ok(Atom::Class { negated, items });
        }
        first = false;
        match class_atom(chars, at)? {
            ClassAtom::Shorthand(kind) => items.push(ClassItem::Shorthand(kind)),
            ClassAtom::Char(low) => {
                // `-` 紧跟 `]` 时按字面量处理。
                let range = chars.get(*at) == Some(&'-')
                    && chars.get(*at + 1).is_some_and(|&next| next != ']');
                if !range {
                    items.push(ClassItem::Range(low, low));
                    continue;
                }
                *at += 1;
                match class_atom(chars, at)? {
                    ClassAtom::Char(high) if high >= low => items.push(ClassItem::Range(low, high)),
                    _ => return Err("字符类区间无效".into()),
                }
            }
        }
    }
}

fn fold_char(c: char, fold: bool) -> char {
    if fold { c.to_lowercase().next().unwrap_or(c) } else { c }
}

fn shorthand_hit(kind: char, c: char) -> bool {
    match kind {
        'd' => c.is_ascii_digit(),
        'D' => !c.is_ascii_digit(),
        'w' => c.is_alphanumeric() || c == '_',
        'W' => !(c.is_alphanumeric() || c == '_'),
        's' => c.is_whitespace(),
        _ => !c.is_whitespace(),
    }
}

fn class_hit(c: char, negated: bool, items: &[ClassItem], fold: bool) -> bool {
    let hit = items.iter().any(|item| match item {
        ClassItem::Range(low, high) => {
            let (low, high, c) = (fold_char(*low, fold), fold_char(*high, fold), fold_char(c, fold));
            low <= c && c <= high
        }
        ClassItem::Shorthand(kind) => shorthand_hit(*kind, c),
    });
    hit != negated
}

/// 列出 `node` 从 `pos` 起所有可能的结束位置；回溯步数受 `budget` 约束。
fn ends(node: &Node, text: &[char], pos: usize, fold: bool, budget: &mut usize) -> Vec<usize> {
    if *budget == 0 {
        return Vec::new();
    }
    *budget -= 1;
    match node {
        Node::Atom(atom) => {
            let after = match atom {
                Atom::Start => (pos == 0).then_some(pos),
                Atom::End => (pos == text.len()).then_some(pos),
                Atom::Any => (pos < text.len()).then_some(pos + 1),
                Atom::Char(expected) => (pos < text.len()
                    && fold_char(text[pos], fold) == fold_char(*expected, fold))
                    .then_some(pos + 1),
                Atom::Shorthand(kind) => {
                    (pos < text.len() && shorthand_hit(*kind, text[pos])).then_some(pos + 1)
                }
                Atom::Class { negated, items } => {
                    (pos < text.len() && class_hit(text[pos], *negated, items, fold)).then_some(pos + 1)
                }
            };
            after.into_iter().collect()
        }
        Node::Seq(items) => {
            let mut positions = vec![pos];
            for item in items {
                let mut next = Vec::new();
                for &p in &positions {
                    next.extend(ends(item, text, p, fold, budget));
                }
                next.sort_unstable();
                next.dedup();
                if next.is_empty() {
                    return next;
                }
                positions = next;
            }
            positions
        }
        Node::Alt(branches) => {
            let mut out = Vec::new();
            for branch in branches {
                out.extend(ends(branch, text, pos, fold, budget));
            }
            out.sort_unstable();
            out.dedup();
            out
        }
        Node::Repeat { node, min, max } => {
            let limit = max.unwrap_or(usize::MAX).min(text.len() + 1);
            let mut out = Vec::new();
            let mut current = vec![pos];
            let mut count = 0;
            loop {
                if count >= *min {
                    out.extend(current.iter().copied());
                }
                if count >= limit {
                    break;
                }
                let mut next = Vec::new();
                for &p in &current {
                    next.extend(ends(node, text, p, fold, budget));
                }
                next.sort_unstable();
                next.dedup();
                count += 1;
                if next.is_empty() {
                    break;
                }
                if next == current {
                    // 该片段可匹配空串：再重复不产生新位置，收尾即可。
                    out.extend(next.iter().copied());
                    break;
                }
                current = next;
            }
            out.sort_unstable();
            out.dedup();
            out
        }
    }
}

/// 只去掉有效 ANSI CSI 序列（SGR、光标等）与孤立 ESC；其余可见字节、换行和制表符原样保留。
/// 无 ESC 时直接借用原缓冲，不额外分配；尾部未完成的 CSI 也整体丢弃，避免后续读块才到达的参数短暂显示为正文。
fn strip_terminal_escapes(raw: &[u8]) -> Cow<'_, [u8]> {
    if !raw.contains(&0x1b) {
        return Cow::Borrowed(raw);
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] != 0x1b {
            out.push(raw[i]);
            i += 1;
            continue;
        }
        i += 1;
        if raw.get(i) != Some(&b'[') {
            continue;
        }
        i += 1;
        // CSI：先参数字节 0x30..=0x3F，再中间字节 0x20..=0x2F，最后终止字节 0x40..=0x7E。
        while i < raw.len() && (0x30..=0x3f).contains(&raw[i]) {
            i += 1;
        }
        while i < raw.len() && (0x20..=0x2f).contains(&raw[i]) {
            i += 1;
        }
        if i < raw.len() && (0x40..=0x7e).contains(&raw[i]) {
            i += 1;
        }
    }
    Cow::Owned(out)
}

fn forward<R: Read>(mut reader: R, tx: SyncSender<Event>, waker: Waker) {
    let mut buffer = [0u8; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(len) => {
                if tx.send(Event::Output(buffer[..len].to_vec())).is_err() {
                    break;
                }
                waker.wake();
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(unix)]
fn terminate(pid: u32) {
    unsafe extern "C" {
        fn killpg(pgrp: i32, sig: i32) -> i32;
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    // SAFETY: 进程组由本轮 `process_group(0)` 建立，组长尚未被 wait 回收前组号不会被复用。
    if unsafe { killpg(pid as i32, SIGKILL) } != 0 {
        // SAFETY: 退回到只杀组长进程，随后由等待线程确保子进程被回收。
        unsafe {
            kill(pid as i32, SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn terminate(_pid: u32) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "doggy-ai-terminal-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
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

    fn noop_waker() -> Waker {
        Waker::new(|| {})
    }

    fn panel_in(dir: &TempDir) -> Panel {
        let mut panel = Panel::default();
        panel.toggle(dir.path(), noop_waker());
        panel
    }

    fn wait_until(panel: &mut Panel, mut done: impl FnMut(&Panel) -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            panel.pump();
            if done(panel) {
                return;
            }
            assert!(
                Instant::now() < until,
                "后台终端超时，状态 {:?}，输出 {:?}",
                panel.status(),
                panel.output()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn send_and_wait(panel: &mut Panel, command: &str, marker: &str) {
        panel.command_mut().clear();
        panel.command_mut().push_str(command);
        panel.send(noop_waker());
        wait_until(panel, |panel| output_has_line(panel.output(), marker));
    }

    fn output_has_line(output: &str, expected: &str) -> bool {
        output.lines().any(|line| line.trim() == expected)
    }

    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: 信号 0 只检查进程是否存在，不发送实际信号。
        unsafe { kill(pid as i32, 0) == 0 }
    }

    #[cfg(unix)]
    fn child_pids(parent: u32) -> Vec<u32> {
        let output = Command::new("/bin/ps")
            .args(["-ax", "-o", "pid=,ppid="])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                let pid: u32 = parts.next()?.parse().ok()?;
                let ppid: u32 = parts.next()?.parse().ok()?;
                (ppid == parent).then_some(pid)
            })
            .collect()
    }

    #[cfg(unix)]
    fn wait_dead(pids: &[u32]) {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if pids.iter().all(|&pid| !process_alive(pid)) {
                return;
            }
            assert!(Instant::now() < until, "进程未回收：{pids:?}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn script_and_shell_pids(panel: &Panel) -> (u32, u32) {
        let script = panel.active_pid().expect("shell 已启动");
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let children = child_pids(script);
            if let Some(&shell) = children.first() {
                return (script, shell);
            }
            assert!(Instant::now() < until, "未找到 script 的 shell 子进程");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn shell_keeps_cwd_state_and_prints_unique_marker() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        assert_eq!(panel.tab_count(), 1);
        assert_eq!(panel.tab_name(0), Some("终端 1"));
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "cd /tmp", "cd /tmp");
        send_and_wait(&mut panel, "pwd; echo PWD_STATE_DONE", "PWD_STATE_DONE");
        assert!(
            output_has_line(panel.output(), "/tmp"),
            "同一 shell 的 cd 状态应保留：{:?}",
            panel.output()
        );
        send_and_wait(&mut panel, "printf 'uniq-mark\\n'; echo MARK_DONE", "MARK_DONE");
        assert!(output_has_line(panel.output(), "uniq-mark"), "{:?}", panel.output());
        send_and_wait(
            &mut panel,
            r"printf '\344\270\255\346\226\207\346\265\213\350\257\225\n'; echo CN_DONE",
            "CN_DONE",
        );
        assert!(panel.output().contains("中文测试"), "伪终端中文输出异常：{:?}", panel.output());
    }

    #[test]
    fn tabs_hold_independent_shells_and_survive_other_tab_close() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        send_and_wait(&mut panel, "cd /tmp; echo TAB1_READY", "TAB1_READY");
        let first_script = panel.active_pid().expect("标签一 shell");
        let first_shell = child_pids(first_script)[0];

        panel.new_tab(noop_waker());
        assert_eq!(panel.tab_count(), 2);
        assert_eq!(panel.tab_name(1), Some("终端 2"));
        assert_eq!(panel.active_tab(), 1);
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "pwd; echo TAB2_READY", "TAB2_READY");
        let second_output = panel.output().to_owned();
        let expected_cwd = fs::canonicalize(dir.path()).unwrap();
        assert!(
            output_has_line(&second_output, expected_cwd.to_str().unwrap()),
            "新标签应从会话目录启动：{second_output:?}"
        );
        assert!(!output_has_line(&second_output, "/tmp"), "标签二不应继承标签一的 cd：{second_output:?}");
        assert!(!second_output.contains("TAB1_READY"), "{second_output:?}");

        panel.select_tab(0);
        assert!(panel.output().contains("TAB1_READY"));
        assert!(panel.output().contains("/tmp"));
        assert_eq!(panel.status(), Status::Running);

        panel.close_tab(0);
        assert_eq!(panel.tab_count(), 1);
        assert_eq!(panel.active_tab(), 0);
        assert_eq!(panel.tab_name(0), Some("终端 2"));
        wait_dead(&[first_script, first_shell]);
        send_and_wait(&mut panel, "printf 'second-still-works\\n'; echo SECOND_DONE", "SECOND_DONE");
        assert!(output_has_line(panel.output(), "second-still-works"), "{:?}", panel.output());
    }

    #[test]
    fn close_last_tab_returns_to_not_started_and_can_start_again() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let (script, shell) = script_and_shell_pids(&panel);
        panel.close_tab(0);
        assert_eq!(panel.tab_count(), 0);
        assert_eq!(panel.status(), Status::NotStarted);
        assert_eq!(panel.status_label().as_deref(), Some("未启动"));
        wait_dead(&[script, shell]);
        panel.new_tab(noop_waker());
        assert_eq!(panel.tab_count(), 1);
        assert_eq!(panel.tab_name(0), Some("终端 1"));
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "echo AGAIN_OK", "AGAIN_OK");
        assert!(panel.output().contains("AGAIN_OK"));
    }

    #[test]
    fn stop_kills_group_and_marks_exited_within_two_seconds() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let (script, shell) = script_and_shell_pids(&panel);
        panel.command_mut().push_str("sleep 5");
        panel.send(noop_waker());
        let started = Instant::now();
        panel.stop();
        assert!(started.elapsed() < Duration::from_secs(2), "停止耗时 {:?}", started.elapsed());
        assert_eq!(panel.status(), Status::Exited(None));
        assert_eq!(panel.status_label().as_deref(), Some("已结束"));
        assert!(!panel.is_running());
        wait_dead(&[script, shell]);

        panel.restart(noop_waker());
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "echo RESTART_OK", "RESTART_OK");
        assert!(panel.output().contains("RESTART_OK"));
    }

    #[test]
    fn exit_marks_tab_exited_and_can_restart() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.command_mut().push_str("exit");
        panel.send(noop_waker());
        wait_until(&mut panel, |panel| matches!(panel.status(), Status::Exited(_)));
        assert_eq!(panel.status_label().as_deref(), Some("已结束"));
        assert!(!panel.is_running());
        panel.restart(noop_waker());
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "echo AFTER_EXIT", "AFTER_EXIT");
        assert!(panel.output().contains("AFTER_EXIT"));
    }

    #[test]
    fn ctrl_c_interrupts_foreground_job_and_keeps_shell() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        // 先用标记行确认 shell 已接手并进入前台 job，再中断；否则 0x03 可能命中壳层自身。
        panel.command_mut().push_str("echo JOB_READY; sleep 30");
        panel.send(noop_waker());
        wait_until(&mut panel, |panel| output_has_line(panel.output(), "JOB_READY"));
        // 标记行由 echo 内建打印，此时 sleep 可能还没成为前台 job；留出启动窗口，避免 ^C 命中壳层。
        thread::sleep(Duration::from_millis(300));
        let started = Instant::now();
        let prompts = panel.output().matches("sh-3.2$").count();
        panel.interrupt();
        // 中断后以新提示符出现作为「shell 已回到可输入状态」的判据。
        wait_until(&mut panel, |panel| {
            panel.output().matches("sh-3.2$").count() > prompts
        });
        assert!(started.elapsed() < Duration::from_secs(3), "Ctrl+C 未及时中断：{:?} 输出 {:?}", started.elapsed(), panel.output());
        // 实测 ^C 之后的第一条输入可能被终端驱动丢掉首字节，先发一条无副作用的牺牲命令再验证 shell 仍可用。
        panel.command_mut().clear();
        panel.command_mut().push_str("echo WARMUP");
        panel.send(noop_waker());
        wait_until(&mut panel, |panel| {
            panel.output().matches("sh-3.2$").count() > prompts + 1
        });
        send_and_wait(&mut panel, "echo AFTER_INT", "AFTER_INT");
        assert_eq!(panel.status(), Status::Running);
        assert!(panel.output().contains("AFTER_INT"));
    }

    #[test]
    fn output_keeps_tail_and_search_filters_without_touching_buffer() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        send_and_wait(
            &mut panel,
            "printf '\\141lpha-one\\n\\141lpha-two\\n\\142eta-out\\n\\147amma-out\\n'; echo ALL_DONE",
            "ALL_DONE",
        );
        let full = panel.output().to_owned();
        for line in ["alpha-one", "alpha-two", "beta-out", "gamma-out"] {
            assert!(output_has_line(&full, line), "{full:?}");
        }
        *panel.search_mut() = "ALPHA".into();
        assert!(panel.search_active());
        assert_eq!(panel.search_count(), 2);
        let filtered = panel.visible_output();
        assert!(filtered.contains("alpha-one") && filtered.contains("alpha-two"), "{filtered:?}");
        assert!(!filtered.contains("beta-out") && !filtered.contains("gamma-out"), "{filtered:?}");
        assert!(panel.output().contains("beta-out"), "搜索不应修改原缓冲");

        *panel.search_mut() = "zzz".into();
        assert_eq!(panel.search_count(), 0);
        assert!(panel.visible_output().is_empty());
        assert!(panel.output().contains("gamma-out"));

        panel.search_mut().clear();
        let restored = panel.visible_output();
        assert!(restored.contains("gamma-out") && restored.contains("beta-out"), "{restored:?}");

        let mut big = panel_in(&dir);
        send_and_wait(
            &mut big,
            "head -c 70000 /dev/zero | tr '\\0' x; echo; echo BIG_DONE",
            "BIG_DONE",
        );
        assert!(big.truncated());
        assert!(big.output().len() <= MAX_OUTPUT + 16, "{}", big.output().len());
    }

    #[test]
    fn terminal_readable_output_strips_csi_and_lone_escape_from_display_and_search() {
        // 使用现有仓库目录，不在测试中新建或删除任何文件。
        let mut panel = Panel::default();
        panel.toggle(env!("CARGO_MANIFEST_DIR"), noop_waker());
        send_and_wait(
            &mut panel,
            r"printf '\033[31m\122ED_B6\033[0m\033[2K\033[1;1H\033\n'; echo B6_MARK_DONE",
            "B6_MARK_DONE",
        );
        let shown = panel.output().to_owned();
        assert!(!shown.contains('\x1b'), "显示仍含 ESC：{shown:?}");
        assert!(output_has_line(&shown, "RED_B6"), "颜色控制码污染正文：{shown:?}");
        *panel.search_mut() = "RED_B6".into();
        assert_eq!(panel.search_count(), 1, "搜索应只命中真实输出：{shown:?}");
    }

    #[test]
    fn terminal_readable_output_handles_split_csi_and_literal_brackets() {
        let mut tab = Tab::new("跨块".into());
        tab.append_output(b"\x1b[3");
        assert_eq!(tab.output_text, "", "未完成的 CSI 参数不得入正文：{:?}", tab.output_text);
        tab.append_output(b"1mRED_B6\x1b[0m\r\n");
        assert_eq!(tab.output_text, "RED_B6\n");
        tab.append_output(b"plain \x1b[1;1Htext [31m\tend\r\n");
        assert_eq!(tab.output_text, "RED_B6\nplain text [31m\tend\n");
        // 中间字节必须在参数之后：非法顺序的 ESC[␠1m 只丢弃 ESC 与中间环节，不得吞掉正文 1m。
        tab.append_output(b"\x1b[ 1mZ\r\n");
        assert_eq!(tab.output_text, "RED_B6\nplain text [31m\tend\n1mZ\n");
    }

    #[test]
    fn history_steps_up_and_down_and_keeps_recent_fifty() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        for i in 0..55 {
            panel.command_mut().clear();
            panel.command_mut().push_str(&format!("echo HIST-{i}"));
            panel.send(noop_waker());
        }
        wait_until(&mut panel, |panel| output_has_line(panel.output(), "HIST-54"));
        assert_eq!(panel.active_history().len(), MAX_HISTORY);
        assert_eq!(panel.active_history()[0], "echo HIST-5");

        panel.command_mut().clear();
        panel.history_step(-1);
        assert_eq!(panel.command(), "echo HIST-54");
        panel.history_step(-1);
        assert_eq!(panel.command(), "echo HIST-53");
        panel.history_step(1);
        assert_eq!(panel.command(), "echo HIST-54");
        panel.history_step(1);
        assert_eq!(panel.command(), "");
        // 历史按标签独立保存。
        panel.new_tab(noop_waker());
        panel.history_step(-1);
        assert_eq!(panel.command(), "");
    }

    #[test]
    fn closing_panel_keeps_shell_and_switch_terminates_all() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let (script1, shell1) = script_and_shell_pids(&panel);
        panel.toggle(dir.path(), noop_waker());
        assert!(!panel.is_open());
        assert_eq!(panel.status(), Status::Running);
        send_and_wait(&mut panel, "printf 'kept\\n'; echo KEPT_DONE", "KEPT_DONE");
        assert!(panel.output().contains("kept"));

        panel.toggle(dir.path(), noop_waker());
        panel.new_tab(noop_waker());
        let (script2, shell2) = script_and_shell_pids(&panel);
        panel.command_mut().push_str("sleep 5");
        panel.send(noop_waker());
        let started = Instant::now();
        panel.on_switch();
        assert!(started.elapsed() < Duration::from_secs(2), "切换会话清理耗时 {:?}", started.elapsed());
        assert_eq!(panel.tab_count(), 0);
        assert_eq!(panel.status(), Status::NotStarted);
        assert!(panel.output().is_empty() && panel.command().is_empty() && panel.search().is_empty());
        wait_dead(&[script1, shell1, script2, shell2]);
    }

    #[test]
    fn run_snippet_executes_multiline_code_without_history() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let history = panel.active_history().len();
        panel.command_mut().push_str("未发送的草稿");
        panel.run_snippet("echo SNIP_ONE\necho SNIP_TWO", noop_waker());
        wait_until(&mut panel, |panel| output_has_line(panel.output(), "SNIP_TWO"));
        let output = panel.output().to_owned();
        assert!(output_has_line(&output, "SNIP_ONE"), "多行第一行应执行：{output:?}");
        assert!(output_has_line(&output, "SNIP_TWO"), "多行第二行应执行：{output:?}");
        assert_eq!(panel.active_history().len(), history, "运行代码块不记入历史");
        assert_eq!(panel.command(), "未发送的草稿", "不改输入框草稿");
        assert!(panel.is_running());
    }

    #[test]
    fn run_snippet_starts_shell_when_not_started() {
        let dir = TempDir::new();
        let mut panel = Panel::default();
        panel.open = true;
        panel.cwd = dir.path().to_owned();
        assert_eq!(panel.status(), Status::NotStarted);
        panel.run_snippet("echo SNIP_FRESH", noop_waker());
        wait_until(&mut panel, |panel| output_has_line(panel.output(), "SNIP_FRESH"));
        assert_eq!(panel.status(), Status::Running);
    }

    #[test]
    fn run_snippet_ignores_blank_code_and_missing_cwd() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.run_snippet("  \n\n", noop_waker());
        assert_eq!(panel.status(), Status::Running);
        assert!(!panel.output().contains("HI"), "空代码不写入终端：{:?}", panel.output());

        let missing = TempDir::new();
        let gone = missing.path.join("missing");
        let mut panel = Panel::default();
        panel.toggle(gone.to_str().unwrap(), noop_waker());
        panel.run_snippet("echo HI", noop_waker());
        assert!(panel.notice().is_some_and(|notice| notice.contains("当前目录不存在")));
        assert_eq!(panel.status(), Status::NotStarted);
    }

    #[test]
    fn drop_terminates_all_shells() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let (script1, shell1) = script_and_shell_pids(&panel);
        panel.new_tab(noop_waker());
        let (script2, shell2) = script_and_shell_pids(&panel);
        drop(panel);
        wait_dead(&[script1, shell1, script2, shell2]);
    }

    #[test]
    fn empty_command_does_not_run_and_missing_cwd_stays_one_line() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.command_mut().push_str("   ");
        panel.send(noop_waker());
        assert_eq!(panel.status(), Status::Running);
        assert!(!panel.output().contains("   \n"));

        let missing = TempDir::new();
        let gone = missing.path.join("missing");
        let mut panel = Panel::default();
        panel.toggle(gone.to_str().unwrap(), noop_waker());
        assert!(panel.notice().is_some_and(|notice| notice.contains("当前目录不存在")));
        panel.command_mut().push_str("echo hi");
        panel.send(noop_waker());
        assert_eq!(panel.status(), Status::NotStarted);
        assert!(!panel.is_running());
        assert!(panel.notice().is_some_and(|notice| notice.contains("当前目录不存在")));
    }

    #[test]
    fn output_line_truncation_keeps_tail_bytes() {
        let mut tab = Tab::new("终端 1".into());
        let mut chunk = vec![b'x'; MAX_OUTPUT + 100];
        chunk[..10].copy_from_slice(b"0123456789");
        tab.append_output(&chunk);
        assert!(tab.truncated);
        assert_eq!(tab.output.len(), MAX_OUTPUT);
        assert_eq!(&tab.output[..10], b"xxxxxxxxxx");
    }

    #[test]
    fn search_options_toggle_case_regex_and_warn_on_invalid_pattern() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        // 命令回显也在输出里，用八进制转义避免回显行自己命中。
        send_and_wait(
            &mut panel,
            r"printf '\101lpha-One\n\141lpha-two\n\142eta\n'; echo OPT_DONE",
            "OPT_DONE",
        );
        *panel.search_mut() = "alpha".into();
        assert_eq!(panel.visible_output(), "Alpha-One\nalpha-two");
        assert_eq!(panel.search_count(), 2, "默认不区分大小写");
        panel.toggle_search_case_sensitive();
        assert!(panel.search_case_sensitive());
        assert_eq!(panel.matches().lines, ["alpha-two"]);
        panel.toggle_search_case_sensitive();
        assert_eq!(panel.matches().total(), 2);

        panel.toggle_search_regex();
        assert!(panel.search_regex());
        *panel.search_mut() = r"^alpha-\w+$".into();
        let folded = panel.matches();
        assert!(folded.invalid.is_none(), "{:?}", folded.invalid);
        assert_eq!(folded.lines, ["Alpha-One", "alpha-two"]);
        panel.toggle_search_case_sensitive();
        assert_eq!(panel.matches().lines, ["alpha-two"], "正则也遵循大小写开关");
        panel.toggle_search_case_sensitive();

        *panel.search_mut() = "(".into();
        let invalid = panel.matches();
        assert_eq!(invalid.total(), 0);
        assert_eq!(invalid.invalid.as_deref(), Some("缺少右括号"));
        panel.toggle_search_regex();
        assert!(panel.matches().invalid.is_none());
    }

    #[test]
    fn search_next_cycles_current_and_close_search_keeps_shell() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        send_and_wait(
            &mut panel,
            r"printf '\150it-1\n\150it-2\n\150it-3\n'; echo CYCLE_DONE",
            "CYCLE_DONE",
        );
        *panel.search_mut() = "hit-".into();
        let matches = panel.matches();
        assert_eq!((matches.current_number(), matches.total()), (1, 3));
        panel.search_next();
        assert_eq!(panel.matches().current_number(), 2);
        assert!(panel.take_scroll_current(), "切命中后应提示滚动到当前行");
        assert!(!panel.take_scroll_current());
        panel.search_next();
        assert_eq!(panel.matches().current_number(), 3);
        panel.search_next();
        assert_eq!(panel.matches().current_number(), 1, "末条之后回到第一条");

        // Esc 只关查找：清空查找词与当前命中，shell 仍在运行且可继续执行。
        panel.close_search();
        assert_eq!(panel.search(), "");
        assert_eq!(panel.matches().total(), 0);
        assert!(panel.is_running());
        send_and_wait(&mut panel, "echo AFTER_SEARCH", "AFTER_SEARCH");
    }
}
