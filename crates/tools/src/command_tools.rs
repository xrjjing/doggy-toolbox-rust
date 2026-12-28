//! 命令与配置生成类工具：Git、Docker、Docker Service、Docker Swarm、Nginx。
//! 只生成命令 / 配置文本，不执行任何外部命令。
//! 语义对齐参考实现 `core-command-generators.ts`。

use std::collections::HashMap;

use cpui::Ui;
use regex::Regex;

use crate::ui_kit::{self, Snapshot};
use crate::util::shell_quote;

#[derive(Default)]
pub struct State {
    pub git: CommandState,
    pub docker: CommandState,
    pub docker_service: CommandState,
    pub docker_swarm: CommandState,
    pub nginx: NginxState,
}

/// 命令生成面板的通用表单状态。
///
/// 不同场景复用同一份字段，界面按场景给出对应标签：
/// - `primary` / `secondary` / `third` / `fourth`：场景的主参数，含义见各场景界面标签；
/// - `num_a` / `num_b`：数值参数（如 maxCount / depth / tail / replicas）；
/// - `toggles`：布尔开关，顺序由场景界面里的 `toggle_row` 标签决定。
#[derive(Default)]
pub struct CommandState {
    pub scene: usize,
    pub action: usize,
    pub primary: String,
    pub secondary: String,
    pub third: String,
    pub fourth: String,
    pub num_a: String,
    pub num_b: String,
    pub toggles: [bool; 6],
    pub result: String,
    pub extra: String,
    pub error: Option<String>,
}

impl CommandState {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: format!(
                "scene={} action={} primary={} secondary={} third={} fourth={} num_a={} num_b={}",
                self.scene,
                self.action,
                self.primary,
                self.secondary,
                self.third,
                self.fourth,
                self.num_a,
                self.num_b
            ),
            output: self.result.clone(),
            extra: self.extra.clone(),
        }
    }
}

// ===================== 命令结果与公共工具 =====================

/// 生成结果：命令文本、中文说明与风险提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub command: String,
    pub description: String,
    pub warnings: Vec<String>,
}

/// 模板命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateCommand {
    pub name: &'static str,
    pub command: &'static str,
    pub description: &'static str,
    pub category: &'static str,
}

fn build_result(command: String, description: impl Into<String>, warnings: Vec<String>) -> CommandResult {
    CommandResult {
        command,
        description: description.into(),
        warnings,
    }
}

fn push_flag(parts: &mut Vec<String>, enabled: bool, flag: &str) {
    if enabled {
        parts.push(flag.to_string());
    }
}

fn push_option(parts: &mut Vec<String>, flag: &str, value: &str) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    parts.push(format!("{flag} {}", shell_quote(trimmed)));
}

fn push_multi(parts: &mut Vec<String>, flag: &str, values: &[String]) {
    for value in values {
        parts.push(format!("{flag} {}", shell_quote(value)));
    }
}

fn ensure_required(value: &str, field: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{field}不能为空"));
    }
    Ok(trimmed.to_string())
}

fn parse_comma(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

fn parse_ws(value: &str) -> Vec<String> {
    value
        .split_whitespace()
        .map(|item| item.to_string())
        .collect()
}

fn parse_opt_number(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<i64>().ok()
}

/// 风险提示格式化。
pub fn format_warnings(warnings: &[String]) -> String {
    if warnings.is_empty() {
        "无额外提醒".to_string()
    } else {
        warnings
            .iter()
            .map(|item| format!("- {item}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 说明 + 风险提示的组合文本。
pub fn summarize_result(result: &CommandResult) -> String {
    format!(
        "{}\n风险提示:\n{}",
        result.description,
        format_warnings(&result.warnings)
    )
}

// ===================== Git 生成器 =====================

/// 生成 git commit 命令。
pub fn generate_git_commit_command(
    message: &str,
    all: bool,
    amend: bool,
    no_verify: bool,
) -> Result<CommandResult, String> {
    let commit_message = ensure_required(message, "提交消息")?;
    let mut parts = vec!["git commit".to_string()];
    let mut warnings = Vec::new();
    push_flag(&mut parts, all, "-a");
    push_flag(&mut parts, amend, "--amend");
    if no_verify {
        parts.push("--no-verify".to_string());
        warnings.push("已跳过 Git hooks，请确认本地校验不是必须环节".to_string());
    }
    parts.push(format!("-m {}", shell_quote(&commit_message)));
    if amend {
        warnings.push("该命令会改写最新一次提交历史".to_string());
    }
    Ok(build_result(parts.join(" "), "生成 Git commit 命令", warnings))
}

/// 生成 git branch 命令：action 0 create / 1 delete / 2 list / 3 rename / 4 switch。
pub fn generate_git_branch_command(
    action: usize,
    name: &str,
    new_name: &str,
    force: bool,
    remote: bool,
    track: bool,
) -> Result<CommandResult, String> {
    let mut parts = vec!["git".to_string()];
    let mut warnings = Vec::new();
    match action {
        0 => {
            let branch = ensure_required(name, "分支名称")?;
            parts.push("branch".to_string());
            push_flag(&mut parts, track, "--track");
            parts.push(shell_quote(&branch));
            Ok(build_result(parts.join(" "), format!("创建分支 {branch}"), warnings))
        }
        1 => {
            let branch = ensure_required(name, "分支名称")?;
            parts.push("branch".to_string());
            parts.push(if force { "-D" } else { "-d" }.to_string());
            parts.push(shell_quote(&branch));
            warnings.push(
                if force {
                    "强制删除分支会跳过未合并检查"
                } else {
                    "删除前请确认分支改动已经合并"
                }
                .to_string(),
            );
            Ok(build_result(parts.join(" "), format!("删除分支 {branch}"), warnings))
        }
        2 => {
            parts.push("branch".to_string());
            push_flag(&mut parts, remote, "-r");
            Ok(build_result(
                parts.join(" "),
                if remote { "列出远程分支" } else { "列出本地分支" },
                warnings,
            ))
        }
        3 => {
            let old_name = ensure_required(name, "原分支名称")?;
            let new_branch = ensure_required(new_name, "新分支名称")?;
            parts.push("branch".to_string());
            parts.push("-m".to_string());
            parts.push(shell_quote(&old_name));
            parts.push(shell_quote(&new_branch));
            warnings.push("重命名后如果远端已存在同名旧分支，还需要手动同步远端".to_string());
            Ok(build_result(
                parts.join(" "),
                format!("重命名分支 {old_name} -> {new_branch}"),
                warnings,
            ))
        }
        4 => {
            let branch = ensure_required(name, "分支名称")?;
            parts.push("switch".to_string());
            parts.push(shell_quote(&branch));
            Ok(build_result(parts.join(" "), format!("切换到分支 {branch}"), warnings))
        }
        other => Err(format!("不支持的分支操作：{other}")),
    }
}

/// 生成 git log 命令。
#[allow(clippy::too_many_arguments)]
pub fn generate_git_log_command(
    oneline: bool,
    graph: bool,
    max_count: Option<i64>,
    author: &str,
    grep: &str,
) -> Result<CommandResult, String> {
    let mut parts = vec!["git log".to_string()];
    push_flag(&mut parts, oneline, "--oneline");
    push_flag(&mut parts, graph, "--graph");
    if let Some(count) = max_count
        && count > 0
    {
        parts.push(format!("-n {count}"));
    }
    if !author.trim().is_empty() {
        parts.push(format!("--author={}", shell_quote(author.trim())));
    }
    if !grep.trim().is_empty() {
        parts.push(format!("--grep={}", shell_quote(grep.trim())));
    }
    Ok(build_result(parts.join(" "), "查看 Git 提交历史", Vec::new()))
}

/// 生成 git reset 命令：mode 0 soft / 1 mixed / 2 hard。
pub fn generate_git_reset_command(mode: usize, reference: &str) -> Result<CommandResult, String> {
    let mut parts = vec!["git reset".to_string()];
    let mut warnings = Vec::new();
    let (flag, label) = match mode {
        0 => ("--soft", "soft"),
        1 => ("--mixed", "mixed"),
        2 => {
            warnings.push("hard reset 会直接丢弃工作区和暂存区修改".to_string());
            ("--hard", "hard")
        }
        other => return Err(format!("重置模式必须是 soft、mixed 或 hard，收到 {other}")),
    };
    parts.push(flag.to_string());
    if !reference.trim().is_empty() {
        parts.push(shell_quote(reference.trim()));
    }
    Ok(build_result(parts.join(" "), format!("执行 {label} 模式 reset"), warnings))
}

/// 生成 git clone 命令。
pub fn generate_git_clone_command(
    url: &str,
    branch: &str,
    target_dir: &str,
    depth: Option<i64>,
    recursive: bool,
    single_branch: bool,
) -> Result<CommandResult, String> {
    let repo_url = ensure_required(url, "仓库 URL")?;
    let mut parts = vec!["git clone".to_string()];
    let mut warnings = Vec::new();
    if !branch.trim().is_empty() {
        parts.push(format!("-b {}", shell_quote(branch.trim())));
    }
    if let Some(value) = depth
        && value > 0
    {
        parts.push(format!("--depth {value}"));
        warnings.push("浅克隆只保留部分历史，后续某些 Git 操作可能受限".to_string());
    }
    push_flag(&mut parts, single_branch, "--single-branch");
    push_flag(&mut parts, recursive, "--recursive");
    parts.push(shell_quote(&repo_url));
    if !target_dir.trim().is_empty() {
        parts.push(shell_quote(target_dir.trim()));
    }
    Ok(build_result(parts.join(" "), "克隆仓库", warnings))
}

/// 生成 git merge 命令。
pub fn generate_git_merge_command(
    branch: &str,
    no_ff: bool,
    squash: bool,
    message: &str,
) -> Result<CommandResult, String> {
    let target = ensure_required(branch, "要合并的分支")?;
    let mut parts = vec!["git merge".to_string()];
    let mut warnings = Vec::new();
    push_flag(&mut parts, no_ff, "--no-ff");
    if squash {
        parts.push("--squash".to_string());
        warnings.push("squash merge 不会保留原始提交图谱".to_string());
    }
    if !message.trim().is_empty() {
        parts.push(format!("-m {}", shell_quote(message.trim())));
    }
    parts.push(shell_quote(&target));
    Ok(build_result(
        parts.join(" "),
        format!("合并分支 {target}"),
        warnings,
    ))
}

/// 生成 git stash 命令：action 0 save / 1 list / 2 pop / 3 apply / 4 drop / 5 clear。
pub fn generate_git_stash_command(
    action: usize,
    message: &str,
    index: Option<i64>,
    keep_index: bool,
) -> Result<CommandResult, String> {
    let mut parts = vec!["git stash".to_string()];
    let mut warnings = Vec::new();
    match action {
        0 => {
            parts.push("push".to_string());
            push_flag(&mut parts, keep_index, "--keep-index");
            if !message.trim().is_empty() {
                parts.push(format!("-m {}", shell_quote(message.trim())));
            }
            Ok(build_result(parts.join(" "), "暂存当前工作区", warnings))
        }
        1 => {
            parts.push("list".to_string());
            Ok(build_result(parts.join(" "), "查看 stash 列表", warnings))
        }
        2..=4 => {
            let label = ["pop", "apply", "drop"][action - 2];
            parts.push(label.to_string());
            if let Some(value) = index {
                parts.push(format!("stash@{{{value}}}"));
            }
            if action == 4 {
                warnings.push("drop 会删除指定 stash，请确认不再需要该暂存内容".to_string());
            }
            Ok(build_result(parts.join(" "), format!("执行 stash {label}"), warnings))
        }
        5 => {
            parts.push("clear".to_string());
            warnings.push("clear 会清空全部 stash 记录".to_string());
            Ok(build_result(parts.join(" "), "清空所有 stash", warnings))
        }
        other => Err(format!("不支持的 stash 操作：{other}")),
    }
}

/// 生成 git rebase 命令。
pub fn generate_git_rebase_command(
    branch: &str,
    interactive: bool,
    onto: &str,
) -> Result<CommandResult, String> {
    let target = ensure_required(branch, "变基目标分支")?;
    let mut parts = vec!["git rebase".to_string()];
    let warnings = vec!["rebase 会改写提交历史，推送前请确认团队协作约束".to_string()];
    push_flag(&mut parts, interactive, "-i");
    if !onto.trim().is_empty() {
        parts.push(format!("--onto {}", shell_quote(onto.trim())));
    }
    parts.push(shell_quote(&target));
    Ok(build_result(
        parts.join(" "),
        format!("变基到 {target}"),
        warnings,
    ))
}

/// 生成 git cherry-pick 命令。
pub fn generate_git_cherry_pick_command(
    commits: &str,
    no_commit: bool,
    edit: bool,
    signoff: bool,
    mainline: Option<i64>,
) -> Result<CommandResult, String> {
    let commit_text = ensure_required(commits, "提交哈希")?;
    let mut parts = vec!["git cherry-pick".to_string()];
    let mut warnings = Vec::new();
    push_flag(&mut parts, no_commit, "-n");
    push_flag(&mut parts, edit, "-e");
    push_flag(&mut parts, signoff, "-s");
    if let Some(value) = mainline
        && value > 0
    {
        parts.push(format!("-m {value}"));
    }
    parts.push(commit_text.clone());
    if parse_ws(&commit_text).len() > 1 {
        warnings.push("本次会连续挑选多个提交，遇到冲突需要逐个处理".to_string());
    }
    Ok(build_result(parts.join(" "), "执行 cherry-pick", warnings))
}

/// 生成 git tag 命令：action 0 create / 1 delete / 2 push / 3 list。
pub fn generate_git_tag_command(
    action: usize,
    tag_name: &str,
    annotate: bool,
    message: &str,
    remote: &str,
    force: bool,
) -> Result<CommandResult, String> {
    let mut warnings = Vec::new();
    if action == 3 {
        return Ok(build_result(
            "git tag --list".to_string(),
            "列出全部标签",
            warnings,
        ));
    }
    let tag = ensure_required(tag_name, "标签名称")?;
    match action {
        0 => {
            if annotate && !message.trim().is_empty() {
                Ok(build_result(
                    format!(
                        "git tag -a {} -m {}",
                        shell_quote(&tag),
                        shell_quote(message.trim())
                    ),
                    format!("创建附注标签 {tag}"),
                    warnings,
                ))
            } else {
                Ok(build_result(
                    format!("git tag {}", shell_quote(&tag)),
                    format!("创建轻量标签 {tag}"),
                    warnings,
                ))
            }
        }
        1 => {
            warnings.push("这只会删除本地标签，远端标签需要额外处理".to_string());
            Ok(build_result(
                format!("git tag -d {}", shell_quote(&tag)),
                format!("删除本地标签 {tag}"),
                warnings,
            ))
        }
        2 => {
            let remote_name = if remote.trim().is_empty() { "origin" } else { remote.trim() };
            let force_part = if force { " -f" } else { "" };
            if force {
                warnings.push("强制推送标签可能覆盖远端同名标签".to_string());
            }
            Ok(build_result(
                format!(
                    "git push{force_part} {} {}",
                    shell_quote(remote_name),
                    shell_quote(&tag)
                ),
                format!("推送标签 {tag}"),
                warnings,
            ))
        }
        other => Err(format!("不支持的标签操作：{other}")),
    }
}

/// 生成 git remote 命令：action 0 add / 1 set-url / 2 remove / 3 show / 4 rename。
pub fn generate_git_remote_command(
    action: usize,
    name: &str,
    value: &str,
) -> Result<CommandResult, String> {
    let remote_name = if name.trim().is_empty() { "origin" } else { name.trim() };
    let mut warnings = Vec::new();
    match action {
        0 => {
            let url = ensure_required(value, "远程仓库 URL")?;
            Ok(build_result(
                format!(
                    "git remote add {} {}",
                    shell_quote(remote_name),
                    shell_quote(&url)
                ),
                format!("添加远程仓库 {remote_name}"),
                warnings,
            ))
        }
        1 => {
            let url = ensure_required(value, "新 URL")?;
            warnings.push("修改远端地址后，已有 CI 或脚本配置可能也要同步".to_string());
            Ok(build_result(
                format!(
                    "git remote set-url {} {}",
                    shell_quote(remote_name),
                    shell_quote(&url)
                ),
                format!("修改远程仓库 {remote_name} 地址"),
                warnings,
            ))
        }
        2 => {
            warnings.push("删除 remote 只影响本地仓库配置，不会删除远端真实仓库".to_string());
            Ok(build_result(
                format!("git remote remove {}", shell_quote(remote_name)),
                format!("删除远程仓库 {remote_name}"),
                warnings,
            ))
        }
        3 => Ok(build_result(
            format!("git remote show {}", shell_quote(remote_name)),
            format!("查看远程仓库 {remote_name}"),
            warnings,
        )),
        4 => {
            let new_name = ensure_required(value, "新远程仓库名称")?;
            Ok(build_result(
                format!(
                    "git remote rename {} {}",
                    shell_quote(remote_name),
                    shell_quote(&new_name)
                ),
                format!("重命名远程仓库 {remote_name} -> {new_name}"),
                warnings,
            ))
        }
        other => Err(format!("不支持的远程操作：{other}")),
    }
}

/// 生成 git revert 命令。
pub fn generate_git_revert_command(
    commits: &str,
    no_commit: bool,
    no_edit: bool,
    edit: bool,
    mainline: Option<i64>,
) -> Result<CommandResult, String> {
    let commit_text = ensure_required(commits, "提交哈希")?;
    let mut parts = vec!["git revert".to_string()];
    push_flag(&mut parts, no_commit, "-n");
    if no_edit {
        parts.push("--no-edit".to_string());
    } else {
        push_flag(&mut parts, edit, "-e");
    }
    if let Some(value) = mainline
        && value > 0
    {
        parts.push(format!("-m {value}"));
    }
    parts.push(commit_text);
    let warnings = vec!["revert 会额外生成反向提交，不会直接抹掉原历史".to_string()];
    Ok(build_result(parts.join(" "), "撤销指定提交", warnings))
}

/// Git 常用命令模板。
pub fn get_git_command_templates() -> Vec<TemplateCommand> {
    vec![
        TemplateCommand {
            name: "初始化仓库",
            command: "git init",
            description: "在当前目录初始化 Git 仓库",
            category: "基础",
        },
        TemplateCommand {
            name: "查看状态",
            command: "git status",
            description: "查看工作区和暂存区状态",
            category: "基础",
        },
        TemplateCommand {
            name: "添加所有修改",
            command: "git add .",
            description: "把当前目录修改加入暂存区",
            category: "基础",
        },
        TemplateCommand {
            name: "推送主分支",
            command: "git push origin main",
            description: "把 main 推送到 origin",
            category: "远程",
        },
        TemplateCommand {
            name: "拉取最新代码",
            command: "git pull --rebase",
            description: "先更新远端再做 rebase",
            category: "远程",
        },
        TemplateCommand {
            name: "查看远端",
            command: "git remote -v",
            description: "列出远端仓库地址",
            category: "远程",
        },
        TemplateCommand {
            name: "清理未跟踪文件",
            command: "git clean -fd",
            description: "删除未跟踪文件和目录",
            category: "清理",
        },
        TemplateCommand {
            name: "查看提交详情",
            command: "git show HEAD",
            description: "查看当前提交详情",
            category: "排查",
        },
    ]
}

// ===================== Docker 生成器 =====================

/// 生成 docker run 命令。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_run_command(
    image: &str,
    detach: bool,
    interactive: bool,
    rm: bool,
    privileged: bool,
    name: &str,
    network: &str,
    restart: &str,
    ports: &[String],
    volumes: &[String],
    env: &[String],
    command: &str,
) -> Result<CommandResult, String> {
    let target_image = ensure_required(image, "镜像名称")?;
    let mut parts = vec!["docker run".to_string()];
    let mut warnings = Vec::new();
    push_flag(&mut parts, detach, "-d");
    push_flag(&mut parts, interactive, "-it");
    push_flag(&mut parts, rm, "--rm");
    if privileged {
        parts.push("--privileged".to_string());
        warnings.push("privileged 会给容器较高宿主机权限".to_string());
    }
    push_option(&mut parts, "--name", name);
    push_option(&mut parts, "--network", network);
    push_option(&mut parts, "--restart", restart);
    push_multi(&mut parts, "-p", ports);
    push_multi(&mut parts, "-v", volumes);
    push_multi(&mut parts, "-e", env);
    parts.push(shell_quote(&target_image));
    if !command.trim().is_empty() {
        parts.push(command.trim().to_string());
    }
    Ok(build_result(
        parts.join(" "),
        format!("运行容器镜像 {target_image}"),
        warnings,
    ))
}

/// 生成 docker build 命令。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_build_command(
    path: &str,
    tag: &str,
    file: &str,
    build_args: &[String],
    no_cache: bool,
    pull: bool,
    target: &str,
    platform: &str,
) -> Result<CommandResult, String> {
    let build_path = ensure_required(path, "构建路径")?;
    let mut parts = vec!["docker build".to_string()];
    let mut warnings = Vec::new();
    push_option(&mut parts, "-t", tag);
    push_option(&mut parts, "-f", file);
    push_flag(&mut parts, no_cache, "--no-cache");
    push_flag(&mut parts, pull, "--pull");
    parts.push("--rm".to_string());
    push_option(&mut parts, "--target", target);
    push_option(&mut parts, "--platform", platform);
    push_multi(&mut parts, "--build-arg", build_args);
    parts.push(shell_quote(&build_path));
    if no_cache {
        warnings.push("禁用缓存会拉长构建时间".to_string());
    }
    Ok(build_result(
        parts.join(" "),
        format!("构建镜像上下文 {build_path}"),
        warnings,
    ))
}

/// 生成 docker compose 命令：action 0 up / 1 down / 2 start / 3 stop / 4 restart /
/// 5 ps / 6 logs / 7 build / 8 pull / 9 exec。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_compose_command(
    action: usize,
    file: &str,
    project_name: &str,
    services: &[String],
    detach: bool,
    build: bool,
    volumes: bool,
    remove_orphans: bool,
    follow: bool,
    tail: Option<i64>,
) -> Result<CommandResult, String> {
    let actions = [
        "up", "down", "start", "stop", "restart", "ps", "logs", "build", "pull", "exec",
    ];
    let action_name = *actions
        .get(action)
        .ok_or_else(|| format!("不支持的 compose 操作：{action}"))?;
    let mut parts = vec!["docker compose".to_string()];
    let mut warnings = Vec::new();
    push_option(&mut parts, "-f", file);
    push_option(&mut parts, "-p", project_name);
    parts.push(action_name.to_string());
    match action_name {
        "up" => {
            push_flag(&mut parts, detach, "-d");
            push_flag(&mut parts, build, "--build");
            push_flag(&mut parts, remove_orphans, "--remove-orphans");
        }
        "down" => {
            push_flag(&mut parts, volumes, "-v");
            push_flag(&mut parts, remove_orphans, "--remove-orphans");
            if volumes {
                warnings.push("down -v 会把关联卷一并删除".to_string());
            }
        }
        "logs" => {
            push_flag(&mut parts, follow, "-f");
            if let Some(value) = tail
                && value >= 0
            {
                parts.push(format!("--tail {value}"));
            }
        }
        _ => {}
    }
    for service in services {
        parts.push(shell_quote(service));
    }
    Ok(build_result(
        parts.join(" "),
        format!("执行 docker compose {action_name}"),
        warnings,
    ))
}

/// 生成 docker exec 命令。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_exec_command(
    container: &str,
    command: &str,
    interactive: bool,
    detach: bool,
    user: &str,
    workdir: &str,
    env: &[String],
) -> Result<CommandResult, String> {
    let target = ensure_required(container, "容器名称")?;
    let exec_command = ensure_required(command, "执行命令")?;
    let mut parts = vec!["docker exec".to_string()];
    push_flag(&mut parts, interactive, "-it");
    push_flag(&mut parts, detach, "-d");
    push_option(&mut parts, "-u", user);
    push_option(&mut parts, "-w", workdir);
    push_multi(&mut parts, "-e", env);
    parts.push(shell_quote(&target));
    parts.push(exec_command.clone());
    Ok(build_result(
        parts.join(" "),
        format!("在容器 {target} 中执行命令"),
        Vec::new(),
    ))
}

/// 生成 docker logs 命令。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_logs_command(
    container: &str,
    follow: bool,
    tail: Option<i64>,
    timestamps: bool,
    since: &str,
    until: &str,
) -> Result<CommandResult, String> {
    let target = ensure_required(container, "容器名称")?;
    let mut parts = vec!["docker logs".to_string()];
    push_flag(&mut parts, follow, "-f");
    push_flag(&mut parts, timestamps, "-t");
    if let Some(value) = tail
        && value >= 0
    {
        parts.push(format!("--tail {value}"));
    }
    push_option(&mut parts, "--since", since);
    push_option(&mut parts, "--until", until);
    parts.push(shell_quote(&target));
    Ok(build_result(
        parts.join(" "),
        format!("查看容器 {target} 日志"),
        Vec::new(),
    ))
}

/// 生成 docker ps 命令。
pub fn generate_docker_ps_command(
    all: bool,
    quiet: bool,
    size: bool,
    filter: &str,
    format: &str,
) -> Result<CommandResult, String> {
    let mut parts = vec!["docker ps".to_string()];
    push_flag(&mut parts, all, "-a");
    push_flag(&mut parts, quiet, "-q");
    push_flag(&mut parts, size, "-s");
    push_option(&mut parts, "--filter", filter);
    push_option(&mut parts, "--format", format);
    Ok(build_result(parts.join(" "), "列出容器", Vec::new()))
}

/// 生成 docker images 命令。
pub fn generate_docker_images_command(
    all: bool,
    quiet: bool,
    digests: bool,
    filter: &str,
    format: &str,
) -> Result<CommandResult, String> {
    let mut parts = vec!["docker images".to_string()];
    push_flag(&mut parts, all, "-a");
    push_flag(&mut parts, quiet, "-q");
    push_flag(&mut parts, digests, "--digests");
    push_option(&mut parts, "--filter", filter);
    push_option(&mut parts, "--format", format);
    Ok(build_result(parts.join(" "), "列出镜像", Vec::new()))
}

/// 生成容器操作命令：action 0 stop / 1 start / 2 restart / 3 rm。
pub fn generate_docker_container_command(
    action: usize,
    containers: &[String],
    force: bool,
    volumes: bool,
    time: Option<i64>,
) -> Result<CommandResult, String> {
    let actions = ["stop", "start", "restart", "rm"];
    let action_name = *actions
        .get(action)
        .ok_or_else(|| format!("不支持的容器操作：{action}"))?;
    if containers.is_empty() {
        return Err("至少提供一个容器名称".to_string());
    }
    let mut parts = vec![format!("docker {action_name}")];
    let mut warnings = Vec::new();
    if action_name == "rm" {
        push_flag(&mut parts, force, "-f");
        push_flag(&mut parts, volumes, "-v");
        warnings.push("删除容器前请确认内部数据是否已经持久化".to_string());
    }
    if action_name == "stop"
        && let Some(value) = time
    {
        parts.push(format!("-t {value}"));
    }
    for container in containers {
        parts.push(shell_quote(container));
    }
    Ok(build_result(
        parts.join(" "),
        format!("容器 {action_name}（容器{} 项）", containers.len()),
        warnings,
    ))
}

/// 生成 docker network 命令：action 0 create / 1 ls / 2 rm / 3 inspect / 4 connect /
/// 5 disconnect / 6 prune。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_network_command(
    action: usize,
    name: &str,
    driver: &str,
    subnet: &str,
    gateway: &str,
    internal: bool,
    attachable: bool,
    container: &str,
    ip: &str,
    alias: &str,
    force: bool,
) -> Result<CommandResult, String> {
    let mut warnings = Vec::new();
    match action {
        0 => {
            let network_name = ensure_required(name, "网络名称")?;
            let mut parts = vec!["docker network create".to_string()];
            push_option(&mut parts, "-d", driver);
            push_option(&mut parts, "--subnet", subnet);
            push_option(&mut parts, "--gateway", gateway);
            push_flag(&mut parts, internal, "--internal");
            push_flag(&mut parts, attachable, "--attachable");
            parts.push(shell_quote(&network_name));
            Ok(build_result(
                parts.join(" "),
                format!("创建网络 {network_name}"),
                warnings,
            ))
        }
        1 => Ok(build_result(
            "docker network ls".to_string(),
            "列出网络",
            warnings,
        )),
        2 => {
            let network_name = ensure_required(name, "网络名称")?;
            warnings.push("删除网络前请确认没有容器仍在使用".to_string());
            Ok(build_result(
                format!("docker network rm {}", shell_quote(&network_name)),
                format!("删除网络 {network_name}"),
                warnings,
            ))
        }
        3 => {
            let network_name = ensure_required(name, "网络名称")?;
            Ok(build_result(
                format!("docker network inspect {}", shell_quote(&network_name)),
                format!("查看网络 {network_name}"),
                warnings,
            ))
        }
        4 => {
            let network_name = ensure_required(name, "网络名称")?;
            let target = ensure_required(container, "容器名称")?;
            let mut parts = vec!["docker network connect".to_string()];
            push_option(&mut parts, "--ip", ip);
            push_option(&mut parts, "--alias", alias);
            parts.push(shell_quote(&network_name));
            parts.push(shell_quote(&target));
            Ok(build_result(
                parts.join(" "),
                format!("连接容器 {target} 到网络 {network_name}"),
                warnings,
            ))
        }
        5 => {
            let network_name = ensure_required(name, "网络名称")?;
            let target = ensure_required(container, "容器名称")?;
            let mut parts = vec!["docker network disconnect".to_string()];
            push_flag(&mut parts, force, "-f");
            parts.push(shell_quote(&network_name));
            parts.push(shell_quote(&target));
            Ok(build_result(
                parts.join(" "),
                format!("断开容器 {target} 与网络 {network_name}"),
                warnings,
            ))
        }
        6 => {
            warnings.push("prune 会清理全部未使用网络".to_string());
            Ok(build_result(
                "docker network prune -f".to_string(),
                "清理未使用网络",
                warnings,
            ))
        }
        other => Err(format!("不支持的网络操作：{other}")),
    }
}

/// 生成 docker volume 命令：action 0 create / 1 ls / 2 rm / 3 inspect / 4 prune。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_volume_command(
    action: usize,
    name: &str,
    driver: &str,
    labels: &[String],
    opts: &[String],
    filter: &str,
    quiet: bool,
    all: bool,
) -> Result<CommandResult, String> {
    let mut warnings = Vec::new();
    match action {
        0 => {
            let volume_name = ensure_required(name, "卷名称")?;
            let mut parts = vec!["docker volume create".to_string()];
            push_option(&mut parts, "-d", driver);
            push_multi(&mut parts, "--label", labels);
            push_multi(&mut parts, "-o", opts);
            parts.push(shell_quote(&volume_name));
            Ok(build_result(
                parts.join(" "),
                format!("创建卷 {volume_name}"),
                warnings,
            ))
        }
        1 => {
            let mut parts = vec!["docker volume ls".to_string()];
            push_option(&mut parts, "--filter", filter);
            push_flag(&mut parts, quiet, "-q");
            Ok(build_result(parts.join(" "), "列出卷", warnings))
        }
        2 => {
            let volume_name = ensure_required(name, "卷名称")?;
            warnings.push("删除卷前请确认数据已备份".to_string());
            Ok(build_result(
                format!("docker volume rm {}", shell_quote(&volume_name)),
                format!("删除卷 {volume_name}"),
                warnings,
            ))
        }
        3 => {
            let volume_name = ensure_required(name, "卷名称")?;
            Ok(build_result(
                format!("docker volume inspect {}", shell_quote(&volume_name)),
                format!("查看卷 {volume_name}"),
                warnings,
            ))
        }
        4 => {
            let mut parts = vec!["docker volume prune -f".to_string()];
            push_flag(&mut parts, all, "-a");
            warnings.push("prune 会清理全部未使用卷".to_string());
            Ok(build_result(parts.join(" "), "清理未使用卷", warnings))
        }
        other => Err(format!("不支持的卷操作：{other}")),
    }
}

/// 生成 docker system prune 命令。
pub fn generate_docker_prune_command(
    force: bool,
    all: bool,
    volumes: bool,
    filter: &str,
) -> Result<CommandResult, String> {
    let mut parts = vec!["docker system prune".to_string()];
    let warnings = vec!["该命令会清理未使用资源，请确认当前宿主机没有待保留对象".to_string()];
    push_flag(&mut parts, force, "-f");
    push_flag(&mut parts, all, "-a");
    push_flag(&mut parts, volumes, "--volumes");
    push_option(&mut parts, "--filter", filter);
    Ok(build_result(parts.join(" "), "清理 Docker 系统资源", warnings))
}

/// 生成 docker cp 命令。
pub fn generate_docker_cp_command(
    source: &str,
    dest: &str,
    archive: bool,
    follow_link: bool,
) -> Result<CommandResult, String> {
    let from = ensure_required(source, "源路径")?;
    let to = ensure_required(dest, "目标路径")?;
    let mut parts = vec!["docker cp".to_string()];
    let mut warnings = Vec::new();
    push_flag(&mut parts, archive, "-a");
    push_flag(&mut parts, follow_link, "-L");
    parts.push(shell_quote(&from));
    parts.push(shell_quote(&to));
    if !from.contains(':') && to.contains(':') {
        warnings.push("正在复制到容器，请确认目标目录权限".to_string());
    } else if from.contains(':') && !to.contains(':') {
        warnings.push("正在从容器导出文件，请确认宿主机目标路径存在".to_string());
    }
    Ok(build_result(parts.join(" "), "复制容器与宿主机文件", warnings))
}

/// Docker 常用命令模板。
pub fn get_docker_command_templates() -> Vec<TemplateCommand> {
    vec![
        TemplateCommand {
            name: "运行 Nginx",
            command: "docker run -d --name nginx -p 80:80 nginx:alpine",
            description: "启动一个轻量 Nginx 容器",
            category: "常用服务",
        },
        TemplateCommand {
            name: "运行 Redis",
            command: "docker run -d --name redis -p 6379:6379 redis:alpine",
            description: "启动 Redis 服务",
            category: "常用服务",
        },
        TemplateCommand {
            name: "进入容器 Shell",
            command: "docker exec -it CONTAINER /bin/sh",
            description: "以交互方式进入容器",
            category: "调试",
        },
        TemplateCommand {
            name: "实时查看日志",
            command: "docker logs -f --tail 100 CONTAINER",
            description: "跟随查看最近 100 行日志",
            category: "调试",
        },
        TemplateCommand {
            name: "清理未使用资源",
            command: "docker system prune -f",
            description: "清理未使用的容器、网络和镜像缓存",
            category: "清理",
        },
    ]
}

// ===================== Docker Service 生成器 =====================

/// Docker Service create 参数集合。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_service_create_command(
    image: &str,
    name: &str,
    replicas: Option<i64>,
    publish: &[String],
    networks: &[String],
    endpoint_mode: &str,
    memory_limit: &str,
    mounts: &[String],
) -> Result<CommandResult, String> {
    let target_image = ensure_required(image, "镜像名称")?;
    let service_name = ensure_required(name, "服务名称")?;
    let mut parts = vec![
        "docker service create".to_string(),
        format!("--name {}", shell_quote(&service_name)),
    ];
    if let Some(value) = replicas {
        parts.push(format!("--replicas {value}"));
    }
    push_multi(&mut parts, "--publish", publish);
    push_multi(&mut parts, "--network", networks);
    push_option(&mut parts, "--endpoint-mode", endpoint_mode);
    push_option(&mut parts, "--limit-memory", memory_limit);
    push_multi(&mut parts, "--mount", mounts);
    parts.push(shell_quote(&target_image));
    Ok(build_result(
        parts.join(" "),
        format!("创建服务 {service_name}"),
        Vec::new(),
    ))
}

/// Docker Service update 参数集合。
#[allow(clippy::too_many_arguments)]
pub fn generate_docker_service_update_command(
    service_name: &str,
    image: &str,
    replicas: Option<i64>,
    publish: &[String],
    networks: &[String],
    memory_limit: &str,
    mounts: &[String],
) -> Result<CommandResult, String> {
    let name = ensure_required(service_name, "服务名称")?;
    let mut parts = vec!["docker service update".to_string()];
    push_option(&mut parts, "--image", image);
    if let Some(value) = replicas {
        parts.push(format!("--replicas {value}"));
    }
    push_multi(&mut parts, "--publish-add", publish);
    push_multi(&mut parts, "--network-add", networks);
    push_option(&mut parts, "--limit-memory", memory_limit);
    push_multi(&mut parts, "--mount-add", mounts);
    parts.push(shell_quote(&name));
    let warnings = vec!["update 只会追加 publish/network/mount，不会自动移除旧配置".to_string()];
    Ok(build_result(
        parts.join(" "),
        format!("更新服务 {name}"),
        warnings,
    ))
}

/// 生成 docker service scale 命令。
pub fn generate_docker_service_scale_command(
    service_name: &str,
    replicas: &str,
) -> Result<CommandResult, String> {
    let name = ensure_required(service_name, "服务名称")?;
    let replica_text = ensure_required(replicas, "副本数量")?;
    Ok(build_result(
        format!("docker service scale {}={replica_text}", shell_quote(&name)),
        format!("调整服务 {name} 副本数"),
        Vec::new(),
    ))
}

/// 生成 docker service logs 命令。
pub fn generate_docker_service_logs_command(
    service_name: &str,
    follow: bool,
    timestamps: bool,
    tail: Option<i64>,
) -> Result<CommandResult, String> {
    let name = ensure_required(service_name, "服务名称")?;
    let mut parts = vec!["docker service logs".to_string()];
    push_flag(&mut parts, follow, "--follow");
    push_flag(&mut parts, timestamps, "--timestamps");
    if let Some(value) = tail {
        parts.push(format!("--tail {value}"));
    }
    parts.push(shell_quote(&name));
    Ok(build_result(
        parts.join(" "),
        format!("查看服务 {name} 日志"),
        Vec::new(),
    ))
}

/// 生成 docker service ps 命令。
pub fn generate_docker_service_ps_command(service_name: &str) -> Result<CommandResult, String> {
    let name = ensure_required(service_name, "服务名称")?;
    Ok(build_result(
        format!("docker service ps {}", shell_quote(&name)),
        format!("查看服务 {name} 任务"),
        Vec::new(),
    ))
}

/// 生成 docker service ls 命令。
pub fn generate_docker_service_ls_command() -> CommandResult {
    build_result("docker service ls".to_string(), "列出所有服务", Vec::new())
}

/// 生成 docker service rm 命令。
pub fn generate_docker_service_rm_command(service_names: &[String]) -> Result<CommandResult, String> {
    if service_names.is_empty() {
        return Err("至少提供一个服务名称".to_string());
    }
    let mut parts = vec!["docker service rm".to_string()];
    for name in service_names {
        parts.push(shell_quote(name));
    }
    let warnings = vec!["移除 service 不会自动清理对应镜像和卷".to_string()];
    Ok(build_result(
        parts.join(" "),
        format!("删除 Docker Service（服务{} 项）", service_names.len()),
        warnings,
    ))
}

// ===================== Docker Swarm / Stack 生成器 =====================

/// 生成 docker swarm init 命令。
pub fn generate_docker_swarm_init_command(
    advertise_addr: &str,
    listen_addr: &str,
    force_new_cluster: bool,
) -> Result<CommandResult, String> {
    let mut parts = vec!["docker swarm init".to_string()];
    let mut warnings = Vec::new();
    push_option(&mut parts, "--advertise-addr", advertise_addr);
    push_option(&mut parts, "--listen-addr", listen_addr);
    if force_new_cluster {
        parts.push("--force-new-cluster".to_string());
        warnings.push("force-new-cluster 会尝试把当前节点提升为新集群根节点".to_string());
    }
    Ok(build_result(parts.join(" "), "初始化 Swarm 集群", warnings))
}

/// 生成 docker swarm join 命令。
pub fn generate_docker_swarm_join_command(
    addr: &str,
    token: &str,
    advertise_addr: &str,
    listen_addr: &str,
) -> Result<CommandResult, String> {
    let manager_addr = ensure_required(addr, "Manager 地址")?;
    let join_token = ensure_required(token, "Join Token")?;
    let mut parts = vec![
        "docker swarm join".to_string(),
        format!("--token {}", shell_quote(&join_token)),
    ];
    push_option(&mut parts, "--advertise-addr", advertise_addr);
    push_option(&mut parts, "--listen-addr", listen_addr);
    parts.push(shell_quote(&manager_addr));
    Ok(build_result(parts.join(" "), "加入 Swarm 集群", Vec::new()))
}

/// 生成 docker swarm leave 命令。
pub fn generate_docker_swarm_leave_command(force: bool) -> CommandResult {
    let mut parts = vec!["docker swarm leave".to_string()];
    let mut warnings = Vec::new();
    if force {
        parts.push("--force".to_string());
        warnings.push("force leave 可能让 manager 节点直接退出，需确认仲裁状态".to_string());
    }
    build_result(parts.join(" "), "离开 Swarm 集群", warnings)
}

/// autolock 取值：None 不设置，Some(true/false) 显式写入。
pub fn generate_docker_swarm_update_command(
    autolock: Option<bool>,
    cert_expiry: &str,
    dispatcher_heartbeat: &str,
) -> CommandResult {
    let mut parts = vec!["docker swarm update".to_string()];
    match autolock {
        Some(true) => parts.push("--autolock=true".to_string()),
        Some(false) => parts.push("--autolock=false".to_string()),
        None => {}
    }
    push_option(&mut parts, "--cert-expiry", cert_expiry);
    push_option(&mut parts, "--dispatcher-heartbeat", dispatcher_heartbeat);
    build_result(parts.join(" "), "更新 Swarm 配置", Vec::new())
}

/// 生成 docker swarm unlock 命令。
pub fn generate_docker_swarm_unlock_command() -> CommandResult {
    build_result(
        "docker swarm unlock".to_string(),
        "解锁 Swarm 集群",
        vec!["执行时仍需交互输入 unlock key".to_string()],
    )
}

/// 生成 docker stack deploy 命令。
pub fn generate_docker_stack_deploy_command(
    stack_name: &str,
    compose_files: &[String],
    with_registry_auth: bool,
    prune: bool,
    resolve_image: &str,
) -> Result<CommandResult, String> {
    let name = ensure_required(stack_name, "Stack 名称")?;
    if compose_files.is_empty() {
        return Err("至少提供一个 compose 文件".to_string());
    }
    let mut parts = vec!["docker stack deploy".to_string()];
    let mut warnings = Vec::new();
    for file in compose_files {
        parts.push(format!("-c {}", shell_quote(file)));
    }
    push_flag(&mut parts, with_registry_auth, "--with-registry-auth");
    if prune {
        parts.push("--prune".to_string());
        warnings.push("prune 会移除当前 stack 中已经不存在于 compose 文件里的服务".to_string());
    }
    let trimmed = resolve_image.trim();
    if !trimmed.is_empty() && trimmed != "always" {
        parts.push(format!("--resolve-image {}", shell_quote(trimmed)));
    }
    parts.push(shell_quote(&name));
    Ok(build_result(parts.join(" "), format!("部署 Stack {name}"), warnings))
}

/// 生成 docker stack ls 命令。
pub fn generate_docker_stack_ls_command() -> CommandResult {
    build_result("docker stack ls".to_string(), "列出 Stack", Vec::new())
}

/// 生成 docker stack ps 命令。
pub fn generate_docker_stack_ps_command(stack_name: &str) -> Result<CommandResult, String> {
    let name = ensure_required(stack_name, "Stack 名称")?;
    Ok(build_result(
        format!("docker stack ps {}", shell_quote(&name)),
        format!("查看 Stack {name} 任务"),
        Vec::new(),
    ))
}

/// 生成 docker stack services 命令。
pub fn generate_docker_stack_services_command(stack_name: &str) -> Result<CommandResult, String> {
    let name = ensure_required(stack_name, "Stack 名称")?;
    Ok(build_result(
        format!("docker stack services {}", shell_quote(&name)),
        format!("查看 Stack {name} 服务"),
        Vec::new(),
    ))
}

/// 生成 docker stack rm 命令。
pub fn generate_docker_stack_rm_command(stack_names: &[String]) -> Result<CommandResult, String> {
    if stack_names.is_empty() {
        return Err("至少提供一个 Stack 名称".to_string());
    }
    let mut parts = vec!["docker stack rm".to_string()];
    for name in stack_names {
        parts.push(shell_quote(name));
    }
    let warnings = vec!["rm 只移除 Stack 资源定义，不会删除所有宿主机残留文件".to_string()];
    Ok(build_result(
        parts.join(" "),
        format!("移除 Stack（Stack{} 项）", stack_names.len()),
        warnings,
    ))
}

// ===================== Nginx 配置生成 =====================

/// Nginx 模板键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NginxTemplate {
    ReverseProxy,
    StaticSite,
    Spa,
    Ssl,
    LoadBalance,
    RateLimit,
    Cors,
    FileUpload,
}

impl NginxTemplate {
    pub const ALL: [NginxTemplate; 8] = [
        NginxTemplate::ReverseProxy,
        NginxTemplate::StaticSite,
        NginxTemplate::Spa,
        NginxTemplate::Ssl,
        NginxTemplate::LoadBalance,
        NginxTemplate::RateLimit,
        NginxTemplate::Cors,
        NginxTemplate::FileUpload,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::ReverseProxy => "reverseProxy",
            Self::StaticSite => "staticSite",
            Self::Spa => "spa",
            Self::Ssl => "ssl",
            Self::LoadBalance => "loadBalance",
            Self::RateLimit => "rateLimit",
            Self::Cors => "cors",
            Self::FileUpload => "fileUpload",
        }
    }
}

/// 模板字段定义，供界面动态渲染表单。
pub struct NginxField {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: &'static str,
    pub placeholder: &'static str,
    pub helper: &'static str,
}

/// 参考实现里的 `NGINX_TEMPLATE_FIELDS`，保持字段顺序与文案一致。
pub fn nginx_template_fields(template: NginxTemplate) -> Vec<NginxField> {
    let field = |key, label, kind, placeholder, helper| NginxField {
        key,
        label,
        kind,
        placeholder,
        helper,
    };
    match template {
        NginxTemplate::ReverseProxy => vec![
            field("proxyPass", "代理地址", "text", "http://127.0.0.1:8080", "必须是 http 或 https 开头的后端地址"),
            field("proxyTimeout", "超时时间（秒）", "number", "60", "会同时作用于 connect/send/read timeout"),
            field("websocket", "启用 WebSocket 头部透传", "checkbox", "", ""),
        ],
        NginxTemplate::StaticSite => vec![
            field("rootPath", "站点根目录", "text", "/var/www/html", ""),
            field("indexFile", "首页文件", "text", "index.html", ""),
            field("gzip", "启用 Gzip 压缩", "checkbox", "", ""),
            field("cacheControl", "启用静态资源长缓存", "checkbox", "", ""),
        ],
        NginxTemplate::Spa => vec![field("rootPath", "前端产物目录", "text", "/var/www/html", "")],
        NginxTemplate::Ssl => vec![
            field("sslCert", "证书路径", "text", "/etc/nginx/ssl/cert.pem", ""),
            field("sslKey", "私钥路径", "text", "/etc/nginx/ssl/key.pem", ""),
            field("rootPath", "站点根目录", "text", "/var/www/html", ""),
            field("hsts", "启用 HSTS", "checkbox", "", ""),
        ],
        NginxTemplate::LoadBalance => vec![
            field("upstreamName", "Upstream 名称", "text", "backend", ""),
            field("servers", "后端服务器列表", "text", "127.0.0.1:8001,127.0.0.1:8002", "多个后端用英文逗号分隔"),
            field("algorithm", "负载算法", "select", "", "可选空 / ip_hash / least_conn"),
        ],
        NginxTemplate::RateLimit => vec![
            field("zoneName", "限流 Zone 名称", "text", "api_limit", ""),
            field("rateLimit", "速率（r/s）", "number", "10", ""),
            field("burstLimit", "突发上限", "number", "20", ""),
        ],
        NginxTemplate::Cors => vec![
            field("allowOrigin", "允许来源", "text", "*", ""),
            field("allowMethods", "允许方法", "text", "GET, POST, PUT, DELETE, OPTIONS", ""),
        ],
        NginxTemplate::FileUpload => vec![
            field("maxBodySize", "最大上传大小（MB）", "number", "100", ""),
            field("uploadPath", "上传路由", "text", "/upload", ""),
        ],
    }
}

/// Nginx 生成结果。
pub struct NginxGeneratedResult {
    pub config: String,
    pub summary: String,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

fn contains_dangerous_chars(value: &str) -> bool {
    value
        .chars()
        .any(|c| matches!(c, '\r' | '\n' | ';' | '`' | '$' | '{' | '}'))
}

fn validate_by_pattern(value: &str, pattern: &str, display_name: &str) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    if contains_dangerous_chars(value) {
        return Some(format!("{display_name} 包含危险字符"));
    }
    let regex = Regex::new(pattern).expect("固定正则");
    if regex.is_match(value) {
        None
    } else {
        Some(format!("{display_name} 格式无效"))
    }
}

fn validate_port(value: &str, display_name: &str) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    match value.trim().parse::<i64>() {
        Ok(port) if (1..=65535).contains(&port) => None,
        _ => Some(format!("{display_name} 必须在 1-65535 之间")),
    }
}

fn validate_positive_int(value: &str, display_name: &str) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    match value.trim().parse::<i64>() {
        Ok(number) if number > 0 => None,
        _ => Some(format!("{display_name} 必须是正整数")),
    }
}

fn nginx_bool(options: &HashMap<String, String>, key: &str) -> bool {
    options.get(key).map(|value| value == "true").unwrap_or(false)
}

fn nginx_opt<'a>(options: &'a HashMap<String, String>, key: &str, default: &'a str) -> &'a str {
    match options.get(key).map(String::as_str) {
        Some(value) if !value.trim().is_empty() => value,
        _ => default,
    }
}

fn nginx_server_header(server_name: &str, listen_port: &str) -> Vec<String> {
    vec![
        "server {".to_string(),
        format!("    listen {};", if listen_port.is_empty() { "80" } else { listen_port }),
        format!(
            "    server_name {};",
            if server_name.is_empty() { "example.com" } else { server_name }
        ),
    ]
}

const NGINX_REGEX_SERVER_NAME: &str = r"^[a-zA-Z0-9._*-]+$";
const NGINX_REGEX_UPSTREAM: &str = r"^[a-zA-Z_][a-zA-Z0-9_]*$";
const NGINX_REGEX_ORIGIN: &str = r"^(\*|https?://[a-zA-Z0-9._:-]+)$";
const NGINX_REGEX_METHODS: &str = r"^[A-Z, ]+$";
const NGINX_REGEX_PATH: &str = r"^[a-zA-Z0-9./_-]+$";
const NGINX_REGEX_URL: &str = r"^https?://[a-zA-Z0-9._:-]+[a-zA-Z0-9./_:-]*$";
const NGINX_REGEX_SERVER_LIST: &str = r"^[a-zA-Z0-9._:-]+(,[a-zA-Z0-9._:-]+)*$";

/// 按模板与字段生成 Nginx 配置片段。
pub fn generate_nginx_config(
    template: NginxTemplate,
    options: &HashMap<String, String>,
) -> NginxGeneratedResult {
    let get = |key: &str| options.get(key).map(|value| value.trim().to_string()).unwrap_or_default();
    let server_name = get("serverName");
    let listen_port = get("listenPort");

    let mut errors: Vec<String> = Vec::new();
    errors.extend(validate_by_pattern(&server_name, NGINX_REGEX_SERVER_NAME, "server_name"));
    errors.extend(validate_port(&listen_port, "监听端口"));

    let mut warnings: Vec<String> = Vec::new();
    let (config, summary): (Vec<String>, &str) = match template {
        NginxTemplate::ReverseProxy => {
            errors.extend(validate_by_pattern(&get("proxyPass"), NGINX_REGEX_URL, "代理地址"));
            errors.extend(validate_positive_int(&get("proxyTimeout"), "超时时间"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let mut lines = nginx_server_header(&server_name, &listen_port);
            lines.push(String::new());
            lines.push("    location / {".to_string());
            lines.push(format!(
                "        proxy_pass {};",
                nginx_opt(options, "proxyPass", "http://127.0.0.1:8080")
            ));
            lines.push("        proxy_http_version 1.1;".to_string());
            lines.push("        proxy_set_header Host $host;".to_string());
            lines.push("        proxy_set_header X-Real-IP $remote_addr;".to_string());
            lines.push("        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;".to_string());
            lines.push("        proxy_set_header X-Forwarded-Proto $scheme;".to_string());
            let timeout = get("proxyTimeout");
            if !timeout.is_empty() {
                lines.push(format!("        proxy_connect_timeout {timeout}s;"));
                lines.push(format!("        proxy_send_timeout {timeout}s;"));
                lines.push(format!("        proxy_read_timeout {timeout}s;"));
            }
            if nginx_bool(options, "websocket") {
                lines.push("        proxy_set_header Upgrade $http_upgrade;".to_string());
                lines.push("        proxy_set_header Connection \"upgrade\";".to_string());
            }
            lines.push("    }".to_string());
            lines.push("}".to_string());
            (lines, "生成反向代理模板")
        }
        NginxTemplate::StaticSite => {
            errors.extend(validate_by_pattern(&get("rootPath"), NGINX_REGEX_PATH, "站点根目录"));
            errors.extend(validate_by_pattern(&get("indexFile"), NGINX_REGEX_PATH, "首页文件"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let mut lines = nginx_server_header(&server_name, &listen_port);
            lines.push(format!("    root {};", nginx_opt(options, "rootPath", "/var/www/html")));
            lines.push(format!("    index {};", nginx_opt(options, "indexFile", "index.html")));
            if nginx_bool(options, "gzip") {
                lines.push(String::new());
                lines.push("    gzip on;".to_string());
                lines.push("    gzip_vary on;".to_string());
                lines.push("    gzip_min_length 1024;".to_string());
                lines.push("    gzip_types text/plain text/css application/json application/javascript text/xml application/xml;".to_string());
            }
            if nginx_bool(options, "cacheControl") {
                lines.push(String::new());
                lines.push("    location ~* \\.(js|css|png|jpg|jpeg|gif|ico|svg|woff|woff2)$ {".to_string());
                lines.push("        expires 30d;".to_string());
                lines.push("        add_header Cache-Control \"public, immutable\";".to_string());
                lines.push("    }".to_string());
            }
            lines.push(String::new());
            lines.push("    location / {".to_string());
            lines.push("        try_files $uri $uri/ =404;".to_string());
            lines.push("    }".to_string());
            lines.push("}".to_string());
            (lines, "生成静态站点模板")
        }
        NginxTemplate::Spa => {
            errors.extend(validate_by_pattern(&get("rootPath"), NGINX_REGEX_PATH, "前端产物目录"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let mut lines = nginx_server_header(&server_name, &listen_port);
            lines.push(format!("    root {};", nginx_opt(options, "rootPath", "/var/www/html")));
            lines.extend(
                [
                    "    index index.html;",
                    "",
                    "    gzip on;",
                    "    gzip_vary on;",
                    "    gzip_min_length 1024;",
                    "    gzip_types text/plain text/css application/json application/javascript text/xml application/xml;",
                    "",
                    "    location ~* \\.(js|css|png|jpg|jpeg|gif|ico|svg|woff|woff2)$ {",
                    "        expires 30d;",
                    "        add_header Cache-Control \"public, immutable\";",
                    "    }",
                    "",
                    "    location / {",
                    "        try_files $uri $uri/ /index.html;",
                    "    }",
                    "}",
                ]
                .iter()
                .map(|line| line.to_string()),
            );
            warnings.push("SPA 回退规则会把未知路径回退到 index.html".to_string());
            (lines, "生成 SPA 模板")
        }
        NginxTemplate::Ssl => {
            errors.extend(validate_by_pattern(&get("sslCert"), NGINX_REGEX_PATH, "证书路径"));
            errors.extend(validate_by_pattern(&get("sslKey"), NGINX_REGEX_PATH, "私钥路径"));
            errors.extend(validate_by_pattern(&get("rootPath"), NGINX_REGEX_PATH, "站点根目录"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let name = if server_name.is_empty() { "example.com" } else { server_name.as_str() };
            let mut lines = vec![
                "# HTTP -> HTTPS 重定向".to_string(),
                "server {".to_string(),
                "    listen 80;".to_string(),
                format!("    server_name {name};"),
                "    return 301 https://$server_name$request_uri;".to_string(),
                "}".to_string(),
                String::new(),
                "server {".to_string(),
                "    listen 443 ssl http2;".to_string(),
                format!("    server_name {name};"),
                String::new(),
                format!(
                    "    ssl_certificate {};",
                    nginx_opt(options, "sslCert", "/etc/nginx/ssl/cert.pem")
                ),
                format!(
                    "    ssl_certificate_key {};",
                    nginx_opt(options, "sslKey", "/etc/nginx/ssl/key.pem")
                ),
                "    ssl_protocols TLSv1.2 TLSv1.3;".to_string(),
                "    ssl_ciphers ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-RSA-AES128-GCM-SHA256;".to_string(),
                "    ssl_prefer_server_ciphers on;".to_string(),
                "    ssl_session_cache shared:SSL:10m;".to_string(),
                "    ssl_session_timeout 10m;".to_string(),
            ];
            if nginx_bool(options, "hsts") {
                lines.push(String::new());
                lines.push("    add_header Strict-Transport-Security \"max-age=31536000; includeSubDomains\" always;".to_string());
                warnings.push("启用 HSTS 后，浏览器会在一段时间内强制走 HTTPS".to_string());
            }
            lines.extend(
                [
                    "",
                    &format!("    root {};", nginx_opt(options, "rootPath", "/var/www/html")),
                    "    index index.html;",
                    "",
                    "    location / {",
                    "        try_files $uri $uri/ =404;",
                    "    }",
                    "}",
                ]
                .iter()
                .map(|line| line.to_string()),
            );
            (lines, "生成 SSL/HTTPS 模板")
        }
        NginxTemplate::LoadBalance => {
            errors.extend(validate_by_pattern(&get("upstreamName"), NGINX_REGEX_UPSTREAM, "Upstream 名称"));
            errors.extend(validate_by_pattern(&get("servers"), NGINX_REGEX_SERVER_LIST, "后端服务器列表"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let servers = parse_comma(nginx_opt(
                options,
                "servers",
                "127.0.0.1:8001,127.0.0.1:8002",
            ));
            let upstream_name = nginx_opt(options, "upstreamName", "backend");
            let algorithm = get("algorithm");
            let mut lines = vec![format!("upstream {upstream_name} {{")];
            if algorithm == "ip_hash" {
                lines.push("    ip_hash;".to_string());
            }
            if algorithm == "least_conn" {
                lines.push("    least_conn;".to_string());
            }
            for server in &servers {
                lines.push(format!("    server {server};"));
            }
            lines.push("}".to_string());
            lines.push(String::new());
            lines.extend(nginx_server_header(&server_name, &listen_port));
            lines.extend(
                [
                    String::new(),
                    "    location / {".to_string(),
                    format!("        proxy_pass http://{upstream_name};"),
                    "        proxy_http_version 1.1;".to_string(),
                    "        proxy_set_header Host $host;".to_string(),
                    "        proxy_set_header X-Real-IP $remote_addr;".to_string(),
                    "        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;".to_string(),
                    "    }".to_string(),
                    "}".to_string(),
                ],
            );
            warnings.push(format!("后端节点数：{}", servers.len()));
            (lines, "生成负载均衡模板")
        }
        NginxTemplate::RateLimit => {
            errors.extend(validate_by_pattern(&get("zoneName"), NGINX_REGEX_UPSTREAM, "Zone 名称"));
            errors.extend(validate_positive_int(&get("rateLimit"), "限流速率"));
            errors.extend(validate_positive_int(&get("burstLimit"), "突发上限"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let zone_name = nginx_opt(options, "zoneName", "api_limit");
            let rate = nginx_opt(options, "rateLimit", "10");
            let burst = nginx_opt(options, "burstLimit", "20");
            let mut lines = vec![
                format!("limit_req_zone $binary_remote_addr zone={zone_name}:10m rate={rate}r/s;"),
                String::new(),
            ];
            lines.extend(nginx_server_header(&server_name, &listen_port));
            lines.extend(
                [
                    String::new(),
                    "    location /api/ {".to_string(),
                    format!("        limit_req zone={zone_name} burst={burst} nodelay;"),
                    "        limit_req_status 429;".to_string(),
                    "        error_page 429 = @too_many_requests;".to_string(),
                    "        proxy_pass http://127.0.0.1:8080;".to_string(),
                    "    }".to_string(),
                    String::new(),
                    "    location @too_many_requests {".to_string(),
                    "        default_type application/json;".to_string(),
                    "        return 429 '{\"error\":\"Too Many Requests\"}';".to_string(),
                    "    }".to_string(),
                    "}".to_string(),
                ],
            );
            warnings.push("limit_req_zone 通常放在 http 块，集成时请确认插入位置".to_string());
            (lines, "生成限流模板")
        }
        NginxTemplate::Cors => {
            errors.extend(validate_by_pattern(&get("allowOrigin"), NGINX_REGEX_ORIGIN, "允许来源"));
            errors.extend(validate_by_pattern(&get("allowMethods"), NGINX_REGEX_METHODS, "允许方法"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let origin = nginx_opt(options, "allowOrigin", "*");
            let methods = nginx_opt(options, "allowMethods", "GET, POST, PUT, DELETE, OPTIONS");
            let mut lines = nginx_server_header(&server_name, &listen_port);
            lines.extend(
                [
                    String::new(),
                    format!("    add_header Access-Control-Allow-Origin \"{origin}\";"),
                    format!("    add_header Access-Control-Allow-Methods \"{methods}\";"),
                    "    add_header Access-Control-Allow-Headers \"Content-Type, Authorization, X-Requested-With\";".to_string(),
                    "    add_header Access-Control-Max-Age 86400;".to_string(),
                    String::new(),
                    "    if ($request_method = 'OPTIONS') {".to_string(),
                    "        return 204;".to_string(),
                    "    }".to_string(),
                    String::new(),
                    "    location / {".to_string(),
                    "        proxy_pass http://127.0.0.1:8080;".to_string(),
                    "    }".to_string(),
                    "}".to_string(),
                ],
            );
            if origin == "*" {
                warnings.push("生产环境请确认是否允许所有来源".to_string());
            }
            (lines, "生成 CORS 模板")
        }
        NginxTemplate::FileUpload => {
            errors.extend(validate_positive_int(&get("maxBodySize"), "最大上传大小"));
            errors.extend(validate_by_pattern(&get("uploadPath"), NGINX_REGEX_PATH, "上传路径"));
            if !errors.is_empty() {
                return nginx_error(errors);
            }
            let max_body = nginx_opt(options, "maxBodySize", "100");
            let upload_path = nginx_opt(options, "uploadPath", "/upload");
            let mut lines = nginx_server_header(&server_name, &listen_port);
            lines.extend(
                [
                    String::new(),
                    format!("    client_max_body_size {max_body}m;"),
                    "    client_body_buffer_size 10m;".to_string(),
                    "    client_body_timeout 300s;".to_string(),
                    String::new(),
                    format!("    location {upload_path} {{"),
                    "        proxy_pass http://127.0.0.1:8080;".to_string(),
                    "        proxy_request_buffering off;".to_string(),
                    "        proxy_read_timeout 300s;".to_string(),
                    "    }".to_string(),
                    "}".to_string(),
                ],
            );
            warnings.push("大文件上传通常还需要同步调整应用层超时和磁盘空间".to_string());
            (lines, "生成文件上传模板")
        }
    };

    NginxGeneratedResult {
        config: config.join("\n"),
        summary: summary.to_string(),
        warnings,
        error: None,
    }
}

fn nginx_error(errors: Vec<String>) -> NginxGeneratedResult {
    NginxGeneratedResult {
        config: String::new(),
        summary: String::new(),
        warnings: Vec::new(),
        error: Some(errors.join("；")),
    }
}

/// 校验 Nginx 配置片段的常见问题。
pub fn validate_nginx_config(config: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let text = config.trim();
    if text.is_empty() {
        warnings.push("配置为空".to_string());
        return warnings;
    }
    let opening = text.matches('{').count();
    let closing = text.matches('}').count();
    if opening != closing {
        warnings.push("花括号数量不平衡，请检查 server/location/upstream 块是否闭合".to_string());
    }
    let has_server = Regex::new(r"server\s*\{").expect("固定正则").is_match(text);
    let has_limit = text.contains("limit_req_zone");
    let has_upstream = Regex::new(r"upstream\s+\w+\s*\{").expect("固定正则").is_match(text);
    if !has_server && !has_limit && !has_upstream {
        warnings.push("配置片段里没有找到明显的 server/upstream/http 级指令".to_string());
    }
    if text.contains("proxy_pass http://127.0.0.1:8080") {
        warnings.push("仍在使用默认后端地址，请确认是否需要替换".to_string());
    }
    warnings
}

// ===================== 界面 =====================

#[derive(Default)]
pub struct NginxState {
    /// choice: 模板下标，顺序同 `NginxTemplate::ALL`。
    pub template: usize,
    pub server_name: String,
    pub listen_port: String,
    /// 各模板字段的当前取值（key 为字段名）。
    pub options: HashMap<String, String>,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
}

impl NginxState {
    pub fn snapshot(&self) -> Snapshot {
        let mut pairs: Vec<String> = self
            .options
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        pairs.sort();
        Snapshot {
            input: format!(
                "template={} serverName={} listenPort={} {}",
                NginxTemplate::ALL[self.template.min(7)].key(),
                self.server_name,
                self.listen_port,
                pairs.join(" ")
            ),
            output: self.output.clone(),
            extra: self.extra.clone(),
        }
    }
}

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "git" => ui_git(ui, state),
        "docker" => ui_docker(ui, state),
        "docker-service" => ui_docker_service(ui, state),
        "docker-swarm" => ui_docker_swarm(ui, state),
        "nginx" => ui_nginx(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "git" => state.git.snapshot(),
        "docker" => state.docker.snapshot(),
        "docker-service" => state.docker_service.snapshot(),
        "docker-swarm" => state.docker_swarm.snapshot(),
        "nginx" => state.nginx.snapshot(),
        _ => Snapshot::default(),
    }
}

fn toggle_row(ui: &mut Ui<'_>, toggles: &mut [bool; 6], labels: &[&str]) {
    ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
        for (index, label) in labels.iter().enumerate() {
            if index < toggles.len() {
                ui.checkbox(&mut toggles[index], *label);
            }
        }
    });
}

fn number_input(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str) {
    ui.text(label).text_sm().muted();
    ui.text_input(value).w(96).placeholder(placeholder);
}

fn apply_command_result(
    form: &mut CommandState,
    result: Result<CommandResult, String>,
    ui: &mut Ui<'_>,
) {
    match result {
        Ok(res) => {
            form.result = format!("{}\n\n{}", res.command, summarize_result(&res));
            form.extra = "已生成命令文本（不会自动执行）".to_string();
            form.error = None;
            ui.copy_text(res.command);
        }
        Err(error) => {
            form.result.clear();
            form.extra.clear();
            form.error = Some(error);
        }
    }
}

fn ui_template_list(ui: &mut Ui<'_>, form: &mut CommandState, templates: Vec<TemplateCommand>) {
    ui.collapsible("常用模板").children(|ui| {
        for template in templates {
            ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                ui.text(format!("[{}] {}", template.category, template.name))
                    .text_sm()
                    .muted();
                ui.text(template.command).mono().text_sm();
                if ui.button("复制").small().clicked() {
                    ui.copy_text(template.command.to_string());
                }
            });
            ui.text(template.description).text_sm().muted();
        }
    });
    let _ = form;
}

fn result_block(ui: &mut Ui<'_>, form: &mut CommandState) {
    ui_kit::output_block(ui, "生成结果", &mut form.result, 6);
    ui_kit::status(ui, form.error.as_deref(), &form.extra);
}

fn ui_git(ui: &mut Ui<'_>, state: &mut State) {
    let form = &mut state.git;
    ui_kit::page(ui, "Git 命令生成器", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut form.scene,
                &[
                    (0usize, "commit"),
                    (1, "branch"),
                    (2, "log"),
                    (3, "reset"),
                    (4, "clone"),
                    (5, "merge"),
                    (6, "stash"),
                    (7, "rebase"),
                    (8, "cherry-pick"),
                    (9, "tag"),
                    (10, "remote"),
                    (11, "revert"),
                ],
            );
        });
        match form.scene {
            0 => {
                ui_kit::input_line(ui, "提交消息", &mut form.primary, "feat: 新增工具");
                toggle_row(ui, &mut form.toggles, &["git add -a", "amend 改写最新提交", "跳过 hooks"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_commit_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            1 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "create 创建"),
                        (1, "delete 删除"),
                        (2, "list 列表"),
                        (3, "rename 重命名"),
                        (4, "switch 切换"),
                    ],
                );
                ui_kit::input_line(ui, "分支名称 / 原分支名", &mut form.primary, "feature/x");
                if form.action == 3 {
                    ui_kit::input_line(ui, "新分支名称", &mut form.secondary, "feature/y");
                }
                toggle_row(ui, &mut form.toggles, &["force 强制删除", "remote 只看远程", "--track"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_branch_command(
                        form.action,
                        &form.primary,
                        &form.secondary,
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            2 => {
                toggle_row(ui, &mut form.toggles, &["oneline", "graph"]);
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    number_input(ui, "最大条数", &mut form.num_a, "10");
                    ui.text("作者").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(160).placeholder("author");
                    ui.text("grep").text_sm().muted();
                    ui.text_input(&mut form.third).w(160).placeholder("关键字");
                });
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_log_command(
                        form.toggles[0],
                        form.toggles[1],
                        parse_opt_number(&form.num_a),
                        &form.secondary,
                        &form.third,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            3 => {
                ui.select(
                    &mut form.action,
                    &[(0usize, "soft"), (1, "mixed"), (2, "hard")],
                );
                ui_kit::input_line(ui, "目标 ref", &mut form.primary, "HEAD~1");
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_reset_command(form.action, &form.primary);
                    apply_command_result(form, result, ui);
                }
            }
            4 => {
                ui_kit::input_line(ui, "仓库 URL", &mut form.primary, "https://example.com/repo.git");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("分支").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(160).placeholder("main");
                    ui.text("目标目录").text_sm().muted();
                    ui.text_input(&mut form.third).w(160).placeholder("可选");
                    number_input(ui, "depth", &mut form.num_a, "1");
                });
                toggle_row(ui, &mut form.toggles, &["single-branch", "recursive 子模块"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_clone_command(
                        &form.primary,
                        &form.secondary,
                        &form.third,
                        parse_opt_number(&form.num_a),
                        form.toggles[1],
                        form.toggles[0],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            5 => {
                ui_kit::input_line(ui, "要合并的分支", &mut form.primary, "feature/x");
                ui_kit::input_line(ui, "合并消息（可选）", &mut form.secondary, "merge feature/x");
                toggle_row(ui, &mut form.toggles, &["--no-ff", "--squash"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_merge_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        &form.secondary,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            6 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "save 暂存"),
                        (1, "list 列表"),
                        (2, "pop"),
                        (3, "apply"),
                        (4, "drop"),
                        (5, "clear 清空"),
                    ],
                );
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("消息").text_sm().muted();
                    ui.text_input(&mut form.primary).w(200).placeholder("wip");
                    number_input(ui, "stash 下标", &mut form.num_a, "0");
                });
                toggle_row(ui, &mut form.toggles, &["--keep-index"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_stash_command(
                        form.action,
                        &form.primary,
                        parse_opt_number(&form.num_a),
                        form.toggles[0],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            7 => {
                ui_kit::input_line(ui, "变基目标分支", &mut form.primary, "main");
                ui_kit::input_line(ui, "--onto（可选）", &mut form.secondary, "origin/main");
                toggle_row(ui, &mut form.toggles, &["-i 交互式"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_rebase_command(
                        &form.primary,
                        form.toggles[0],
                        &form.secondary,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            8 => {
                ui_kit::input_line(ui, "提交哈希（空格分隔可多个）", &mut form.primary, "abc1234");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    number_input(ui, "mainline (-m)", &mut form.num_a, "1");
                });
                toggle_row(ui, &mut form.toggles, &["-n 不自动提交", "-e 编辑提交信息", "-s 追加签名"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_cherry_pick_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        parse_opt_number(&form.num_a),
                    );
                    apply_command_result(form, result, ui);
                }
            }
            9 => {
                ui.select(
                    &mut form.action,
                    &[(0usize, "create 创建"), (1, "delete 删除"), (2, "push 推送"), (3, "list 列表")],
                );
                ui_kit::input_line(ui, "标签名称", &mut form.primary, "v1.0.0");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("标签消息").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(200).placeholder("发布说明");
                    ui.text("远程").text_sm().muted();
                    ui.text_input(&mut form.third).w(120).placeholder("origin");
                });
                toggle_row(ui, &mut form.toggles, &["-a 附注标签", "-f 强制推送"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_tag_command(
                        form.action,
                        &form.primary,
                        form.toggles[0],
                        &form.secondary,
                        &form.third,
                        form.toggles[1],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            10 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "add"),
                        (1, "set-url"),
                        (2, "remove"),
                        (3, "show"),
                        (4, "rename"),
                    ],
                );
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("远程名").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("origin");
                    ui.text("URL / 新名称").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(280).placeholder("https://…");
                });
                if ui.button("生成").primary().clicked() {
                    let result =
                        generate_git_remote_command(form.action, &form.primary, &form.secondary);
                    apply_command_result(form, result, ui);
                }
            }
            _ => {
                ui_kit::input_line(ui, "提交哈希", &mut form.primary, "abc1234");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    number_input(ui, "mainline (-m)", &mut form.num_a, "1");
                });
                toggle_row(ui, &mut form.toggles, &["-n 不提交", "--no-edit", "-e 编辑"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_git_revert_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        parse_opt_number(&form.num_a),
                    );
                    apply_command_result(form, result, ui);
                }
            }
        }
        result_block(ui, form);
        ui_template_list(ui, form, get_git_command_templates());
    });
}

fn ui_docker(ui: &mut Ui<'_>, state: &mut State) {
    let form = &mut state.docker;
    ui_kit::page(ui, "Docker 命令生成器", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut form.scene,
                &[
                    (0usize, "run"),
                    (1, "build"),
                    (2, "compose"),
                    (3, "exec"),
                    (4, "logs"),
                    (5, "ps"),
                    (6, "images"),
                    (7, "container start/stop/rm"),
                    (8, "network"),
                    (9, "volume"),
                    (10, "system prune"),
                    (11, "cp"),
                ],
            );
        });
        match form.scene {
            0 => {
                ui_kit::input_line(ui, "镜像名称", &mut form.primary, "nginx:alpine");
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text("容器名").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(140).placeholder("web");
                    ui.text("网络").text_sm().muted();
                    ui.text_input(&mut form.third).w(120).placeholder("bridge");
                    ui.text("重启策略").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(120).placeholder("always");
                });
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text("端口 / 卷 / 环境变量（逗号分隔）").text_sm().muted();
                    ui.text_input(&mut form.num_a).w_fill().placeholder("80:80,443:443");
                });
                toggle_row(ui, &mut form.toggles, &["-d 后台", "-it 交互", "--rm", "--privileged"]);
                if ui.button("生成").primary().clicked() {
                    let ports = parse_comma(&form.num_a);
                    let result = generate_docker_run_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        form.toggles[3],
                        &form.secondary,
                        &form.third,
                        &form.fourth,
                        &ports,
                        &[],
                        &[],
                        "",
                    );
                    apply_command_result(form, result, ui);
                }
            }
            1 => {
                ui_kit::input_line(ui, "构建路径", &mut form.primary, ".");
                ui_kit::input_line(ui, "镜像标签 -t", &mut form.secondary, "myapp:latest");
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text("Dockerfile").text_sm().muted();
                    ui.text_input(&mut form.third).w(160).placeholder("Dockerfile");
                    ui.text("target").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(140).placeholder("可选");
                    ui.text("platform").text_sm().muted();
                    ui.text_input(&mut form.num_a).w(140).placeholder("linux/amd64");
                });
                toggle_row(ui, &mut form.toggles, &["--no-cache", "--pull"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_build_command(
                        &form.primary,
                        &form.secondary,
                        &form.third,
                        &[],
                        form.toggles[0],
                        form.toggles[1],
                        &form.fourth,
                        &form.num_a,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            2 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "up"),
                        (1, "down"),
                        (2, "start"),
                        (3, "stop"),
                        (4, "restart"),
                        (5, "ps"),
                        (6, "logs"),
                        (7, "build"),
                        (8, "pull"),
                        (9, "exec"),
                    ],
                );
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text("compose 文件").text_sm().muted();
                    ui.text_input(&mut form.primary).w(180).placeholder("docker-compose.yml");
                    ui.text("项目名").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(140).placeholder("myproj");
                    ui.text("服务（逗号分隔）").text_sm().muted();
                    ui.text_input(&mut form.third).w(200).placeholder("web,db");
                    number_input(ui, "tail", &mut form.num_a, "100");
                });
                toggle_row(
                    ui,
                    &mut form.toggles,
                    &["-d 后台", "--build", "-v 删卷", "--remove-orphans", "logs -f"],
                );
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_compose_command(
                        form.action,
                        &form.primary,
                        &form.secondary,
                        &parse_comma(&form.third),
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        form.toggles[3],
                        form.toggles[4],
                        parse_opt_number(&form.num_a),
                    );
                    apply_command_result(form, result, ui);
                }
            }
            3 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("容器").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("web");
                    ui.text("命令").text_sm().muted();
                    ui.text_input(&mut form.secondary).w_fill().placeholder("/bin/sh");
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("用户").text_sm().muted();
                    ui.text_input(&mut form.third).w(120).placeholder("root");
                    ui.text("工作目录").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(160).placeholder("/app");
                });
                toggle_row(ui, &mut form.toggles, &["-it 交互", "-d 后台"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_exec_command(
                        &form.primary,
                        &form.secondary,
                        form.toggles[0],
                        form.toggles[1],
                        &form.third,
                        &form.fourth,
                        &[],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            4 => {
                ui_kit::input_line(ui, "容器名称", &mut form.primary, "web");
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    number_input(ui, "tail", &mut form.num_a, "100");
                    ui.text("since").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(140).placeholder("10m");
                    ui.text("until").text_sm().muted();
                    ui.text_input(&mut form.third).w(140).placeholder("可选");
                });
                toggle_row(ui, &mut form.toggles, &["-f 跟随", "-t 时间戳"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_logs_command(
                        &form.primary,
                        form.toggles[0],
                        parse_opt_number(&form.num_a),
                        form.toggles[1],
                        &form.secondary,
                        &form.third,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            5 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("filter").text_sm().muted();
                    ui.text_input(&mut form.primary).w(200).placeholder("status=running");
                    ui.text("format").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(200).placeholder("table {{.Names}}");
                });
                toggle_row(ui, &mut form.toggles, &["-a 全部", "-q 只取 ID", "-s 显示大小"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_ps_command(
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        &form.primary,
                        &form.secondary,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            6 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("filter").text_sm().muted();
                    ui.text_input(&mut form.primary).w(200).placeholder("dangling=true");
                    ui.text("format").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(200).placeholder("{{.Repository}}");
                });
                toggle_row(ui, &mut form.toggles, &["-a 全部", "-q 只取 ID", "--digests"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_images_command(
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        &form.primary,
                        &form.secondary,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            7 => {
                ui.select(
                    &mut form.action,
                    &[(0usize, "stop"), (1, "start"), (2, "restart"), (3, "rm")],
                );
                ui_kit::input_line(ui, "容器名称（逗号分隔）", &mut form.primary, "web,db");
                number_input(ui, "停止超时 -t", &mut form.num_a, "10");
                toggle_row(ui, &mut form.toggles, &["rm -f", "rm -v"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_container_command(
                        form.action,
                        &parse_comma(&form.primary),
                        form.toggles[0],
                        form.toggles[1],
                        parse_opt_number(&form.num_a),
                    );
                    apply_command_result(form, result, ui);
                }
            }
            8 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "create"),
                        (1, "ls"),
                        (2, "rm"),
                        (3, "inspect"),
                        (4, "connect"),
                        (5, "disconnect"),
                        (6, "prune"),
                    ],
                );
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text("网络名").text_sm().muted();
                    ui.text_input(&mut form.primary).w(140).placeholder("mynet");
                    ui.text("驱动").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(100).placeholder("bridge");
                    ui.text("子网").text_sm().muted();
                    ui.text_input(&mut form.third).w(140).placeholder("172.20.0.0/16");
                    ui.text("容器").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(120).placeholder("web");
                });
                toggle_row(ui, &mut form.toggles, &["--internal", "--attachable", "disconnect -f"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_network_command(
                        form.action,
                        &form.primary,
                        &form.secondary,
                        &form.third,
                        "",
                        form.toggles[0],
                        form.toggles[1],
                        &form.fourth,
                        "",
                        "",
                        form.toggles[2],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            9 => {
                ui.select(
                    &mut form.action,
                    &[
                        (0usize, "create"),
                        (1, "ls"),
                        (2, "rm"),
                        (3, "inspect"),
                        (4, "prune"),
                    ],
                );
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("卷名").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("data");
                    ui.text("驱动").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(100).placeholder("local");
                    ui.text("filter").text_sm().muted();
                    ui.text_input(&mut form.third).w(160).placeholder("dangling=true");
                });
                toggle_row(ui, &mut form.toggles, &["ls -q", "prune -a"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_volume_command(
                        form.action,
                        &form.primary,
                        &form.secondary,
                        &[],
                        &[],
                        &form.third,
                        form.toggles[0],
                        form.toggles[1],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            10 => {
                ui_kit::input_line(ui, "filter（可选）", &mut form.primary, "until=24h");
                toggle_row(ui, &mut form.toggles, &["-f 不询问", "-a 全部", "--volumes"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_prune_command(
                        form.toggles[0],
                        form.toggles[1],
                        form.toggles[2],
                        &form.primary,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            _ => {
                ui_kit::input_line(ui, "源路径", &mut form.primary, "./app:/app");
                ui_kit::input_line(ui, "目标路径", &mut form.secondary, "web:/app");
                toggle_row(ui, &mut form.toggles, &["-a 归档", "-L 跟随符号链接"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_cp_command(
                        &form.primary,
                        &form.secondary,
                        form.toggles[0],
                        form.toggles[1],
                    );
                    apply_command_result(form, result, ui);
                }
            }
        }
        result_block(ui, form);
        ui_template_list(ui, form, get_docker_command_templates());
    });
}

fn ui_docker_service(ui: &mut Ui<'_>, state: &mut State) {
    let form = &mut state.docker_service;
    ui_kit::page(ui, "Docker Service 命令生成器", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut form.scene,
                &[
                    (0usize, "create"),
                    (1, "update"),
                    (2, "scale"),
                    (3, "logs"),
                    (4, "ps"),
                    (5, "ls"),
                    (6, "rm"),
                ],
            );
        });
        match form.scene {
            0 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("镜像").text_sm().muted();
                    ui.text_input(&mut form.primary).w(180).placeholder("nginx:alpine");
                    ui.text("服务名").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(160).placeholder("web");
                    number_input(ui, "replicas", &mut form.num_a, "3");
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("publish（逗号分隔）").text_sm().muted();
                    ui.text_input(&mut form.third).w(180).placeholder("80:80");
                    ui.text("网络").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(140).placeholder("overlay");
                });
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_service_create_command(
                        &form.primary,
                        &form.secondary,
                        parse_opt_number(&form.num_a),
                        &parse_comma(&form.third),
                        &parse_comma(&form.fourth),
                        "",
                        "",
                        &[],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            1 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("服务名").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("web");
                    ui.text("新镜像").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(180).placeholder("nginx:1.27");
                    number_input(ui, "replicas", &mut form.num_a, "可选");
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("publish-add").text_sm().muted();
                    ui.text_input(&mut form.third).w(160).placeholder("8080:80");
                    ui.text("network-add").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(140).placeholder("overlay");
                });
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_service_update_command(
                        &form.primary,
                        &form.secondary,
                        parse_opt_number(&form.num_a),
                        &parse_comma(&form.third),
                        &parse_comma(&form.fourth),
                        "",
                        &[],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            2 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("服务名").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("web");
                    ui.text("副本数").text_sm().muted();
                    ui.text_input(&mut form.num_a).w(100).placeholder("5");
                });
                if ui.button("生成").primary().clicked() {
                    let result =
                        generate_docker_service_scale_command(&form.primary, &form.num_a);
                    apply_command_result(form, result, ui);
                }
            }
            3 => {
                ui_kit::input_line(ui, "服务名", &mut form.primary, "web");
                number_input(ui, "tail", &mut form.num_a, "100");
                toggle_row(ui, &mut form.toggles, &["--follow", "--timestamps"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_service_logs_command(
                        &form.primary,
                        form.toggles[0],
                        form.toggles[1],
                        parse_opt_number(&form.num_a),
                    );
                    apply_command_result(form, result, ui);
                }
            }
            4 => {
                ui_kit::input_line(ui, "服务名", &mut form.primary, "web");
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_service_ps_command(&form.primary);
                    apply_command_result(form, result, ui);
                }
            }
            5 => {
                ui.text("列出全部服务").text_sm().muted();
                if ui.button("生成").primary().clicked() {
                    let result = Ok(generate_docker_service_ls_command());
                    apply_command_result(form, result, ui);
                }
            }
            _ => {
                ui_kit::input_line(ui, "服务名（逗号分隔）", &mut form.primary, "web,api");
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_service_rm_command(&parse_comma(&form.primary));
                    apply_command_result(form, result, ui);
                }
            }
        }
        result_block(ui, form);
    });
}

fn ui_docker_swarm(ui: &mut Ui<'_>, state: &mut State) {
    let form = &mut state.docker_swarm;
    ui_kit::page(ui, "Docker Swarm / Stack 命令生成器", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut form.scene,
                &[
                    (0usize, "swarm init"),
                    (1, "swarm join"),
                    (2, "swarm leave"),
                    (3, "swarm update"),
                    (4, "swarm unlock"),
                    (5, "stack deploy"),
                    (6, "stack ls"),
                    (7, "stack ps"),
                    (8, "stack services"),
                    (9, "stack rm"),
                ],
            );
        });
        match form.scene {
            0 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("--advertise-addr").text_sm().muted();
                    ui.text_input(&mut form.primary).w(180).placeholder("192.168.1.10");
                    ui.text("--listen-addr").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(180).placeholder("0.0.0.0:2377");
                });
                toggle_row(ui, &mut form.toggles, &["--force-new-cluster"]);
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_swarm_init_command(
                        &form.primary,
                        &form.secondary,
                        form.toggles[0],
                    );
                    apply_command_result(form, result, ui);
                }
            }
            1 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("Manager 地址").text_sm().muted();
                    ui.text_input(&mut form.primary).w(180).placeholder("192.168.1.10:2377");
                    ui.text("Join Token").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(240).placeholder("SWMTKN-1-…");
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("--advertise-addr").text_sm().muted();
                    ui.text_input(&mut form.third).w(180).placeholder("可选");
                    ui.text("--listen-addr").text_sm().muted();
                    ui.text_input(&mut form.fourth).w(180).placeholder("可选");
                });
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_swarm_join_command(
                        &form.primary,
                        &form.secondary,
                        &form.third,
                        &form.fourth,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            2 => {
                toggle_row(ui, &mut form.toggles, &["--force"]);
                if ui.button("生成").primary().clicked() {
                    let result = Ok(generate_docker_swarm_leave_command(form.toggles[0]));
                    apply_command_result(form, result, ui);
                }
            }
            3 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("--cert-expiry").text_sm().muted();
                    ui.text_input(&mut form.primary).w(140).placeholder("2160h");
                    ui.text("--dispatcher-heartbeat").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(140).placeholder("5s");
                });
                toggle_row(ui, &mut form.toggles, &["--autolock=true", "--autolock=false"]);
                if ui.button("生成").primary().clicked() {
                    let autolock = if form.toggles[0] {
                        Some(true)
                    } else if form.toggles[1] {
                        Some(false)
                    } else {
                        None
                    };
                    let result = Ok(generate_docker_swarm_update_command(
                        autolock,
                        &form.primary,
                        &form.secondary,
                    ));
                    apply_command_result(form, result, ui);
                }
            }
            4 => {
                ui.text("unlock 需要交互输入 unlock key").text_sm().muted();
                if ui.button("生成").primary().clicked() {
                    let result = Ok(generate_docker_swarm_unlock_command());
                    apply_command_result(form, result, ui);
                }
            }
            5 => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("Stack 名称").text_sm().muted();
                    ui.text_input(&mut form.primary).w(160).placeholder("webstack");
                    ui.text("compose 文件（逗号分隔）").text_sm().muted();
                    ui.text_input(&mut form.secondary).w(240).placeholder("docker-compose.yml");
                    ui.text("resolve-image").text_sm().muted();
                    ui.text_input(&mut form.third).w(120).placeholder("always");
                });
                toggle_row(
                    ui,
                    &mut form.toggles,
                    &["--with-registry-auth", "--prune"],
                );
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_stack_deploy_command(
                        &form.primary,
                        &parse_comma(&form.secondary),
                        form.toggles[0],
                        form.toggles[1],
                        &form.third,
                    );
                    apply_command_result(form, result, ui);
                }
            }
            6 => {
                ui.text("列出全部 Stack").text_sm().muted();
                if ui.button("生成").primary().clicked() {
                    let result = Ok(generate_docker_stack_ls_command());
                    apply_command_result(form, result, ui);
                }
            }
            7 => {
                ui_kit::input_line(ui, "Stack 名称", &mut form.primary, "webstack");
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_stack_ps_command(&form.primary);
                    apply_command_result(form, result, ui);
                }
            }
            8 => {
                ui_kit::input_line(ui, "Stack 名称", &mut form.primary, "webstack");
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_stack_services_command(&form.primary);
                    apply_command_result(form, result, ui);
                }
            }
            _ => {
                ui_kit::input_line(ui, "Stack 名称（逗号分隔）", &mut form.primary, "webstack,apistack");
                if ui.button("生成").primary().clicked() {
                    let result = generate_docker_stack_rm_command(&parse_comma(&form.primary));
                    apply_command_result(form, result, ui);
                }
            }
        }
        result_block(ui, form);
    });
}

fn ui_nginx(ui: &mut Ui<'_>, state: &mut State) {
    let nx = &mut state.nginx;
    ui_kit::page(ui, "Nginx 配置生成器", |ui| {
        let template_names: Vec<(usize, &str)> = NginxTemplate::ALL
            .iter()
            .enumerate()
            .map(|(index, template)| (index, template.key()))
            .collect();
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut nx.template, &template_names);
            ui.text("server_name").text_sm().muted();
            ui.text_input(&mut nx.server_name).w(180).placeholder("example.com");
            ui.text("listen").text_sm().muted();
            ui.text_input(&mut nx.listen_port).w(80).placeholder("80");
        });
        let template = NginxTemplate::ALL[nx.template.min(7)];
        let fields = nginx_template_fields(template);
        ui.row().w_fill().gap(8).items_start().flex_wrap().children(|ui| {
            for field in &fields {
                let value = nx.options.entry(field.key.to_string()).or_default();
                match field.kind {
                    "checkbox" => {
                        // 复选项在 options 里按 "true" / 空串 存，渲染时转成临时 bool
                        let mut checked = value == "true";
                        if ui.checkbox(&mut checked, field.label).changed() {
                            *value = if checked { "true".to_string() } else { String::new() };
                        }
                    }
                    _ => {
                        ui.column().w(220).gap(4).children(|ui| {
                            ui.text(field.label).text_sm().muted();
                            ui.text_input(value).w_fill().placeholder(field.placeholder);
                            if !field.helper.is_empty() {
                                ui.text(field.helper).text_sm().muted();
                            }
                        });
                    }
                }
            }
        });
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("生成配置").primary().clicked() {
                let mut options = nx.options.clone();
                options.entry("serverName".to_string()).or_default().clone_from(&nx.server_name);
                options.entry("listenPort".to_string()).or_default().clone_from(&nx.listen_port);
                let result = generate_nginx_config(template, &options);
                match result.error {
                    Some(error) => {
                        nx.output.clear();
                        nx.extra.clear();
                        nx.error = Some(error);
                    }
                    None => {
                        let warnings = validate_nginx_config(&result.config);
                        let mut extra = result.summary.clone();
                        if !result.warnings.is_empty() {
                            extra.push_str(&format!("\n提示：{}", result.warnings.join("；")));
                        }
                        if !warnings.is_empty() {
                            extra.push_str(&format!("\n校验：{}", warnings.join("；")));
                        }
                        nx.output = result.config;
                        nx.extra = extra;
                        nx.error = None;
                    }
                }
            }
            ui_kit::copy_button(ui, "复制配置", &nx.output.clone());
        });
        ui_kit::output_block(ui, "配置片段", &mut nx.output, 12);
        ui_kit::status(ui, nx.error.as_deref(), &nx.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_commit_quotes_and_warns() {
        let result = generate_git_commit_command("feat: 支持 空格", false, true, true).unwrap();
        assert_eq!(
            result.command,
            "git commit --amend --no-verify -m 'feat: 支持 空格'"
        );
        assert!(result.warnings.iter().any(|item| item.contains("hooks")));
        assert!(result.warnings.iter().any(|item| item.contains("改写")));
        assert!(generate_git_commit_command("  ", false, false, false).is_err());
    }

    #[test]
    fn git_branch_actions() {
        let created = generate_git_branch_command(0, "feature/x", "", false, false, true).unwrap();
        assert_eq!(created.command, "git branch --track feature/x");
        let deleted = generate_git_branch_command(1, "feature/x", "", true, false, false).unwrap();
        assert_eq!(deleted.command, "git branch -D feature/x");
        assert!(deleted.warnings[0].contains("强制删除"));
        assert_eq!(
            generate_git_branch_command(2, "", "", false, true, false).unwrap().command,
            "git branch -r"
        );
        assert_eq!(
            generate_git_branch_command(3, "old", "new", false, false, false).unwrap().command,
            "git branch -m old new"
        );
        assert_eq!(
            generate_git_branch_command(4, "dev", "", false, false, false).unwrap().command,
            "git switch dev"
        );
        assert!(generate_git_branch_command(9, "x", "", false, false, false).is_err());
    }

    #[test]
    fn git_log_and_reset() {
        let log = generate_git_log_command(true, true, Some(5), "ada", "fix").unwrap();
        assert_eq!(log.command, "git log --oneline --graph -n 5 --author=ada --grep=fix");
        let reset = generate_git_reset_command(2, "HEAD~1").unwrap();
        assert_eq!(reset.command, "git reset --hard HEAD~1");
        assert_eq!(reset.warnings.len(), 1);
        assert_eq!(generate_git_reset_command(0, "").unwrap().command, "git reset --soft");
        assert!(generate_git_reset_command(3, "").is_err());
    }

    #[test]
    fn git_clone_merge_stash() {
        let clone = generate_git_clone_command(
            "https://x/y.git",
            "main",
            "target",
            Some(1),
            true,
            true,
        )
        .unwrap();
        assert_eq!(
            clone.command,
            "git clone -b main --depth 1 --single-branch --recursive https://x/y.git target"
        );
        assert_eq!(
            generate_git_merge_command("dev", true, true, "msg").unwrap().command,
            "git merge --no-ff --squash -m msg dev"
        );
        assert_eq!(
            generate_git_stash_command(0, "wip", None, true).unwrap().command,
            "git stash push --keep-index -m wip"
        );
        assert_eq!(
            generate_git_stash_command(2, "", Some(1), false).unwrap().command,
            "git stash pop stash@{1}"
        );
        assert_eq!(
            generate_git_stash_command(5, "", None, false).unwrap().command,
            "git stash clear"
        );
    }

    #[test]
    fn git_rebase_cherry_pick_tag_remote_revert() {
        assert_eq!(
            generate_git_rebase_command("main", true, "origin/main").unwrap().command,
            "git rebase -i --onto origin/main main"
        );
        let pick = generate_git_cherry_pick_command("a b", true, false, true, Some(1)).unwrap();
        assert_eq!(pick.command, "git cherry-pick -n -s -m 1 a b");
        assert!(pick.warnings[0].contains("连续挑选多个提交"));
        assert_eq!(
            generate_git_tag_command(0, "v1", true, "release", "", false).unwrap().command,
            "git tag -a v1 -m release"
        );
        assert_eq!(
            generate_git_tag_command(2, "v1", false, "", "origin", true).unwrap().command,
            "git push -f origin v1"
        );
        assert_eq!(generate_git_tag_command(3, "", false, "", "", false).unwrap().command, "git tag --list");
        assert_eq!(
            generate_git_remote_command(0, "origin", "https://x/y.git").unwrap().command,
            "git remote add origin https://x/y.git"
        );
        assert_eq!(
            generate_git_remote_command(3, "", "").unwrap().command,
            "git remote show origin"
        );
        assert_eq!(
            generate_git_revert_command("abc", true, true, false, Some(2)).unwrap().command,
            "git revert -n --no-edit -m 2 abc"
        );
    }

    #[test]
    fn git_templates_cover_reference() {
        let templates = get_git_command_templates();
        assert_eq!(templates.len(), 8);
        assert_eq!(templates[0].command, "git init");
    }

    #[test]
    fn docker_run_and_build() {
        let run = generate_docker_run_command(
            "nginx:alpine",
            true,
            false,
            true,
            true,
            "web",
            "bridge",
            "always",
            &["80:80".to_string()],
            &["/data:/data".to_string()],
            &["A=1".to_string()],
            "nginx -g 'daemon off;'",
        )
        .unwrap();
        assert_eq!(
            run.command,
            "docker run -d --rm --privileged --name web --network bridge --restart always -p 80:80 -v /data:/data -e A=1 nginx:alpine nginx -g 'daemon off;'"
        );
        assert!(run.warnings[0].contains("privileged"));
        let build = generate_docker_build_command(
            ".",
            "app:1",
            "Dockerfile",
            &["A=1".to_string()],
            true,
            true,
            "prod",
            "linux/amd64",
        )
        .unwrap();
        assert_eq!(
            build.command,
            "docker build -t app:1 -f Dockerfile --no-cache --pull --rm --target prod --platform linux/amd64 --build-arg A=1 ."
        );
    }

    #[test]
    fn docker_compose_exec_logs() {
        let up = generate_docker_compose_command(
            0, "c.yml", "proj", &["web".to_string()], true, true, false, true, false, None,
        )
        .unwrap();
        assert_eq!(up.command, "docker compose -f c.yml -p proj up -d --build --remove-orphans web");
        let down = generate_docker_compose_command(
            1, "", "", &[], false, false, true, false, false, None,
        )
        .unwrap();
        assert_eq!(down.command, "docker compose down -v");
        assert!(down.warnings[0].contains("关联卷"));
        let logs = generate_docker_compose_command(
            6, "", "", &[], false, false, false, false, true, Some(50),
        )
        .unwrap();
        assert_eq!(logs.command, "docker compose logs -f --tail 50");
        assert_eq!(
            generate_docker_exec_command("web", "/bin/sh", true, false, "root", "/app", &["A=1".to_string()])
                .unwrap()
                .command,
            "docker exec -it -u root -w /app -e A=1 web /bin/sh"
        );
        assert_eq!(
            generate_docker_logs_command("web", true, Some(100), true, "10m", "").unwrap().command,
            "docker logs -f -t --tail 100 --since 10m web"
        );
    }

    #[test]
    fn docker_ps_images_container_network_volume_prune_cp() {
        assert_eq!(
            generate_docker_ps_command(true, true, true, "status=running", "table").unwrap().command,
            "docker ps -a -q -s --filter status=running --format table"
        );
        assert_eq!(
            generate_docker_images_command(true, true, true, "", "").unwrap().command,
            "docker images -a -q --digests"
        );
        let rm = generate_docker_container_command(3, &["a".to_string(), "b".to_string()], true, true, None).unwrap();
        assert_eq!(rm.command, "docker rm -f -v a b");
        assert!(rm.warnings[0].contains("删除容器"));
        assert_eq!(
            generate_docker_container_command(0, &["a".to_string()], false, false, Some(5)).unwrap().command,
            "docker stop -t 5 a"
        );
        assert!(generate_docker_container_command(0, &[], false, false, None).is_err());
        assert_eq!(
            generate_docker_network_command(0, "mynet", "bridge", "172.20.0.0/16", "", true, true, "", "", "", false)
                .unwrap()
                .command,
            "docker network create -d bridge --subnet 172.20.0.0/16 --internal --attachable mynet"
        );
        assert_eq!(
            generate_docker_network_command(4, "mynet", "", "", "", false, false, "web", "172.20.0.5", "alias", false)
                .unwrap()
                .command,
            "docker network connect --ip 172.20.0.5 --alias alias mynet web"
        );
        assert_eq!(
            generate_docker_network_command(6, "", "", "", "", false, false, "", "", "", false).unwrap().command,
            "docker network prune -f"
        );
        assert_eq!(
            generate_docker_volume_command(0, "data", "local", &["a=b".to_string()], &["o=x".to_string()], "", false, false)
                .unwrap()
                .command,
            "docker volume create -d local --label a=b -o o=x data"
        );
        assert_eq!(
            generate_docker_volume_command(4, "", "", &[], &[], "", false, true).unwrap().command,
            "docker volume prune -f -a"
        );
        assert_eq!(
            generate_docker_prune_command(true, true, true, "until=24h").unwrap().command,
            "docker system prune -f -a --volumes --filter until=24h"
        );
        let cp = generate_docker_cp_command("./a", "web:/app", true, true).unwrap();
        assert_eq!(cp.command, "docker cp -a -L ./a web:/app");
        assert!(cp.warnings[0].contains("复制到容器"));
    }

    #[test]
    fn docker_service_generators() {
        let created = generate_docker_service_create_command(
            "nginx:alpine",
            "web",
            Some(3),
            &["80:80".to_string()],
            &["overlay".to_string()],
            "",
            "256m",
            &[],
        )
        .unwrap();
        assert_eq!(
            created.command,
            "docker service create --name web --replicas 3 --publish 80:80 --network overlay --limit-memory 256m nginx:alpine"
        );
        let updated = generate_docker_service_update_command(
            "web",
            "nginx:1.27",
            Some(5),
            &["8080:80".to_string()],
            &[],
            "",
            &[],
        )
        .unwrap();
        assert_eq!(
            updated.command,
            "docker service update --image nginx:1.27 --replicas 5 --publish-add 8080:80 web"
        );
        assert_eq!(
            generate_docker_service_scale_command("web", "7").unwrap().command,
            "docker service scale web=7"
        );
        assert_eq!(
            generate_docker_service_logs_command("web", true, true, Some(20)).unwrap().command,
            "docker service logs --follow --timestamps --tail 20 web"
        );
        assert_eq!(generate_docker_service_ls_command().command, "docker service ls");
        assert!(generate_docker_service_rm_command(&[]).is_err());
        assert_eq!(
            generate_docker_service_rm_command(&["web".to_string()]).unwrap().command,
            "docker service rm web"
        );
    }

    #[test]
    fn swarm_and_stack_generators() {
        assert_eq!(
            generate_docker_swarm_init_command("192.168.1.10", "", true).unwrap().command,
            "docker swarm init --advertise-addr 192.168.1.10 --force-new-cluster"
        );
        assert_eq!(
            generate_docker_swarm_join_command("192.168.1.10:2377", "TOKEN", "", "").unwrap().command,
            "docker swarm join --token TOKEN 192.168.1.10:2377"
        );
        assert!(generate_docker_swarm_join_command("192.168.1.10:2377", "", "", "").is_err());
        assert_eq!(generate_docker_swarm_leave_command(true).command, "docker swarm leave --force");
        assert_eq!(
            generate_docker_swarm_update_command(Some(true), "2160h", "5s").command,
            "docker swarm update --autolock=true --cert-expiry 2160h --dispatcher-heartbeat 5s"
        );
        assert_eq!(generate_docker_swarm_unlock_command().command, "docker swarm unlock");
        let deploy = generate_docker_stack_deploy_command(
            "web",
            &["a.yml".to_string(), "b.yml".to_string()],
            true,
            true,
            "always",
        )
        .unwrap();
        assert_eq!(
            deploy.command,
            "docker stack deploy -c a.yml -c b.yml --with-registry-auth --prune web"
        );
        assert!(generate_docker_stack_deploy_command("web", &[], false, false, "").is_err());
        assert_eq!(generate_docker_stack_ls_command().command, "docker stack ls");
        assert_eq!(
            generate_docker_stack_ps_command("web").unwrap().command,
            "docker stack ps web"
        );
        assert_eq!(
            generate_docker_stack_services_command("web").unwrap().command,
            "docker stack services web"
        );
        assert_eq!(
            generate_docker_stack_rm_command(&["web".to_string()]).unwrap().command,
            "docker stack rm web"
        );
    }

    fn nginx_options(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn nginx_reverse_proxy_and_validation() {
        let options = nginx_options(&[
            ("serverName", "api.example.com"),
            ("listenPort", "443"),
            ("proxyPass", "http://127.0.0.1:9000"),
            ("proxyTimeout", "30"),
            ("websocket", "true"),
        ]);
        let result = generate_nginx_config(NginxTemplate::ReverseProxy, &options);
        assert!(result.error.is_none());
        assert!(result.config.contains("listen 443;"));
        assert!(result.config.contains("proxy_pass http://127.0.0.1:9000;"));
        assert!(result.config.contains("proxy_connect_timeout 30s;"));
        assert!(result.config.contains("Upgrade $http_upgrade"));
        assert!(validate_nginx_config(&result.config).is_empty());

        let bad = generate_nginx_config(
            NginxTemplate::ReverseProxy,
            &nginx_options(&[("serverName", "a;b"), ("listenPort", "70000")]),
        );
        let error = bad.error.unwrap();
        assert!(error.contains("危险字符"));
        assert!(error.contains("1-65535"));
    }

    #[test]
    fn nginx_static_spa_ssl() {
        let static_site = generate_nginx_config(
            NginxTemplate::StaticSite,
            &nginx_options(&[("rootPath", "/srv/www"), ("gzip", "true"), ("cacheControl", "true")]),
        );
        assert!(static_site.config.contains("root /srv/www;"));
        assert!(static_site.config.contains("gzip on;"));
        assert!(static_site.config.contains("expires 30d;"));

        let spa = generate_nginx_config(NginxTemplate::Spa, &nginx_options(&[]));
        assert!(spa.config.contains("try_files $uri $uri/ /index.html;"));
        assert!(spa.warnings[0].contains("回退"));

        let ssl = generate_nginx_config(
            NginxTemplate::Ssl,
            &nginx_options(&[("serverName", "a.example.com"), ("hsts", "true")]),
        );
        assert!(ssl.config.contains("return 301 https://$server_name$request_uri;"));
        assert!(ssl.config.contains("ssl_certificate /etc/nginx/ssl/cert.pem;"));
        assert!(ssl.config.contains("Strict-Transport-Security"));
        assert!(ssl.warnings[0].contains("HSTS"));
    }

    #[test]
    fn nginx_load_balance_rate_limit_cors_upload() {
        let lb = generate_nginx_config(
            NginxTemplate::LoadBalance,
            &nginx_options(&[
                ("upstreamName", "backend"),
                ("servers", "127.0.0.1:8001,127.0.0.1:8002"),
                ("algorithm", "ip_hash"),
            ]),
        );
        assert!(lb.config.contains("upstream backend {"));
        assert!(lb.config.contains("ip_hash;"));
        assert!(lb.config.contains("server 127.0.0.1:8002;"));
        assert!(lb.warnings[0].contains("后端节点数：2"));

        let rate = generate_nginx_config(
            NginxTemplate::RateLimit,
            &nginx_options(&[("zoneName", "api"), ("rateLimit", "5"), ("burstLimit", "10")]),
        );
        assert!(rate.config.contains("limit_req_zone $binary_remote_addr zone=api:10m rate=5r/s;"));
        assert!(rate.config.contains("limit_req zone=api burst=10 nodelay;"));

        let cors = generate_nginx_config(NginxTemplate::Cors, &nginx_options(&[]));
        assert!(cors.config.contains("Access-Control-Allow-Origin \"*\";"));
        assert!(cors.warnings[0].contains("所有来源"));

        let upload = generate_nginx_config(NginxTemplate::FileUpload, &nginx_options(&[("maxBodySize", "50")]));
        assert!(upload.config.contains("client_max_body_size 50m;"));
        assert!(upload.config.contains("location /upload {"));

        assert!(validate_nginx_config("").contains(&"配置为空".to_string()));
        let warnings = validate_nginx_config("server {\n  proxy_pass http://127.0.0.1:8080;");
        assert!(warnings.iter().any(|item| item.contains("花括号")));
        assert!(warnings.iter().any(|item| item.contains("默认后端地址")));
    }

    #[test]
    fn nginx_template_fields_cover_all_templates() {
        assert_eq!(NginxTemplate::ALL.len(), 8);
        for template in NginxTemplate::ALL {
            assert!(!nginx_template_fields(template).is_empty());
        }
        let fields = nginx_template_fields(NginxTemplate::ReverseProxy);
        assert_eq!(fields[0].key, "proxyPass");
        assert_eq!(fields[2].kind, "checkbox");
    }
}
