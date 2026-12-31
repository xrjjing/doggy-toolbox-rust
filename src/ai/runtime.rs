use serde::Deserialize;
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

// 给本机 Pi 默认的 300 秒网络空闲检测和最长 60 秒重试退避留出时间，不限制整轮时长。
const CHAT_IDLE: Duration = Duration::from_secs(360);

pub struct Run {
    child: Child,
    events: mpsc::Receiver<Result<Event, String>>,
    deadline: Instant,
    control: Option<mpsc::Sender<serde_json::Value>>,
    awaiting_approval: bool,
    // 进程结束后再释放临时目录，避免原生 SDK 读写日常会话、登录或项目配置。
    _sandbox: Option<tempfile::TempDir>,
}

/// Codex SDK 只接受配置覆盖项。只读当前服务的连接字段，绝不转发 hooks、插件或登录令牌。
fn codex_config(home: &Path) -> Result<serde_json::Value, String> {
    let text = match std::fs::read_to_string(home.join("config.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err("无法读取 Codex 配置".into()),
    };
    let config = toml_edit::Document::parse(text).map_err(|_| "Codex 配置格式错误")?;
    let name = config
        .get("model_provider")
        .and_then(|v| v.as_str())
        .unwrap_or("openai");
    let provider = config.get("model_providers").and_then(|v| v.get(name));
    let field = |key: &str| provider?.get(key)?.as_str();
    let base = field("base_url").or_else(|| config.get("openai_base_url")?.as_str());
    if (name != "openai" && base.is_none()) || field("wire_api").is_some_and(|v| v != "responses") {
        return Err("Codex 需要有效的 Responses 服务地址".into());
    }
    Ok(serde_json::json!({
        "provider": name, "baseUrl": base, "key": field("experimental_bearer_token"), "envKey": field("env_key"),
        "model": config.get("model").and_then(|v| v.as_str()),
    }))
}

/// 一次发现只返回一份完整列表；超时、异常或缺少结束帧时不展示半份结果。
pub fn list_models(provider: &str) -> mpsc::Receiver<Result<Vec<String>, String>> {
    let (tx, rx) = mpsc::channel();
    let request = serde_json::json!({"provider": provider, "action": "list_models"});
    std::thread::spawn(move || {
        let result = Run::spawn(request, "").and_then(|run| {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut models = Vec::new();
            loop {
                let event = run
                    .events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .map_err(|_| "模型列表读取超时或中断")??;
                match event.kind.as_str() {
                    "model" => models.push(event.text),
                    "done" => return Ok(models),
                    "error" => return Err(event.text),
                    _ => return Err("SDK 模型列表格式不正确".into()),
                }
            }
        });
        let _ = tx.send(result);
    });
    rx
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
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

/// Finder 启动时 PATH 往往只有系统目录，按常见安装位置补齐本机命令搜索范围。
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.is_absolute() {
                dirs.push(dir);
            } else if let Ok(cwd) = std::env::current_dir() {
                dirs.push(cwd.join(dir));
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
    if let Some(home) = dirs::home_dir() {
        extra.push(home.join(".local/bin"));
        extra.push(home.join(".volta/bin"));
        extra.push(home.join(".asdf/shims"));
        extra.push(home.join(".fnm/current/bin"));
        extra.push(home.join(".nvm/current/bin"));
        if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            let mut versions: Vec<_> = versions.filter_map(|entry| entry.ok().map(|e| e.path())).collect();
            versions.sort();
            for version in versions.into_iter().rev() {
                extra.push(version.join("bin"));
            }
        }
    }
    for dir in extra {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn find_command(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().map(|dir| dir.join(name)).find(|path| executable(path))
}

fn local_command_path(name: &str) -> Option<PathBuf> {
    find_command(&search_dirs(), name)
}

fn agent_path_in(provider: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    match provider {
        "pi" | "claude" | "codex" => find_command(dirs, provider),
        _ => None,
    }
}

pub(super) fn local_agent_path(provider: &str) -> Option<PathBuf> {
    agent_path_in(provider, &search_dirs())
}

fn enhanced_path() -> Option<std::ffi::OsString> {
    std::env::join_paths(search_dirs()).ok()
}

fn agent_label(provider: &str) -> &str {
    match provider {
        "pi" => "Pi",
        "claude" => "Claude",
        "codex" => "Codex",
        _ => "Agent",
    }
}

/// 开发态从源码目录读取桥接脚本，打包后从 .app/Contents/Resources/sdk 读取；运行时使用本机 Node.js。
fn bridge_script_path(executable: &Path) -> PathBuf {
    if let Some(macos) = executable.parent().filter(|p| p.ends_with("Contents/MacOS")) {
        macos.with_file_name("Resources").join("sdk/bridge.mjs")
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/bridge.mjs")
    }
}

fn sdk_paths(executable: &Path) -> (PathBuf, PathBuf) {
    (
        local_command_path("node").unwrap_or_else(|| PathBuf::from("node")),
        bridge_script_path(executable),
    )
}

impl Run {
    #[cfg(test)]
    pub fn start(provider: &str, model: &str, prompt: &str, cwd: &str) -> Result<Self, String> {
        Self::start_with_effort(provider, model, prompt, cwd, "")
    }

    /// 强度为空时沿用 SDK 默认值，非空由桥接按提供方校验。
    #[cfg(test)]
    pub fn start_with_effort(
        provider: &str,
        model: &str,
        prompt: &str,
        cwd: &str,
        effort: &str,
    ) -> Result<Self, String> {
        Self::start_with_images(provider, model, prompt, cwd, effort, &[], false)
    }

    /// 路径只作为本轮附件元数据传入 SDK，不拼入提示词。工具必须由调用方显式开启。
    pub fn start_with_images(
        provider: &str,
        model: &str,
        prompt: &str,
        cwd: &str,
        effort: &str,
        images: &[PathBuf],
        tools: bool,
    ) -> Result<Self, String> {
        Self::start_request(provider, model, prompt, cwd, effort, images, tools, "")
    }

    /// 原生导入会话按 agent + session id + 原工作目录恢复，不拼接历史开新会话。
    pub fn start_with_session(
        provider: &str,
        model: &str,
        prompt: &str,
        cwd: &str,
        effort: &str,
        images: &[PathBuf],
        tools: bool,
        session: &str,
    ) -> Result<Self, String> {
        Self::start_request(provider, model, prompt, cwd, effort, images, tools, session)
    }

    fn start_request(
        provider: &str,
        model: &str,
        prompt: &str,
        cwd: &str,
        effort: &str,
        images: &[PathBuf],
        tools: bool,
        session: &str,
    ) -> Result<Self, String> {
        let request = serde_json::json!({
            "provider": provider, "model": model, "prompt": prompt, "effort": effort,
            "images": images, "tools": tools, "project": !cwd.trim().is_empty(),
            "resume": session,
        });
        Self::spawn(request, cwd)
    }

    /// 只通过管道传递用户输入，避免出现在命令行参数。读取和写入都不占用界面线程。
    fn spawn(mut request: serde_json::Value, cwd: &str) -> Result<Self, String> {
        let executable = std::env::current_exe().map_err(|_| "无法定位应用程序")?;
        let (node, bridge) = sdk_paths(&executable);
        if !node.is_absolute() {
            return Err("未找到本机 Node.js 22.19 或更高版本，请先安装".into());
        }
        let provider = request["provider"].as_str().unwrap_or("");
        let discovery = request["action"] == "list_models";
        if matches!(provider, "pi" | "claude" | "codex") && (!discovery || provider == "pi") {
            let path = local_agent_path(provider).ok_or_else(|| {
                format!(
                    "未找到本机 {} 命令，请先安装并确保可执行",
                    agent_label(provider)
                )
            })?;
            request["agentPath"] = serde_json::json!(path);
        }
        let mut command = Command::new(node);
        command.env_remove("NODE_OPTIONS").env_remove("NODE_PATH");
        if let Some(path) = enhanced_path() {
            command.env("PATH", path);
        }
        let dir = tempfile::tempdir().map_err(|_| "无法创建 SDK 临时目录")?;
        request["sandbox"] = serde_json::json!(dir.path());
        let sandbox = Some(dir);
        command
            .arg(bridge)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // Claude、Codex SDK 还会派生子进程，给本轮单独分组，便于超时兜底回收。
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        if !cwd.trim().is_empty() {
            command.current_dir(cwd.trim());
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("请检查 Node 和工作目录：{e}"))?;
        let mut input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, events) = mpsc::channel();
        let (control, messages) = mpsc::channel();
        // 同一写端按序发送请求、审批、取消，避免大段上下文阻塞界面或多条 JSON 交错。
        let write_errors = tx.clone();
        std::thread::spawn(move || {
            if request["provider"] == "codex" && request["action"] != "list_models" {
                let home = std::env::var_os("CODEX_HOME")
                    .map(PathBuf::from)
                    .or_else(|| dirs::home_dir().map(|p| p.join(".codex")));
                match home
                    .ok_or_else(|| "无法定位 Codex 配置".to_string())
                    .and_then(|p| codex_config(&p))
                {
                    Ok(config) => request["codex"] = config,
                    Err(e) => {
                        let _ = write_errors.send(Err(e));
                        return;
                    }
                }
            }
            if writeln!(input, "{request}").is_err() {
                let _ = write_errors.send(Err("无法写入 SDK 请求".into()));
                return;
            }
            // 不能持有事件发送端等取消，否则桥接进程提前退出时读端无法感知断开。
            drop(write_errors);
            for message in messages {
                if writeln!(input, "{message}").is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let event = line.map_err(|e| e.to_string()).and_then(|line| {
                    serde_json::from_str::<Event>(&line).map_err(|_| "SDK 返回格式不正确".into())
                });
                if tx.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            events,
            deadline: Instant::now() + CHAT_IDLE,
            control: Some(control),
            awaiting_approval: false,
            _sandbox: sandbox,
        })
    }
    pub fn poll(&mut self) -> Result<Option<Event>, String> {
        if self.control.is_none() {
            // 停止后冻结已显示的正文，等桥接进程退出；若 SDK 不响应，由 Drop 兜底回收。
            if self.child.try_wait().ok().flatten().is_some() || Instant::now() >= self.deadline {
                return Err("已取消".into());
            }
            return Ok(None);
        }
        match self.events.try_recv() {
            Ok(e) => {
                let event = e?;
                self.deadline = Instant::now() + CHAT_IDLE;
                if event.kind == "approval" {
                    self.awaiting_approval = true;
                }
                Ok(Some(event))
            }
            Err(mpsc::TryRecvError::Empty)
                if !self.awaiting_approval && Instant::now() >= self.deadline =>
            {
                Err(format!(
                    "本机 Agent 连续 {} 分钟无响应，已超时。请检查模型服务和网络。",
                    CHAT_IDLE.as_secs() / 60
                ))
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(_) => Err("本机 Agent 桥接提前退出，请检查 Node.js 和本机命令".into()),
        }
    }
    /// 一次回复只对当前显示的审批生效；重复点击不能授权下一个排队的操作。
    pub fn approve(&mut self, allow: bool) -> Result<(), String> {
        if !self.awaiting_approval {
            return Err("没有待审批的操作".into());
        }
        self.control
            .as_ref()
            .ok_or("请求已取消")?
            .send(serde_json::json!({"approve": allow}))
            .map_err(|_| "SDK 已停止")?;
        self.awaiting_approval = false;
        self.deadline = Instant::now() + CHAT_IDLE;
        Ok(())
    }
    pub fn cancel(&mut self) {
        if let Some(tx) = self.control.take() {
            self.deadline = Instant::now() + Duration::from_secs(3);
            let _ = tx.send(serde_json::json!({"cancel": true}));
        }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            #[cfg(unix)]
            {
                unsafe extern "C" {
                    fn killpg(pgrp: i32, sig: i32) -> i32;
                }
                const SIGKILL: i32 = 9;
                // SAFETY: 组长是尚未回收的本轮 Node 子进程，组号不能被其他进程复用。
                if unsafe { killpg(self.child.id() as i32, SIGKILL) } == 0 {
                    let _ = self.child.wait();
                    return;
                }
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_command(dir: &Path, name: &str, mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn chat_timeout_counts_only_idle_time_outside_approval() {
        let (tx, events) = mpsc::channel();
        let (control, replies) = mpsc::channel();
        let mut run = Run {
            child: Command::new(std::env::current_exe().unwrap())
                .arg("--list")
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
            events,
            deadline: Instant::now(),
            control: Some(control),
            awaiting_approval: false,
            _sandbox: None,
        };
        let mut allow = false;
        // 界面恢复轮询时，先处理已排队的进展，不因窗口休眠误判。
        for kind in ["activity", "delta", "approval", "approval"] {
            run.deadline = Instant::now() - Duration::from_secs(1);
            tx.send(Ok(Event {
                kind: kind.into(),
                text: String::new(),
            }))
            .unwrap();
            assert_eq!(run.poll().unwrap().unwrap().kind, kind);
            assert!(run.deadline > Instant::now() + Duration::from_secs(300));
            if kind == "approval" {
                run.deadline = Instant::now() - Duration::from_secs(1);
                assert!(run.poll().unwrap().is_none());
                run.approve(allow).unwrap();
                assert_eq!(replies.recv().unwrap()["approve"], allow);
                assert!(run.poll().unwrap().is_none());
                allow = !allow;
            }
        }
        run.deadline = Instant::now() - Duration::from_secs(1);
        assert!(run.poll().err().unwrap().contains("超时"));
    }

    #[test]
    fn sdk_runtime_follows_app_location() {
        let app = Path::new("试用目录/狗狗百宝箱.app/Contents");
        assert_eq!(
            bridge_script_path(&app.join("MacOS/doggy-toolbox")),
            app.join("Resources/sdk/bridge.mjs")
        );
        assert_eq!(
            bridge_script_path(Path::new("target/debug/doggy-toolbox")),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/bridge.mjs")
        );
    }

    #[cfg(unix)]
    #[test]
    fn isolated_agent_lookup_finds_only_the_installed_agent() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        let pi = fake_command(dir.path(), "pi", 0o755);
        assert_eq!(agent_path_in("pi", &dirs), Some(pi));
        assert_eq!(agent_path_in("claude", &dirs), None);
        assert_eq!(agent_path_in("codex", &dirs), None);
        let node = fake_command(dir.path(), "node", 0o755);
        assert_eq!(find_command(&dirs, "node"), Some(node));
        assert_eq!(find_command(&dirs, "missing"), None);
    }

    #[cfg(unix)]
    #[test]
    fn isolated_agent_lookup_reports_all_missing() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        for provider in ["pi", "claude", "codex"] {
            assert_eq!(agent_path_in(provider, &dirs), None, "空目录不应解析 {provider}");
        }
        assert_eq!(agent_path_in("unknown", &dirs), None);
        assert_eq!(agent_path_in("", &dirs), None);
    }

    #[cfg(unix)]
    #[test]
    fn isolated_agent_lookup_rejects_non_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = vec![dir.path().to_path_buf()];
        fake_command(dir.path(), "claude", 0o644);
        assert_eq!(agent_path_in("claude", &dirs), None);
    }

    #[test]
    #[ignore = "使用临时 HOME、本机 SDK 和回环 HTTP 服务核查鉴权、图片与审批"]
    fn isolated_sdk_bridge() {
        let root = tempfile::tempdir().unwrap();
        let status = Command::new("node")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/bridge.test.mjs"))
            .current_dir(root.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root.path())
            .env("TMPDIR", root.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    #[ignore = "使用临时 HOME、本机三家 CLI 和回环 HTTP 服务核查原生续聊、工具默认关闭与权限边界"]
    fn isolated_native_resume_bridge() {
        let root = tempfile::tempdir().unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/native-resume.test.mjs");
        let mut command = Command::new("node");
        command
            .arg(script)
            .current_dir(root.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root.path())
            .env("TMPDIR", root.path())
            .stdin(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.spawn().unwrap();
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "原生续聊回环测试失败：{status}");
                return;
            }
            if started.elapsed() >= Duration::from_secs(55) {
                #[cfg(unix)]
                unsafe extern "C" {
                    fn killpg(pgrp: i32, sig: i32) -> i32;
                }
                #[cfg(unix)]
                // SAFETY: 子进程是本轮新建的进程组长，超时后整组回收避免遗留 CLI。
                unsafe {
                    killpg(child.id() as i32, 9);
                }
                let _ = child.kill();
                let _ = child.wait();
                panic!("原生续聊回环测试超过 55 秒");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn vision(provider: &str) {
        let path = PathBuf::from(std::env::var_os("DOGGY_VISION_TEST").expect("缺少合成图路径"));
        let started = Instant::now();
        let mut run = Run::start_with_images(
            provider,
            "",
            "请识别图片上的六位数字。输出格式严格为一行六个 ASCII 数字，不要空格、标点、Markdown 或任何解释。",
            "",
            "",
            &[path],
            false,
        )
        .unwrap_or_else(|_| panic!("{provider} 启动失败"));
        let mut answer = String::new();
        loop {
            let Some(event) = run
                .poll()
                .unwrap_or_else(|_| panic!("{provider} 通信失败或超时"))
            else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            match event.kind.as_str() {
                "delta" => answer.push_str(&event.text),
                "retry" => answer.clear(),
                "approval" | "tool" => panic!("{provider} 未禁用工具"),
                "error" => panic!("{provider} {}", event.text),
                "done" => break,
                _ => (),
            }
        }
        let digits = answer.trim();
        let expected = std::env::var("DOGGY_VISION_EXPECTED").expect("缺少合成图的六位数字");
        assert!(
            digits.len() == 6 && digits.bytes().all(|c| c.is_ascii_digit()),
            "{provider} 未返回六位数字，字符数 {}，预期数字出现 {} 次",
            digits.chars().count(), digits.matches(&expected).count()
        );
        assert_eq!(digits, expected, "{provider} 识别结果与合成图不符");
        println!("{provider} {digits} {:?}", started.elapsed());
    }

    #[test]
    #[ignore = "真实 Pi SDK，须提供合成图 DOGGY_VISION_TEST"]
    fn vision_pi() {
        vision("pi")
    }

    #[test]
    #[ignore = "真实 Claude SDK，须提供合成图 DOGGY_VISION_TEST"]
    fn vision_claude() {
        vision("claude")
    }

    #[test]
    #[ignore = "真实 Codex SDK，须提供合成图 DOGGY_VISION_TEST"]
    fn vision_codex() {
        vision("codex")
    }

    #[test]
    #[ignore = "需在隔离 HOME 下运行，使用本机 Node 和 Pi SDK，不发送对话"]
    fn list_models_and_reject_invalid_effort() {
        let models = list_models("pi").recv().unwrap().unwrap();
        assert!(models.iter().all(|id| {
            id.split_once('/')
                .is_some_and(|(p, m)| !p.is_empty() && !m.is_empty())
        }));
        let unique: std::collections::HashSet<_> = models.iter().collect();
        assert_eq!(unique.len(), models.len());
        for provider in ["claude", "codex"] {
            let result = list_models(provider).recv().unwrap();
            assert!(matches!(result, Err(msg) if msg.contains("手动输入")));
        }
        println!("Pi {} 项，去重、格式和只读发现边界通过", models.len());

        for (provider, effort) in [("pi", "invalid"), ("claude", "minimal"), ("codex", "off")] {
            let run = Run::start_with_effort(provider, "", "测试", "", effort).unwrap();
            let event = run
                .events
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(event.kind, "error");
            assert!(event.text.contains("不支持此思考强度"));
        }
    }

    #[test]
    #[ignore = "需在隔离 HOME 下运行，验证 Pi SDK 初始化期间的取消和退出"]
    fn cancel_model_discovery() {
        let mut run = Run::spawn(
            serde_json::json!({"provider":"pi", "action":"list_models"}),
            "",
        )
        .unwrap();
        run.cancel();
        let event = run
            .events
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(event.kind, "error");
        assert!(event.text.contains("取消"));
        assert!(matches!(
            run.events.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        assert_eq!(run.child.wait().unwrap().code(), Some(1));
    }

    #[test]
    #[ignore = "使用本机 Pi SDK 生成测试文本，收到首段后立即取消"]
    fn cancel_live_pi_after_first_delta() {
        let mut run =
            Run::start("pi", "", "请逐行列出从 1 到 500 的整数和对应的平方值。", "").unwrap();
        let started = Instant::now();
        loop {
            let remaining = Duration::from_secs(45).saturating_sub(started.elapsed());
            let e = run
                .events
                .recv_timeout(remaining)
                .expect("等待首段超时")
                .unwrap();
            assert!(
                !matches!(e.kind.as_str(), "error" | "done"),
                "未收到有效的首段正文"
            );
            if e.kind == "delta" && !e.text.trim().is_empty() {
                break;
            }
        }
        let stop = Instant::now();
        run.cancel();
        // 独立核对桥接返回的取消终帧和系统退出状态，不以 Rust 本地标记判定成功。
        loop {
            let remaining = run.deadline.saturating_duration_since(Instant::now());
            let e = run
                .events
                .recv_timeout(remaining)
                .expect("没有取消回执")
                .unwrap();
            assert_ne!(e.kind, "done");
            if e.kind == "error" {
                assert!(e.text.contains("取消"));
                break;
            }
        }
        while let Ok(event) = run.poll() {
            assert!(event.is_none());
            std::thread::park_timeout(Duration::from_millis(10));
        }
        let status = run.child.try_wait().unwrap().expect("桥接进程仍在运行");
        assert_eq!(status.code(), Some(1));
        println!(
            "Pi 已返回首段和取消回执，进程正常退出，停止耗时 {:?}",
            stop.elapsed()
        );
    }
}
