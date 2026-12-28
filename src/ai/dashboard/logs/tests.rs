//! 日志扫描夹具测试：全部使用临时目录，不读取真实用户日志或真实数据目录。
use super::*;
use crate::ai::dashboard::Row;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[test]
fn row_keys_preserve_cache_format_and_order() {
    let encoded = r#""000000000000000000000000000000ff""#;
    let key: RowKey = serde_json::from_str(encoded).unwrap();
    assert_eq!(serde_json::to_string(&key).unwrap(), encoded);
    assert!(key < serde_json::from_str::<RowKey>(r#""00000000000000000000000000000100""#).unwrap());
    assert_eq!(&row_key("abc").0, b"ba7816bf8f01cfea414140de5dae2223");
    assert!(serde_json::from_str::<RowKey>(r#""ff""#).is_err());
}

fn row_by_agent<'a>(rows: &'a [Row], agent: &str) -> Vec<&'a Row> {
    rows.iter().filter(|r| r.agent == agent).collect()
}

fn write_jsonl(path: &Path, lines: &[&str], trailing_newline: bool) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let mut text = lines.join("\n");
    if trailing_newline {
        text.push('\n');
    }
    fs::write(path, text).unwrap();
}

fn fixture_sources(root: &Path) -> Sources {
    Sources {
        pi_sessions: root.join("pi"),
        claude_projects: root.join("claude/projects"),
        codex_home: root.join("codex"),
    }
}

#[test]
fn pi_dedupes_copies_and_handles_half_line_truncation() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = fixture_sources(tmp.path());
    let cache_path = tmp.path().join("data/usage-cache.json");
    let session_a = sources.pi_sessions.join("--tmp-project-a--/s1.jsonl");
    let session_b = sources.pi_sessions.join("--tmp-project-b--/s2.jsonl");
    let header = r#"{"type":"session","id":"s1","cwd":"/secret/root/ProjectA","timestamp":"2026-01-02T03:04:05.000Z"}"#;
    let model =
        r#"{"type":"model_change","id":"m1","modelId":"anthropic/claude-sonnet-4-5-20260101"}"#;
    let response = r#"{"type":"message","id":"entry-1","timestamp":"2026-01-02T03:04:06.000Z","message":{"role":"assistant","model":"anthropic/claude-sonnet-4-5-20260101","timestamp":1767323045000,"durationMs":1000,"content":[{"type":"text","text":"secret-chat-text"}],"usage":{"input":100,"output":20,"cacheRead":30,"cacheWrite":40,"reasoning":5,"cost":{"total":0.012,"totalFromProvider":true}}}}"#;
    write_jsonl(&session_a, &[header, model, response], true);
    write_jsonl(
        &session_b,
        &[r#"{"type":"session","id":"s2"}"#, response],
        true,
    );
    let (rows, errors) = scan_sources(&sources, &cache_path).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pi = row_by_agent(&rows, "pi");
    assert_eq!(pi.len(), 1);
    let row = pi[0];
    assert_eq!(row.ts, 1767323046);
    assert_eq!(row.model, "claude-sonnet-4-5");
    assert_eq!(row.project, "ProjectA");
    assert_eq!(
        (row.input, row.output, row.read, row.write),
        (100, 20, 30, 40)
    );
    assert_eq!(row.cost, Some(0.012));
    assert_eq!(row.requests, Some(1));
    assert!(!row.local);

    // 缓存不落完整路径与对话内容。
    let cache_text = fs::read_to_string(&cache_path).unwrap();
    assert!(!cache_text.contains("/secret/root"));
    assert!(!cache_text.contains("secret-chat-text"));

    // 半行先不记账，补完换行后再增量读入。
    let second = r#"{"type":"message","id":"entry-2","timestamp":"2026-01-02T03:05:06.000Z","message":{"role":"assistant","model":"anthropic/claude-sonnet-4-5","timestamp":1767323105000,"durationMs":1000,"usage":{"input":10,"output":2,"cacheRead":0,"cacheWrite":0,"cost":{"total":0,"totalFromProvider":true}}}}"#;
    {
        let mut text = fs::read_to_string(&session_a).unwrap();
        text.push_str(second);
        fs::write(&session_a, text).unwrap();
    }
    let (rows, _) = scan_sources(&sources, &cache_path).unwrap();
    assert_eq!(row_by_agent(&rows, "pi").len(), 1);
    {
        let mut text = fs::read_to_string(&session_a).unwrap();
        text.push('\n');
        fs::write(&session_a, text).unwrap();
    }
    let (rows, _) = scan_sources(&sources, &cache_path).unwrap();
    let pi = row_by_agent(&rows, "pi");
    assert_eq!(pi.len(), 2);
    assert!(pi.iter().any(|r| r.ts == 1767323106 && r.output == 2));

    // 文件被截断重写后，旧记录不能残留。
    let replacement = r#"{"type":"message","id":"entry-3","timestamp":"2026-01-02T03:06:06.000Z","message":{"role":"assistant","model":"gpt-5","timestamp":1767323165000,"durationMs":1000,"usage":{"input":7,"output":3}}}"#;
    write_jsonl(&session_a, &[replacement], true);
    fs::remove_file(&session_b).unwrap();
    let (rows, _) = scan_sources(&sources, &cache_path).unwrap();
    let pi = row_by_agent(&rows, "pi");
    assert_eq!(pi.len(), 1);
    assert_eq!(pi[0].input, 7);
}

#[test]
fn claude_keeps_final_message_and_skips_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = fixture_sources(tmp.path());
    let cache_path = tmp.path().join("data/usage-cache.json");
    let session = sources.claude_projects.join("-tmp-Proj/session.jsonl");
    let partial = r#"{"type":"assistant","timestamp":"2026-02-01T10:00:00.000Z","cwd":"/tmp/Proj","message":{"id":"msg_1","model":"claude-sonnet-4-5-20250929","usage":{"input_tokens":50,"output_tokens":10,"cache_read_input_tokens":5,"cache_creation_input_tokens":0}}}"#;
    let final_line = r#"{"type":"assistant","timestamp":"2026-02-01T10:00:01.000Z","cwd":"/tmp/Proj","message":{"id":"msg_1","model":"claude-sonnet-4-5-20250929","stop_reason":"end_turn","usage":{"input_tokens":50,"output_tokens":25,"cache_read_input_tokens":5,"cache_creation_input_tokens":15,"cache_creation":{"ephemeral_1h_input_tokens":7}}}}"#;
    let zero = r#"{"type":"assistant","timestamp":"2026-02-01T10:00:02.000Z","cwd":"/tmp/Proj","message":{"id":"msg_zero","model":"claude-sonnet-4-5","stop_reason":"end_turn","usage":{"input_tokens":0,"output_tokens":0}}}"#;
    write_jsonl(&session, &[partial, final_line, zero], true);
    let other = sources.claude_projects.join("-tmp-Proj/session2.jsonl");
    write_jsonl(&other, &[partial], true);
    #[cfg(unix)]
    {
        let target = tmp.path().join("outside.jsonl");
        write_jsonl(
            &target,
            &[
                r#"{"type":"assistant","timestamp":"2026-02-01T10:00:03.000Z","cwd":"/tmp/Proj","message":{"id":"msg_link","model":"claude-sonnet-4-5","stop_reason":"end_turn","usage":{"input_tokens":9,"output_tokens":9}}}"#,
            ],
            true,
        );
        let link = sources.claude_projects.join("-tmp-Proj/link.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
    }
    let (rows, errors) = scan_sources(&sources, &cache_path).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let claude = row_by_agent(&rows, "claude");
    // symlink 被跳过；同 id 只保留终态（含 stop_reason 且 output 最大）。
    assert_eq!(claude.len(), 1);
    let row = claude[0];
    assert_eq!(row.ts, 1769940001);
    assert_eq!(row.model, "claude-sonnet-4-5");
    assert_eq!(row.project, "Proj");
    assert_eq!(
        (row.input, row.output, row.read, row.write),
        (50, 25, 5, 15)
    );
    assert_eq!(row.requests, Some(1));
    assert_eq!(row.cost, None);
}

#[test]
fn codex_uses_high_water_and_skips_replayed_parent_history() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = fixture_sources(tmp.path());
    let cache_path = tmp.path().join("data/usage-cache.json");
    let dir = sources.codex_home.join("sessions/2026/01/01");
    let parent_id = "11111111-1111-1111-1111-111111111111";
    let child_id = "22222222-2222-2222-2222-222222222222";
    let parent_path = dir.join(format!("rollout-2026-01-01T10-00-00-{parent_id}.jsonl"));
    let child_path = dir.join(format!("rollout-2026-01-01T10-01-40-{child_id}.jsonl"));
    let parent_meta = format!(
        r#"{{"timestamp":"2026-01-01T10:00:00Z","type":"session_meta","payload":{{"id":"{parent_id}","cwd":"/Users/x/Proj","instructions":"ignore-me"}}}}"#
    );
    let turn = r#"{"timestamp":"2026-01-01T10:00:01Z","type":"turn_context","payload":{"model":"gpt-5-codex"}}"#;
    let tc = |ts: &str,
              input: u64,
              cached: u64,
              write: u64,
              output: u64,
              last: Option<(u64, u64, u64, u64)>|
     -> String {
        let total = format!(
            r#"{{"input_tokens":{input},"cached_input_tokens":{cached},"cache_write_input_tokens":{write},"output_tokens":{output},"total_tokens":{}}}"#,
            input + output
        );
        let last_json = last.map(|(i, c, w, o)| {
                format!(
                    r#","last_token_usage":{{"input_tokens":{i},"cached_input_tokens":{c},"cache_write_input_tokens":{w},"output_tokens":{o},"total_tokens":{}}}"#,
                    i + o
                )
            }).unwrap_or_default();
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{total}{last_json}}}}}}}"#
        )
    };
    let parent_lines = vec![
        parent_meta.clone(),
        turn.to_string(),
        tc(
            "2026-01-01T10:00:10Z",
            100,
            20,
            5,
            10,
            Some((100, 20, 5, 10)),
        ),
        tc("2026-01-01T10:01:00Z", 150, 20, 5, 15, Some((50, 0, 0, 5))),
        // 重复快照不计请求。
        tc("2026-01-01T10:01:05Z", 150, 20, 5, 15, Some((50, 0, 0, 5))),
        // 仅 total 的新增量按高水位计差，请求数未知。
        tc("2026-01-01T10:02:00Z", 200, 20, 5, 25, None),
    ];
    let parent_refs: Vec<&str> = parent_lines.iter().map(String::as_str).collect();
    write_jsonl(&parent_path, &parent_refs, true);

    let child_meta = format!(
        r#"{{"timestamp":"2026-01-01T10:01:30Z","type":"session_meta","payload":{{"id":"{child_id}","forked_from_id":"{parent_id}","cwd":"/Users/x/Proj"}}}}"#
    );
    let child_lines = vec![
        child_meta,
        turn.to_string(),
        tc(
            "2026-01-01T10:00:10Z",
            100,
            20,
            5,
            10,
            Some((100, 20, 5, 10)),
        ),
        tc("2026-01-01T10:01:00Z", 150, 20, 5, 15, Some((50, 0, 0, 5))),
        tc("2026-01-01T10:03:00Z", 260, 20, 5, 35, Some((60, 0, 0, 10))),
    ];
    let child_refs: Vec<&str> = child_lines.iter().map(String::as_str).collect();
    write_jsonl(&child_path, &child_refs, true);

    let (rows, errors) = scan_sources(&sources, &cache_path).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let codex = row_by_agent(&rows, "codex");
    // 父 3 条 + 子新增 1 条；子重放父历史不重复计。
    assert_eq!(codex.len(), 4);
    let inputs: u64 = codex.iter().map(|r| r.input).sum();
    let outputs: u64 = codex.iter().map(|r| r.output).sum();
    assert_eq!(inputs, 75 + 50 + 50 + 60);
    assert_eq!(outputs, 10 + 5 + 10 + 10);
    let read: u64 = codex.iter().map(|r| r.read).sum();
    let write: u64 = codex.iter().map(|r| r.write).sum();
    assert_eq!((read, write), (20, 5));
    let unknown_requests = codex.iter().filter(|r| r.requests.is_none()).count();
    assert_eq!(unknown_requests, 1);
    assert_eq!(codex.iter().filter(|r| r.requests == Some(1)).count(), 3);
}

#[test]
fn pi_reads_subagent_session_four_levels_deep() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = fixture_sources(tmp.path());
    let cache_path = tmp.path().join("data/usage-cache.json");
    let path = sources
        .pi_sessions
        .join("--tmp-proj--/2026-01-01T00-00-00_parent/run-id/run-0/session.jsonl");
    let lines = [
        r#"{"type":"session","id":"sub","cwd":"/tmp/SubProj"}"#,
        r#"{"type":"message","id":"sub-entry","timestamp":"2026-01-03T00:00:00.000Z","message":{"role":"assistant","model":"gpt-5","timestamp":1767400000000,"durationMs":1000,"usage":{"input":11,"output":4,"cacheRead":0,"cacheWrite":0}}}"#,
    ];
    write_jsonl(&path, &lines, true);
    let (rows, errors) = scan_sources(&sources, &cache_path).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let pi = row_by_agent(&rows, "pi");
    assert_eq!(pi.len(), 1);
    assert_eq!(pi[0].project, "SubProj");
    assert_eq!((pi[0].input, pi[0].output), (11, 4));
}

#[test]
fn resolves_isolated_paths_from_environment() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let data = tmp.path().join("isolated-data");
    let env = |name: &str| match name {
        "DOGGY_DATA_DIR" => Some(data.to_string_lossy().to_string()),
        "PI_CODING_AGENT_SESSION_DIR" => {
            Some(tmp.path().join("pi-in").to_string_lossy().to_string())
        }
        "CLAUDE_CONFIG_DIR" => Some(tmp.path().join("claude-in").to_string_lossy().to_string()),
        "CODEX_HOME" => Some(tmp.path().join("codex-in").to_string_lossy().to_string()),
        _ => None,
    };
    assert_eq!(
        default_cache_path(&env),
        Some(data.join("usage-cache.json"))
    );
    let sources = resolve_sources(&home, &env);
    assert_eq!(sources.pi_sessions, tmp.path().join("pi-in"));
    assert_eq!(
        sources.claude_projects,
        tmp.path().join("claude-in/projects")
    );
    assert_eq!(sources.codex_home, tmp.path().join("codex-in"));
}

#[test]
fn codex_utf8_across_64_byte_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = fixture_sources(tmp.path());
    let cache_path = tmp.path().join("data/usage-cache.json");
    let id = "33333333-3333-3333-3333-333333333333";
    let meta = format!(
        r#"{{"timestamp":"2026-01-01T10:00:00Z","type":"session_meta","payload":{{"id":"{id}","cwd":"/tmp/Proj"}}}}"#
    );
    let turn = r#"{"timestamp":"2026-01-01T10:00:01Z","type":"turn_context","payload":{"model":"gpt-5-codex"}}"#;
    let payload = format!(
        r#"{{"type":"token_count","note":"{}","info":{{"total_token_usage":{{"input_tokens":10,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":2,"total_tokens":12}},"last_token_usage":{{"input_tokens":10,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":2,"total_tokens":12}}}}}}"#,
        "中".repeat(30)
    );
    let line =
        format!(r#"{{"timestamp":"2026-01-01T10:00:10Z","type":"event_msg","payload":{payload}}}"#);
    let payload_at = line.find("\"payload\":").unwrap() + "\"payload\":".len();
    assert!(line.len() > payload_at + 64);
    assert!(
        !line.is_char_boundary(payload_at + 64),
        "夹具必须让第 64 字节落在中文字符内部"
    );

    let dir = sources.codex_home.join("sessions/2026/01/01");
    let normal = dir.join(format!("rollout-2026-01-01T10-00-00-{id}.jsonl"));
    write_jsonl(&normal, &[&meta, turn, &line], true);
    // 文件名中文字符跨过旧版 trailing/leading id 的字节切片边界，不能 panic。
    let tricky = dir.join(format!("rollout-{}a_{id}.jsonl", "中".repeat(30)));
    write_jsonl(&tricky, &[&meta, turn, &line], true);

    let (rows, errors) = scan_sources(&sources, &cache_path).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let codex = row_by_agent(&rows, "codex");
    assert_eq!(codex.len(), 1);
    assert_eq!((codex[0].input, codex[0].output), (10, 2));
}

/// 用量验收用例：只打印聚合数字与告警，不输出路径、模型名、项目名等隐私。
/// 默认被忽略；必须显式提供隔离的 DOGGY_DATA_DIR 后才允许运行。
#[test]
#[ignore = "需要显式设置隔离的 DOGGY_DATA_DIR，使用 --ignored live_usage_scan 运行"]
fn live_usage_scan() {
    let data_dir = std::env::var_os("DOGGY_DATA_DIR")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .expect("live_usage_scan 必须显式设置隔离的 DOGGY_DATA_DIR");
    if let Some(real) = dirs::data_local_dir().map(|d| d.join("doggy-toolbox-rust")) {
        let canonical = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let data = canonical(&data_dir);
        let real = canonical(&real);
        assert_ne!(data, real, "DOGGY_DATA_DIR 不能指向真实数据目录");
        assert!(
            !data.starts_with(&real),
            "DOGGY_DATA_DIR 不能位于真实数据目录下"
        );
    }

    let started = Instant::now();
    let (rows, warnings) = match super::scan() {
        Ok(result) => result,
        Err(error) => panic!("用量日志扫描失败：{error}"),
    };
    let elapsed = started.elapsed();

    assert!(
        rows.iter().all(|row| !row.local),
        "日志扫描结果不应含内部记录"
    );
    let mut by_agent: BTreeMap<&str, (u64, [u64; 4])> = BTreeMap::new();
    let mut overall = [0u64; 4];
    for row in &rows {
        let item = by_agent.entry(row.agent.as_str()).or_insert((0, [0; 4]));
        item.0 += 1;
        let parts = [row.input, row.output, row.read, row.write];
        for (slot, value) in item.1.iter_mut().zip(parts) {
            *slot = slot.saturating_add(value);
        }
        for (slot, value) in overall.iter_mut().zip(parts) {
            *slot = slot.saturating_add(value);
        }
    }
    let total_of = |parts: [u64; 4]| {
        parts
            .iter()
            .fold(0u64, |sum, value| sum.saturating_add(*value))
    };
    for agent in ["pi", "claude", "codex"] {
        let (count, parts) = by_agent.remove(agent).unwrap_or((0, [0; 4]));
        println!(
            "{agent}: 记录 {count} 条，输入 {}，输出 {}，缓存读 {}，缓存写 {}，总计 {}",
            parts[0],
            parts[1],
            parts[2],
            parts[3],
            total_of(parts)
        );
    }
    for (agent, (count, parts)) in by_agent {
        println!(
            "{agent}: 记录 {count} 条，输入 {}，输出 {}，缓存读 {}，缓存写 {}，总计 {}",
            parts[0],
            parts[1],
            parts[2],
            parts[3],
            total_of(parts)
        );
    }
    println!(
        "全部: 记录 {} 条，输入 {}，输出 {}，缓存读 {}，缓存写 {}，总计 {}",
        rows.len(),
        overall[0],
        overall[1],
        overall[2],
        overall[3],
        total_of(overall)
    );
    println!("警告: {} 条", warnings.len());
    for warning in &warnings {
        println!("  - {warning}");
    }
    println!("用时: {:.3} 秒", elapsed.as_secs_f64());
}
