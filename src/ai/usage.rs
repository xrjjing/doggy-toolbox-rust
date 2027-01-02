//! 对话内部用量记录：从历史轮次的既有 metrics 生成统计行，旧数据缺字段时如实留空。
use super::{Assistant, Chat, Turn};
use super::dashboard::{Row, turn_outcome};
use std::path::Path;

/// 只保留工作目录末级目录名，避免完整路径进入用量统计。
pub(super) fn project_name(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned()
}

fn row_for(chat: &Chat, turn: &Turn) -> Option<Row> {
    let metrics = turn.metrics.as_ref()?;
    // 没有 token 计数的 metrics（例如旧版导入的轮次）不生成用量行，也不从 usage 文本反推。
    if metrics.input.is_none() && metrics.output.is_none() {
        return None;
    }
    let read = metrics.cache_read.unwrap_or(0);
    let write = metrics.cache_write.unwrap_or(0);
    // 现有指标的 input 含缓存读写，统计行按净输入扣减；output 已是含推理的完整输出。
    let input = metrics
        .input
        .unwrap_or(0)
        .saturating_sub(read)
        .saturating_sub(write);
    let project = if turn.project.is_empty() {
        chat.session
            .as_ref()
            .map(|session| project_name(&session.cwd))
            .unwrap_or_default()
    } else {
        turn.project.clone()
    };
    Some(Row {
        ts: turn.ts.unwrap_or(0),
        agent: turn.provider.clone(),
        model: turn.model.clone(),
        project,
        input,
        output: metrics.output.unwrap_or(0),
        read,
        write,
        cost: metrics.cost,
        requests: metrics.requests,
        // 旧记录或未计时轮次为 0，按缺失留空而不写 0。
        elapsed_ms: (turn.elapsed_ms > 0).then_some(turn.elapsed_ms),
        // 内部轮次按持久化的 error 标记判三态；不从耗时或缺失字段推测结果。
        outcome: Some(turn_outcome(&turn.error)),
        local: true,
    })
}

impl Assistant {
    /// 汇总所有会话中带有效 metrics 的轮次；旧记录缺时间戳时 ts 保持 0，不伪造日期。
    pub(crate) fn usage_rows(&self) -> Vec<Row> {
        self.history
            .iter()
            .flat_map(|chat| chat.turns.iter().filter_map(|turn| row_for(chat, turn)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::project_name;
    use crate::ai::{Assistant, Chat, Metrics, Session, Turn};

    fn metrics(input: Option<u64>, output: Option<u64>, read: Option<u64>, write: Option<u64>) -> Metrics {
        Metrics {
            input,
            output,
            cache_read: read,
            cache_write: write,
            context_used: None,
            context_limit: None,
            mcp: 0,
            requests: None,
            cost: None,
        }
    }

    #[test]
    fn usage_rows_convert_existing_metrics_to_net_input_and_basename_project() {
        let chat = Chat {
            title: "会话".into(),
            session: Some(Session {
                cwd: "/workspace/demo-project".into(),
                provider: "pi".into(),
                model: "alias".into(),
                effort: String::new(),
            }),
            turns: vec![
                Turn {
                    provider: "claude".into(),
                    model: "claude-sonnet-4-6".into(),
                    metrics: Some(metrics(Some(1000), Some(200), Some(300), Some(50))),
                    elapsed_ms: 1500,
                    ..Default::default()
                },
                Turn {
                    provider: "codex".into(),
                    model: String::new(),
                    ts: Some(1_700_000_000),
                    project: "other-project".into(),
                    metrics: Some(Metrics {
                        input: Some(300),
                        output: Some(80),
                        cache_read: Some(100),
                        cache_write: Some(20),
                        context_used: None,
                        context_limit: None,
                        mcp: 0,
                        requests: Some(1),
                        cost: Some(0.002),
                    }),
                    ..Default::default()
                },
                // 只有用量文本没有 metrics 的旧轮次不参与统计。
                Turn {
                    provider: "pi".into(),
                    usage: "5 输入 / 2 输出".into(),
                    ..Default::default()
                },
                // 只有 mcp 计数的空 metrics 不构成有效用量。
                Turn {
                    provider: "pi".into(),
                    metrics: Some(metrics(None, None, None, None)),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![chat],
            ..Default::default()
        };
        let rows = assistant.usage_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ts, 0);
        assert_eq!(rows[0].agent, "claude");
        assert_eq!(rows[0].model, "claude-sonnet-4-6");
        assert_eq!(rows[0].project, "demo-project");
        assert_eq!(rows[0].input, 650);
        assert_eq!(rows[0].output, 200);
        assert_eq!(rows[0].read, 300);
        assert_eq!(rows[0].write, 50);
        assert_eq!(rows[0].cost, None);
        assert_eq!(rows[0].requests, None);
        assert_eq!(rows[0].elapsed_ms, Some(1500));
        assert!(rows[0].local);
        assert_eq!(rows[1].ts, 1_700_000_000);
        assert_eq!(rows[1].agent, "codex");
        assert_eq!(rows[1].model, "");
        assert_eq!(rows[1].project, "other-project");
        assert_eq!(rows[1].input, 180);
        assert_eq!(rows[1].output, 80);
        assert_eq!(rows[1].read, 100);
        assert_eq!(rows[1].write, 20);
        assert_eq!(rows[1].cost, Some(0.002));
        assert_eq!(rows[1].requests, Some(1));
        assert_eq!(rows[1].elapsed_ms, None);
        assert!(rows[1].local);
    }

    #[test]
    fn usage_rows_classify_internal_turns_and_keep_external_status_unknown() {
        use super::super::dashboard::{Outcome, Row};

        let chat = Chat {
            title: "会话".into(),
            turns: vec![
                Turn {
                    question: "成功".into(),
                    answer: "答".into(),
                    provider: "pi".into(),
                    metrics: Some(metrics(Some(100), Some(20), None, None)),
                    elapsed_ms: 1200,
                    error: String::new(),
                    ..Default::default()
                },
                Turn {
                    question: "停止".into(),
                    answer: "半截".into(),
                    provider: "pi".into(),
                    metrics: Some(metrics(Some(80), Some(10), None, None)),
                    elapsed_ms: 600,
                    error: "已停止生成".into(),
                    ..Default::default()
                },
                Turn {
                    question: "取消".into(),
                    provider: "pi".into(),
                    metrics: Some(metrics(Some(30), None, None, None)),
                    elapsed_ms: 100,
                    error: "请求已取消".into(),
                    ..Default::default()
                },
                Turn {
                    question: "中断".into(),
                    provider: "pi".into(),
                    metrics: Some(metrics(Some(10), None, None, None)),
                    error: "生成中断，未收到完成信号".into(),
                    ..Default::default()
                },
                Turn {
                    question: "失败".into(),
                    provider: "pi".into(),
                    metrics: Some(metrics(Some(20), None, None, None)),
                    elapsed_ms: 300,
                    error: "本机 CLI 调用失败".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![chat],
            ..Default::default()
        };
        let rows = assistant.usage_rows();
        let outcomes: Vec<_> = rows.iter().map(|row| row.outcome).collect();
        assert_eq!(
            outcomes,
            vec![
                Some(Outcome::Success),
                Some(Outcome::Cancelled),
                Some(Outcome::Cancelled),
                Some(Outcome::Cancelled),
                Some(Outcome::Failed),
            ]
        );
        assert_eq!(Row::default().outcome, None, "外部日志缺少可靠结束语义时保持未知");
    }

    #[test]
    fn old_turns_without_usage_fields_stay_compatible_and_use_zero_timestamp() {
        let old: Turn = serde_json::from_str(
            r#"{"question":"旧","answer":"已答","provider":"pi","model":"actual-model","usage":"5 输入 / 2 输出","session":"","error":"","metrics":{"input":100,"output":20,"cache_read":40,"cache_write":10,"mcp":0}}"#,
        )
        .unwrap();
        assert!(old.ts.is_none() && old.project.is_empty());
        let stored = serde_json::to_value(&old).unwrap();
        assert!(stored.get("ts").is_none(), "旧记录重存不能补造日期：{stored}");
        assert!(stored.get("project").is_none());
        assert!(stored["metrics"].get("requests").is_none());
        assert!(stored["metrics"].get("cost").is_none());

        let assistant = Assistant {
            history: vec![Chat {
                title: "旧会话".into(),
                turns: vec![old],
                ..Default::default()
            }],
            ..Default::default()
        };
        let rows = assistant.usage_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ts, 0);
        assert_eq!(rows[0].project, "");
        assert_eq!(rows[0].input, 50);
        assert_eq!(rows[0].output, 20);
        assert_eq!(rows[0].read, 40);
        assert_eq!(rows[0].write, 10);
        assert_eq!(rows[0].cost, None);
        assert_eq!(rows[0].requests, None);
        assert_eq!(rows[0].elapsed_ms, None);
    }

    #[test]
    fn finish_records_unix_seconds_once_and_project_name_is_basename_only() {
        let session = Session {
            provider: "pi".into(),
            cwd: "/workspace/demo-project/".into(),
            ..Default::default()
        };
        let mut turn = Turn::pending("问".into(), &session);
        assert_eq!(turn.project, "demo-project");
        assert!(turn.ts.is_none());
        turn.finish(std::time::Duration::from_millis(5), false);
        let stamp = turn.ts.expect("完成后应记录 Unix 秒时间戳");
        assert!(stamp > 1_600_000_000);
        turn.finish(std::time::Duration::from_millis(6), true);
        assert_eq!(turn.ts, Some(stamp));
        assert_eq!(project_name("/workspace/demo-project/"), "demo-project");
        assert_eq!(project_name("  "), "");
        assert_eq!(project_name("/"), "");
    }
}
