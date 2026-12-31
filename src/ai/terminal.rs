//! AI 页非交互命令面板：单条命令在后台进程组运行，读流线程把输出送回界面。

use cpui::Waker;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};

pub(super) const MAX_OUTPUT: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Running,
    Stopped,
    Finished(Option<i32>),
}

enum Event {
    Output(Vec<u8>),
    Exit(Option<i32>),
}

struct Running {
    pid: u32,
    rx: Receiver<Event>,
    join: JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct Panel {
    open: bool,
    cwd: String,
    input: String,
    status: Status,
    output: Vec<u8>,
    output_text: String,
    truncated: bool,
    notice: Option<String>,
    running: Option<Running>,
    scroll_end: bool,
}

impl Panel {
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// 收起面板，不中断正在运行的命令。
    pub(super) fn close(&mut self) {
        self.open = false;
    }

    pub(super) fn toggle(&mut self, cwd: &str) {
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
    }

    fn refresh_cwd_notice(&mut self) {
        if !Path::new(&self.cwd).is_dir() {
            self.notice = Some("当前目录不存在".into());
        } else if self.notice.as_deref() == Some("当前目录不存在") {
            self.notice = None;
        }
    }

    /// 切换会话时先停止旧命令并清空输出，面板开关沿用原状态。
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
    }

    fn stop_and_clear(&mut self) {
        self.stop();
        self.status = Status::Idle;
        self.output.clear();
        self.output_text.clear();
        self.truncated = false;
        self.notice = None;
        self.input.clear();
        self.scroll_end = true;
    }

    pub(super) fn command(&self) -> &str {
        &self.input
    }

    pub(super) fn command_mut(&mut self) -> &mut String {
        &mut self.input
    }

    #[cfg(test)]
    pub(super) fn status(&self) -> Status {
        self.status
    }

    pub(super) fn status_label(&self) -> Option<String> {
        match self.status {
            Status::Idle => None,
            Status::Running => Some("运行中".into()),
            Status::Stopped => Some("已停止".into()),
            Status::Finished(Some(0)) => Some("已完成".into()),
            Status::Finished(Some(code)) => Some(format!("退出码 {code}")),
            Status::Finished(None) => Some("已终止".into()),
        }
    }

    pub(super) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn output(&self) -> &str {
        &self.output_text
    }

    pub(super) fn truncated(&self) -> bool {
        self.truncated
    }

    pub(super) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub(super) fn take_scroll_end(&mut self) -> bool {
        std::mem::take(&mut self.scroll_end)
    }

    /// 同一时刻只跑一条命令：运行中再次触发直接忽略，空命令不启动。
    pub(super) fn run(&mut self, waker: Waker) {
        if self.running.is_some() {
            return;
        }
        let cmd = self.input.trim().to_owned();
        if cmd.is_empty() {
            return;
        }
        self.notice = None;
        self.output.clear();
        self.output_text.clear();
        self.truncated = false;
        self.scroll_end = true;
        if self.cwd.is_empty() || !Path::new(&self.cwd).is_dir() {
            self.status = Status::Idle;
            self.notice = Some("当前目录不存在".into());
            return;
        }
        let mut command = Command::new("/bin/sh");
        command
            .arg("-lc")
            .arg(&cmd)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.status = Status::Idle;
                self.notice = Some(format!("无法启动 shell：{error}"));
                return;
            }
        };
        let pid = child.id();
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (tx, rx) = mpsc::sync_channel(64);
        let out_waker = waker.clone();
        let out_tx = tx.clone();
        let out_reader = thread::spawn(move || forward(stdout, out_tx, out_waker));
        let err_waker = waker.clone();
        let err_tx = tx.clone();
        let err_reader = thread::spawn(move || forward(stderr, err_tx, err_waker));
        let join = thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = out_reader.join();
            let _ = err_reader.join();
            let _ = tx.send(Event::Exit(code));
            waker.wake();
        });
        self.running = Some(Running { pid, rx, join });
        self.status = Status::Running;
    }

    /// 收回读流线程的输出与退出结果，不阻塞界面。
    pub(super) fn pump(&mut self) {
        let mut exit = None;
        loop {
            let event = match self.running.as_ref() {
                Some(running) => match running.rx.try_recv() {
                    Ok(event) => Some(event),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Event::Exit(None)),
                },
                None => None,
            };
            match event {
                Some(Event::Output(chunk)) => self.append_output(&chunk),
                Some(Event::Exit(code)) => {
                    exit = Some(code);
                    break;
                }
                None => break,
            }
        }
        if let Some(code) = exit
            && let Some(running) = self.running.take()
        {
            let _ = running.join.join();
            self.status = Status::Finished(code);
        }
    }

    /// 停止当前命令：先 kill 整个进程组，再等待后台线程回收子进程。
    pub(super) fn stop(&mut self) {
        let Some(running) = self.running.take() else {
            return;
        };
        terminate(running.pid);
        // 丢弃接收端让读流线程从同步通道退出，等待线程回收子进程后返回。
        drop(running.rx);
        let _ = running.join.join();
        self.status = Status::Stopped;
        self.scroll_end = true;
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
        self.output_text = String::from_utf8_lossy(&self.output).into_owned();
        self.scroll_end = true;
    }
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
        // SAFETY: 退回到只杀组长进程，随后由等待线程 ensure 子进程被回收。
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

    fn panel_in(dir: &TempDir) -> Panel {
        let mut panel = Panel::default();
        panel.toggle(dir.path());
        panel
    }

    fn run_and_wait(panel: &mut Panel, command: &str) -> Status {
        panel.command_mut().clear();
        panel.command_mut().push_str(command);
        panel.run(Waker::new(|| {}));
        wait_until(panel, |panel| matches!(panel.status(), Status::Finished(_)));
        panel.status()
    }

    fn wait_until(panel: &mut Panel, mut done: impl FnMut(&Panel) -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            panel.pump();
            if done(panel) {
                return;
            }
            assert!(Instant::now() < until, "后台命令超时，状态 {:?}", panel.status());
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: 信号 0 只检查进程是否存在，不发送实际信号。
        unsafe { kill(pid as i32, 0) == 0 }
    }

    #[test]
    fn captures_stdout_and_stderr_in_order() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        assert_eq!(run_and_wait(&mut panel, "printf 'stdout-line\\n'"), Status::Finished(Some(0)));
        assert!(panel.output().contains("stdout-line"), "{:?}", panel.output());
        assert!(!panel.truncated());

        let mut panel = panel_in(&dir);
        assert_eq!(run_and_wait(&mut panel, "printf 'stderr-line\\n' >&2"), Status::Finished(Some(0)));
        assert!(panel.output().contains("stderr-line"), "{:?}", panel.output());

        let mut panel = panel_in(&dir);
        assert_eq!(run_and_wait(&mut panel, "printf 'out-1\\n'; printf 'err-1\\n' >&2; printf 'out-2\\n'"), Status::Finished(Some(0)));
        let output = panel.output();
        assert!(output.contains("out-1") && output.contains("err-1") && output.contains("out-2"), "{output:?}");
    }

    #[test]
    fn nonzero_exit_code_is_reported() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let status = run_and_wait(&mut panel, "printf 'bad\\n' >&2; exit 3");
        assert_eq!(status, Status::Finished(Some(3)));
        assert!(panel.status_label().as_deref() == Some("退出码 3"));
        assert!(panel.output().contains("bad"));
    }

    #[test]
    fn output_keeps_tail_and_marks_truncation() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        let status = run_and_wait(&mut panel, "head -c 70000 /dev/zero | tr '\\0' x");
        assert_eq!(status, Status::Finished(Some(0)));
        assert!(panel.truncated());
        assert_eq!(panel.output().len(), MAX_OUTPUT);
        assert!(panel.output().bytes().all(|byte| byte == b'x'));
    }

    #[test]
    fn stop_kills_process_group_within_two_seconds() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.command_mut().push_str("sleep 5");
        panel.run(Waker::new(|| {}));
        let pid = panel.running.as_ref().expect("已启动").pid;
        assert!(panel.is_running());
        let started = Instant::now();
        let mut saw_output = 0;
        while saw_output < 5 && panel.status() == Status::Running {
            panel.pump();
            saw_output += 1;
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(panel.status(), Status::Running);
        panel.stop();
        let elapsed = started.elapsed();
        assert_eq!(panel.status(), Status::Stopped);
        assert_eq!(panel.status_label().as_deref(), Some("已停止"));
        assert!(!panel.is_running());
        assert!(elapsed < Duration::from_secs(2), "停止耗时 {elapsed:?}");
        #[cfg(unix)]
        assert!(!process_alive(pid), "子进程 {pid} 应已被回收");
    }

    #[test]
    fn empty_command_does_not_run() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.command_mut().push_str("   ");
        panel.run(Waker::new(|| {}));
        assert_eq!(panel.status(), Status::Idle);
        assert!(!panel.is_running());
        assert!(panel.output().is_empty());
        assert!(panel.notice().is_none());
    }

    #[test]
    fn missing_cwd_reports_notice_without_spawning() {
        let dir = TempDir::new();
        let missing = dir.path.join("missing");
        let mut panel = Panel::default();
        panel.toggle(missing.to_str().unwrap());
        assert!(panel.notice().is_some_and(|notice| notice.contains("当前目录不存在")));
        panel.command_mut().push_str("echo hi");
        panel.run(Waker::new(|| {}));
        assert_eq!(panel.status(), Status::Idle);
        assert!(!panel.is_running());
        assert!(panel.notice().is_some_and(|notice| notice.contains("当前目录不存在")));
    }

    #[test]
    fn closing_panel_keeps_running_and_switch_stops_and_clears() {
        let dir = TempDir::new();
        let mut panel = panel_in(&dir);
        panel.command_mut().push_str("sleep 0.1; printf 'kept\\n'");
        panel.run(Waker::new(|| {}));
        panel.toggle(dir.path());
        assert!(!panel.is_open());
        wait_until(&mut panel, |panel| panel.status() == Status::Finished(Some(0)));
        assert!(panel.output().contains("kept"));

        panel.toggle(dir.path());
        panel.command_mut().push_str("sleep 5");
        panel.run(Waker::new(|| {}));
        let started = Instant::now();
        panel.on_switch();
        assert!(!panel.is_running());
        assert_eq!(panel.status(), Status::Idle);
        assert!(panel.output().is_empty() && panel.command().is_empty());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
