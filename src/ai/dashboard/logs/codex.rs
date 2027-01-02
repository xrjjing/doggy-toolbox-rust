//! Codex rollout 日志：sessions 与 archived_sessions 的发现、父会话重放去重与高水位计算。
use super::*;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const CODEX_NEEDLES: &[&[u8]] = &[
    b"\"session_meta\"",
    b"\"turn_context\"",
    b"\"token_usage_record\"",
    b"\"token_count\"",
    b"\"thread_settings_applied\"",
];

#[derive(Clone)]
pub(super) struct RolloutFile {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) rollout_id: String,
    pub(super) leading_id: Option<String>,
    pub(super) size: u64,
    pub(super) mtime_ns: u64,
}

fn is_uuid(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }
    value.bytes().enumerate().all(|(i, b)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

fn trailing_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let start = stem.len().checked_sub(36)?;
    let id = stem.get(start..)?;
    is_uuid(id).then(|| id.to_ascii_lowercase())
}

fn leading_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let start = stem.len().checked_sub(73)?;
    let sep = start + 36;
    if stem.as_bytes().get(sep) != Some(&b'_') {
        return None;
    }
    let id = stem.get(start..sep)?;
    is_uuid(id).then(|| id.to_ascii_lowercase())
}

fn rollout_name(path: &Path) -> Option<String> {
    let file = path.file_name()?.to_str()?;
    let name = file.strip_suffix(".zst").unwrap_or(file);
    if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
        return None;
    }
    trailing_id(name)?;
    Some(name.to_string())
}

fn walk_codex(dir: &Path, levels: usize, out: &mut Vec<PathBuf>, problems: &mut Problems) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_missing(&err) => return,
        Err(_) => {
            problems.dir_failed += 1;
            return;
        }
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_file() {
            if rollout_name(&path).is_some() {
                out.push(path);
            }
            continue;
        }
        if kind.is_dir() && levels > 0 {
            walk_codex(&path, levels - 1, out, problems);
        }
    }
}

pub(super) fn discover_codex(home: &Path, problems: &mut Problems) -> Vec<RolloutFile> {
    let mut paths = Vec::new();
    walk_codex(&home.join("sessions"), 3, &mut paths, problems);
    walk_codex(&home.join("archived_sessions"), 0, &mut paths, problems);
    paths.sort();
    let mut plain: HashSet<String> = HashSet::new();
    for path in &paths {
        if path.extension().and_then(|e| e.to_str()) == Some("zst") {
            continue;
        }
        if let Some(name) = rollout_name(path) {
            plain.insert(name);
        }
    }
    let mut picked: BTreeMap<String, RolloutFile> = BTreeMap::new();
    let mut zst_skipped = 0u64;
    for path in paths {
        let Some(name) = rollout_name(&path) else {
            continue;
        };
        let compressed = path.extension().and_then(|e| e.to_str()) == Some("zst");
        if compressed {
            if !plain.contains(&name) {
                zst_skipped += 1;
            }
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            problems.dir_failed += 1;
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Some(rollout_id) = trailing_id(&name) else {
            continue;
        };
        let entry = RolloutFile {
            leading_id: leading_id(&name),
            rollout_id,
            name: name.clone(),
            path,
            size: meta.len(),
            mtime_ns: file_mtime_ns(&meta),
        };
        match picked.get(&name) {
            Some(prev) if prev.mtime_ns >= entry.mtime_ns => {}
            _ => {
                picked.insert(name, entry);
            }
        }
    }
    problems.codex_zst += zst_skipped;
    picked.into_values().collect()
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct CodexRecord {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<CodexPayload>,
}

#[derive(Deserialize, Default)]
struct CodexPayload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    #[serde(rename = "thread_id")]
    thread_id: Option<String>,
    #[serde(rename = "threadId")]
    thread_id_camel: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "forked_from_id")]
    forked_from_id: Option<String>,
    #[serde(rename = "history_base")]
    history_base: Option<HistoryBase>,
    #[serde(rename = "history_mode")]
    history_mode: Option<String>,
    source: Option<SourceField>,
    model: Option<String>,
    info: Option<CodexInfo>,
    usage: Option<CodexUsage>,
    #[serde(rename = "response_id")]
    response_id: Option<String>,
    #[serde(rename = "rate_limits")]
    rate_limits: Option<RateLimits>,
    #[serde(rename = "thread_settings")]
    thread_settings: Option<ThreadSettings>,
}

#[derive(Deserialize, Default)]
struct HistoryBase {
    thread_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SourceField {
    Obj(CodexSource),
    #[allow(dead_code)]
    Str(String),
}

#[derive(Deserialize, Default)]
struct CodexSource {
    subagent: Option<SubagentField>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SubagentField {
    Obj(Subagent),
    #[allow(dead_code)]
    Str(String),
}

#[derive(Deserialize, Default)]
struct Subagent {
    thread_spawn: Option<ThreadSpawn>,
}

#[derive(Deserialize, Default)]
struct ThreadSpawn {
    parent_thread_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct RateLimits {
    limit_id: Option<String>,
}

#[derive(Deserialize, Default)]
struct ThreadSettings {
    model: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
struct CodexInfo {
    total_token_usage: Option<CodexUsage>,
    last_token_usage: Option<CodexUsage>,
    model: Option<String>,
    model_name: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
struct CodexUsage {
    input_tokens: Option<i64>,
    cached_input_tokens: Option<i64>,
    cache_read_input_tokens: Option<i64>,
    cache_write_input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reasoning_output_tokens: Option<i64>,
    total_tokens: Option<i64>,
}

impl CodexUsage {
    fn has_fields(&self) -> bool {
        self.input_tokens.is_some()
            || self.cached_input_tokens.is_some()
            || self.cache_read_input_tokens.is_some()
            || self.output_tokens.is_some()
            || self.reasoning_output_tokens.is_some()
            || self.total_tokens.is_some()
    }
}

fn codex_read_tokens(usage: Option<&CodexUsage>) -> Option<Tokens> {
    let usage = usage?;
    if !usage.has_fields() {
        return None;
    }
    let input = count_u64(usage.input_tokens);
    let cached = count_u64(usage.cached_input_tokens.or(usage.cache_read_input_tokens));
    let cache_write = count_u64(usage.cache_write_input_tokens);
    let output = count_u64(usage.output_tokens);
    Some(Tokens {
        input,
        cached,
        cache_write,
        output,
    })
}

fn codex_counter(usage: &CodexUsage) -> String {
    let one = |v: Option<i64>| non_neg_u64(v).map(|n| n.to_string()).unwrap_or_default();
    let cached = usage.cached_input_tokens.or(usage.cache_read_input_tokens);
    [
        one(usage.input_tokens),
        one(cached),
        one(usage.output_tokens),
        one(usage.reasoning_output_tokens),
        one(usage.total_tokens),
    ]
    .join(",")
}

fn codex_signature(info: &CodexInfo) -> Option<String> {
    let total = info.total_token_usage.as_ref().map(codex_counter);
    let last = info.last_token_usage.as_ref().map(codex_counter);
    if total.is_none() && last.is_none() {
        return None;
    }
    Some(format!(
        "{}/{}",
        total.as_deref().unwrap_or("-"),
        last.as_deref().unwrap_or("-")
    ))
}

fn tokens_zero(tokens: &Tokens) -> bool {
    tokens.input == 0 && tokens.cached == 0 && tokens.cache_write == 0 && tokens.output == 0
}

fn tokens_counted(tokens: &Tokens) -> bool {
    tokens.input != 0 || tokens.cached != 0 || tokens.output != 0
}

fn tokens_clamp(tokens: &Tokens) -> Tokens {
    let read = tokens.cached.min(tokens.input);
    let write = tokens.cache_write.min(tokens.input - read);
    Tokens {
        input: tokens.input,
        cached: read,
        cache_write: write,
        output: tokens.output,
    }
}

fn tokens_difference(previous: Option<&Tokens>, current: &Tokens) -> Tokens {
    match previous {
        None => current.clone(),
        Some(prev) => Tokens {
            input: current.input.saturating_sub(prev.input),
            cached: current.cached.saturating_sub(prev.cached),
            cache_write: current.cache_write.saturating_sub(prev.cache_write),
            output: current.output.saturating_sub(prev.output),
        },
    }
}

fn tokens_highest(a: &Tokens, b: &Tokens) -> Tokens {
    Tokens {
        input: a.input.max(b.input),
        cached: a.cached.max(b.cached),
        cache_write: a.cache_write.max(b.cache_write),
        output: a.output.max(b.output),
    }
}

fn uuid_norm(value: &str) -> Option<String> {
    let mut id = value.trim();
    if id
        .get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("urn:uuid:"))
    {
        id = &id[9..];
    } else if id.len() >= 2 && id.starts_with('{') && id.ends_with('}') {
        id = &id[1..id.len() - 1];
    }
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        let dashed = format!(
            "{}-{}-{}-{}-{}",
            &id[0..8],
            &id[8..12],
            &id[12..16],
            &id[16..20],
            &id[20..32]
        );
        return is_uuid(&dashed).then(|| dashed.to_ascii_lowercase());
    }
    is_uuid(id).then(|| id.to_ascii_lowercase())
}

fn envelope<'a>(line: &'a str) -> Option<(&'a str, Option<&'a str>, Option<&'a str>)> {
    if !line.starts_with('{') {
        return None;
    }
    let payload = line.find("\"payload\":")?;
    if payload > 512 {
        return None;
    }
    let head = &line[1..payload];
    if head.contains('{') || head.contains('[') {
        return None;
    }
    let kind = json_string_field(head, "\"type\":")?;
    let timestamp = json_string_field(head, "\"timestamp\":");
    let rest = &line[payload + "\"payload\":".len()..];
    let event = if rest.starts_with("{\"type\":") {
        json_string_field(rest, "\"type\":")
    } else {
        None
    };
    Some((kind, event, timestamp))
}

fn json_string_field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let idx = text.find(key)?;
    let rest = text[idx + key.len()..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let value = &rest[..end];
    (!value.contains('\\')).then_some(value)
}

fn codex_relevant(line: &str) -> bool {
    if let Some((kind, event, _)) = envelope(line) {
        if kind != "event_msg" {
            return matches!(kind, "session_meta" | "turn_context" | "token_usage_record");
        }
        if let Some(event) = event {
            return matches!(event, "token_count" | "thread_settings_applied");
        }
    }
    holds_any(line.as_bytes(), CODEX_NEEDLES)
}

#[derive(Clone)]
struct TokenEvent {
    sig: String,
    delta: Tokens,
    n: Option<u64>,
    model: String,
    at: i64,
    replay: bool,
    requests: Option<u64>,
}

struct UsageEvent {
    key: RowKey,
    delta: Tokens,
    model: String,
    at: i64,
    trigger: usize,
}

struct TimelineEvent {
    at_ns: u64,
    sig: String,
}

#[derive(Default)]
struct Timeline {
    events: Vec<TimelineEvent>,
    max_at: Option<u64>,
    untimed: bool,
    high_water: Option<Tokens>,
}

pub(super) struct CodexScanCtx {
    index: HashMap<String, Vec<RolloutFile>>,
    timelines: HashMap<PathBuf, Rc<Timeline>>,
}

impl CodexScanCtx {
    pub(super) fn new(files: &[RolloutFile]) -> Self {
        let mut index: HashMap<String, Vec<RolloutFile>> = HashMap::new();
        for file in files {
            index
                .entry(file.rollout_id.clone())
                .or_default()
                .push(file.clone());
            if let Some(lead) = file.leading_id.as_ref() {
                if lead != &file.rollout_id {
                    index.entry(lead.clone()).or_default().push(file.clone());
                }
            }
        }
        Self {
            index,
            timelines: HashMap::new(),
        }
    }

    fn load_timeline(&mut self, path: &Path) -> Result<Rc<Timeline>, ScanErr> {
        if let Some(timeline) = self.timelines.get(path) {
            return Ok(timeline.clone());
        }
        let timeline = Rc::new(read_timeline(path)?);
        self.timelines.insert(path.to_path_buf(), timeline.clone());
        Ok(timeline)
    }

    fn parent_signatures(
        &mut self,
        parent_id: &str,
        cutoff_ns: u64,
    ) -> Result<Vec<String>, ScanErr> {
        let mut ordered = self.index.get(parent_id).cloned().unwrap_or_default();
        if ordered.is_empty() {
            return Err(ScanErr::Deferred);
        }
        ordered.sort_by(|a, b| a.name.cmp(&b.name));
        struct Segment {
            rollout_id: String,
            timeline: Rc<Timeline>,
            max_at: Option<u64>,
        }
        let mut segments: Vec<Segment> = Vec::new();
        let mut untimed = false;
        for candidate in &ordered {
            let timeline = self.load_timeline(&candidate.path)?;
            untimed |= timeline.untimed;
            if let Some(copy) = segments
                .iter_mut()
                .find(|s| s.rollout_id == candidate.rollout_id)
            {
                let a = before(&copy.timeline, cutoff_ns);
                let b = before(&timeline, cutoff_ns);
                if a != b {
                    return Err(ScanErr::Deferred);
                }
                copy.max_at = match (copy.max_at, timeline.max_at) {
                    (Some(x), Some(y)) => Some(x.min(y)),
                    _ => None,
                };
            } else {
                segments.push(Segment {
                    rollout_id: candidate.rollout_id.clone(),
                    max_at: timeline.max_at,
                    timeline,
                });
            }
        }
        if untimed {
            return Err(ScanErr::Deferred);
        }
        let reached = segments.iter().filter_map(|s| s.max_at).max();
        let settled = ordered.iter().all(|f| f.mtime_ns < cutoff_ns);
        if !settled && (reached.is_none() || reached.unwrap() < cutoff_ns) {
            return Err(ScanErr::Deferred);
        }
        let mut out = Vec::new();
        for segment in &segments {
            out.extend(before(&segment.timeline, cutoff_ns));
        }
        Ok(out)
    }

    fn continuation_baseline(
        &mut self,
        file: &RolloutFile,
        state: &CodexState,
    ) -> Result<Option<Tokens>, ScanErr> {
        if let Some(own) = earlier_page(self, state.thread_id.as_deref(), &file.name)? {
            return Ok(Some(own));
        }
        if let Some(base_id) = state.history_base_id.as_ref() {
            if Some(base_id.as_str()) != state.thread_id.as_deref() {
                if let Some(base) = earlier_page(self, Some(base_id.as_str()), &file.name)? {
                    return Ok(Some(base));
                }
            }
        }
        if state.history_base_id.is_some() {
            return Err(ScanErr::Deferred);
        }
        Ok(None)
    }
}

fn earlier_page(
    ctx: &mut CodexScanCtx,
    id: Option<&str>,
    name: &str,
) -> Result<Option<Tokens>, ScanErr> {
    let Some(id) = id else {
        return Ok(None);
    };
    let mut pages = ctx.index.get(id).cloned().unwrap_or_default();
    pages.sort_by(|a, b| a.name.cmp(&b.name));
    for page in pages.into_iter().rev() {
        if page.name.as_str() >= name {
            continue;
        }
        let timeline = ctx.load_timeline(&page.path)?;
        if let Some(water) = timeline.high_water.clone() {
            return Ok(Some(water));
        }
    }
    Ok(None)
}

fn before(timeline: &Timeline, cutoff_ns: u64) -> Vec<String> {
    timeline
        .events
        .iter()
        .filter(|event| event.at_ns <= cutoff_ns)
        .map(|event| event.sig.clone())
        .collect()
}

fn reach(timeline: &mut Timeline, at: Option<u64>) {
    if let Some(at) = at {
        timeline.max_at = Some(timeline.max_at.map_or(at, |old| old.max(at)));
    }
}

fn timeline_add_line(line: &str, timeline: &mut Timeline) {
    if let Some((kind, event, timestamp)) = envelope(line) {
        let token_record = kind == "event_msg" && event.is_none_or(|e| e == "token_count");
        if !token_record {
            reach(timeline, timestamp.and_then(parse_rfc3339_ns));
            return;
        }
    } else if !codex_relevant(line) {
        return;
    }
    let Ok(record) = serde_json::from_str::<CodexRecord>(line) else {
        return;
    };
    let at = record.timestamp.as_deref().and_then(parse_rfc3339_ns);
    reach(timeline, at);
    if record.kind.as_deref() != Some("event_msg") {
        return;
    }
    let Some(payload) = record.payload.as_ref() else {
        return;
    };
    if payload.kind.as_deref() != Some("token_count") {
        return;
    }
    let Some(info) = payload.info.as_ref() else {
        return;
    };
    let Some(sig) = codex_signature(info) else {
        return;
    };
    let Some(at) = at else {
        timeline.untimed = true;
        return;
    };
    timeline.events.push(TimelineEvent { at_ns: at, sig });
    if let Some(total) = codex_read_tokens(info.total_token_usage.as_ref()) {
        timeline.high_water = Some(match timeline.high_water.take() {
            Some(water) => tokens_highest(&water, &total),
            None => total,
        });
    }
}

fn read_timeline(path: &Path) -> Result<Timeline, ScanErr> {
    let meta = fs::metadata(path).map_err(|_| ScanErr::Failed)?;
    let mut timeline = Timeline::default();
    let _ = for_each_line(path, 0, meta.len(), None, true, |line, _| {
        let Ok(text) = std::str::from_utf8(line) else {
            return Ok(());
        };
        timeline_add_line(text, &mut timeline);
        Ok(())
    })?;
    Ok(timeline)
}

fn source_parent(source: &SourceField) -> Option<String> {
    let SourceField::Obj(source) = source else {
        return None;
    };
    let Some(SubagentField::Obj(subagent)) = source.subagent.as_ref() else {
        return None;
    };
    let spawn = subagent.thread_spawn.as_ref()?;
    spawn
        .parent_thread_id
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

fn codex_set_model(
    state: &mut CodexState,
    raw: &str,
    tokens: &mut [TokenEvent],
    usage: &mut [UsageEvent],
) {
    let normalized = normalize_model(raw);
    if normalized.is_empty() {
        return;
    }
    let was_empty = state.model.is_empty();
    state.model = normalized.clone();
    if !was_empty {
        return;
    }
    for event in tokens.iter_mut() {
        if event.model.is_empty() {
            event.model = normalized.clone();
        }
    }
    for event in usage.iter_mut() {
        if event.model.is_empty() {
            event.model = normalized.clone();
        }
    }
    if let Some(pending) = state.pending.as_mut() {
        if pending.model.is_empty() {
            pending.model = normalized;
        }
    }
}

fn codex_read_meta(state: &mut CodexState, record: &CodexRecord, file: &RolloutFile) {
    state.meta_seen = true;
    state.cutoff_ns = record.timestamp.as_deref().and_then(parse_rfc3339_ns);
    let Some(payload) = record.payload.as_ref() else {
        state.parent_kind = ParentKind::None;
        return;
    };
    state.project = project_name(payload.cwd.as_deref());

    let mut parent_kind = ParentKind::None;
    let mut parent_id: Option<String> = None;
    let forked = non_empty(payload.forked_from_id.as_deref()).map(str::to_string);
    let spawned = payload.source.as_ref().and_then(source_parent);
    match (&forked, &spawned) {
        (Some(a), Some(b)) if a != b => parent_kind = ParentKind::Deferred,
        (Some(a), _) => {
            parent_kind = ParentKind::Parent;
            parent_id = Some(a.clone());
        }
        (None, Some(b)) => {
            parent_kind = ParentKind::Parent;
            parent_id = Some(b.clone());
        }
        (None, None) => {}
    }

    let raw_id = non_empty(payload.id.as_deref())
        .or_else(|| non_empty(payload.thread_id.as_deref()))
        .or_else(|| non_empty(payload.thread_id_camel.as_deref()));
    let thread_id = raw_id.map(|v| uuid_norm(v).unwrap_or_else(|| v.to_string()));
    if let Some(id) = thread_id.as_ref() {
        if id != &file.rollout_id && file.leading_id.as_deref() != Some(id.as_str()) {
            parent_kind = ParentKind::Deferred;
        }
    }
    let raw_base = payload
        .history_base
        .as_ref()
        .and_then(|b| non_empty(b.thread_id.as_deref()));
    let history_base_id = raw_base.map(|v| uuid_norm(v).unwrap_or_else(|| v.to_string()));

    let continuation = if let Some(lead) = file.leading_id.as_deref() {
        Some(lead) == thread_id.as_deref()
            && (payload.history_mode.as_deref() == Some("paginated")
                || history_base_id.is_some()
                || parent_kind == ParentKind::Parent)
    } else {
        history_base_id.is_some() && history_base_id == thread_id
    };
    if continuation {
        parent_kind = ParentKind::Continuation;
    } else if parent_kind == ParentKind::Parent {
        let id = parent_id.as_deref().and_then(uuid_norm);
        match id {
            Some(id) if id == file.rollout_id => parent_kind = ParentKind::Deferred,
            Some(id) => parent_id = Some(id),
            None => parent_kind = ParentKind::Deferred,
        }
    }

    state.thread_id = thread_id;
    state.history_base_id = history_base_id;
    state.parent_kind = parent_kind;
    state.parent_id = if parent_kind == ParentKind::Parent {
        parent_id
    } else {
        None
    };
    state.replay_open = parent_kind == ParentKind::Parent;
    state.replay_pos = 0;
}

#[allow(clippy::too_many_arguments)]
fn codex_token_count(
    payload: &CodexPayload,
    at_ms: i64,
    file: &RolloutFile,
    state: &mut CodexState,
    tokens: &mut Vec<TokenEvent>,
    usage: &mut Vec<UsageEvent>,
    scan: &mut CodexScanCtx,
) -> Result<(), ScanErr> {
    let Some(info) = payload.info.as_ref() else {
        return Ok(());
    };
    let Some(sig) = codex_signature(info) else {
        return Ok(());
    };
    let model = info
        .model
        .clone()
        .or_else(|| info.model_name.clone())
        .or_else(|| payload.model.clone());
    if let Some(model) = model.as_deref() {
        codex_set_model(state, model, tokens, usage);
    }
    let source = payload
        .rate_limits
        .as_ref()
        .and_then(|r| non_empty(r.limit_id.as_deref()))
        .unwrap_or("")
        .to_string();
    let total = codex_read_tokens(info.total_token_usage.as_ref());
    let last = codex_read_tokens(info.last_token_usage.as_ref());
    let pending = state.pending.take();
    if let (Some(pending), Some(last_usage)) = (pending.as_ref(), last.as_ref()) {
        if tokens_zero(last_usage) {
            let delta = tokens_clamp(&pending.usage);
            if tokens_counted(&delta) {
                usage.push(UsageEvent {
                    key: pending.key,
                    delta,
                    model: pending.model.clone(),
                    at: pending.at,
                    trigger: tokens.len(),
                });
            }
        }
    }
    if total.is_none() && last.is_none() {
        return Ok(());
    }
    let repeat = total.is_some()
        && (state
            .by_source
            .get(&source)
            .is_some_and(|prev| prev == &sig)
            || state.previous.as_deref() == Some(sig.as_str()));
    if total.is_some() {
        state.by_source.insert(source, sig.clone());
    }
    state.previous = Some(sig.clone());

    let from_last = !repeat && last.is_some();
    let delta = if repeat {
        Tokens::default()
    } else if let Some(last_usage) = last.as_ref() {
        last_usage.clone()
    } else if let Some(total_usage) = total.as_ref() {
        if state.parent_kind == ParentKind::Continuation && state.high_water.is_none() {
            if let Some(baseline) = scan.continuation_baseline(file, state)? {
                if total_usage.input >= baseline.input {
                    state.high_water = Some(baseline);
                }
            }
        }
        tokens_difference(state.high_water.as_ref(), total_usage)
    } else {
        Tokens::default()
    };
    if let Some(total_usage) = total.as_ref() {
        state.high_water = Some(match state.high_water.take() {
            Some(water) => tokens_highest(&water, total_usage),
            None => total_usage.clone(),
        });
    }
    let clamped = tokens_clamp(&delta);
    let counted = tokens_counted(&clamped);
    if counted {
        state.n += 1;
    }
    tokens.push(TokenEvent {
        sig,
        delta: clamped,
        n: counted.then_some(state.n),
        model: state.model.clone(),
        at: at_ms,
        replay: false,
        requests: if counted && from_last { Some(1) } else { None },
    });
    Ok(())
}

fn codex_handle_record(
    record: &CodexRecord,
    line_end: u64,
    file: &RolloutFile,
    fallback_at_ms: i64,
    state: &mut CodexState,
    tokens: &mut Vec<TokenEvent>,
    usage: &mut Vec<UsageEvent>,
    scan: &mut CodexScanCtx,
) -> Result<(), ScanErr> {
    let at_ns = record.timestamp.as_deref().and_then(parse_rfc3339_ns);
    let at_ms = at_ns
        .map(|ns| (ns / 1_000_000) as i64)
        .or(state.last_at_ms)
        .unwrap_or(fallback_at_ms);
    if at_ns.is_some() {
        state.last_at_ms = Some(at_ms);
    }
    match record.kind.as_deref() {
        Some("session_meta") => {
            if !state.meta_seen {
                codex_read_meta(state, record, file);
            }
            if let Some(payload) = record.payload.as_ref() {
                let model = payload
                    .model
                    .clone()
                    .or_else(|| payload.info.as_ref().and_then(|i| i.model.clone()));
                if let Some(model) = model.as_deref() {
                    codex_set_model(state, model, tokens, usage);
                }
            }
        }
        Some("turn_context") => {
            if let Some(payload) = record.payload.as_ref() {
                let model = payload
                    .model
                    .clone()
                    .or_else(|| payload.info.as_ref().and_then(|i| i.model.clone()));
                if let Some(model) = model.as_deref() {
                    codex_set_model(state, model, tokens, usage);
                }
            }
        }
        Some("token_usage_record") => {
            state.pending = None;
            let Some(payload) = record.payload.as_ref() else {
                return Ok(());
            };
            let Some(used) = codex_read_tokens(payload.usage.as_ref()) else {
                return Ok(());
            };
            if tokens_zero(&used) {
                return Ok(());
            }
            let response_id = non_empty(payload.response_id.as_deref()).unwrap_or("");
            let raw_key = if response_id.is_empty() {
                format!("codex:usage:{}:{}", file.rollout_id, line_end)
            } else {
                format!("codex:usage:{response_id}")
            };
            state.pending = Some(PendingUsage {
                key: row_key(&raw_key),
                usage: used,
                at: at_ms,
                model: state.model.clone(),
            });
        }
        Some("event_msg") => {
            let Some(payload) = record.payload.as_ref() else {
                return Ok(());
            };
            match payload.kind.as_deref() {
                Some("thread_settings_applied") => {
                    let model = payload
                        .thread_settings
                        .as_ref()
                        .and_then(|s| s.model.as_deref());
                    if let Some(model) = model {
                        codex_set_model(state, model, tokens, usage);
                    }
                }
                Some("token_count") => {
                    codex_token_count(payload, at_ms, file, state, tokens, usage, scan)?;
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(())
}

fn codex_row(
    key: RowKey,
    delta: &Tokens,
    model: &str,
    at_ms: i64,
    project: &str,
    requests: Option<u64>,
) -> CachedRow {
    CachedRow {
        key,
        row: Row {
            ts: ms_to_ts(at_ms),
            agent: "codex".into(),
            model: model.to_string(),
            project: project.to_string(),
            input: delta
                .input
                .saturating_sub(delta.cached)
                .saturating_sub(delta.cache_write),
            output: delta.output,
            read: delta.cached,
            write: delta.cache_write,
            cost: None,
            requests,
            elapsed_ms: None,
            outcome: None,
            local: false,
        },
        stopped: false,
        cache_write_1h: 0,
    }
}

pub(super) fn read_codex_log(
    file: &RolloutFile,
    old: Option<FileCache>,
    scan: &mut CodexScanCtx,
) -> Result<FileCache, ScanErr> {
    let mut start = 0;
    let mut rows = HashMap::new();
    let mut state = CodexState::default();
    if let Some(old) = old.filter(|c| c.agent == "codex") {
        if old.offset > 0
            && old.offset <= file.size
            && tail_hash(&file.path, old.offset).ok() == Some(old.tail)
        {
            if let Some(saved) = old.codex.filter(|s| s.v == CODEX_STATE_VERSION) {
                start = old.offset;
                rows = cached_map(old.rows);
                state = saved;
            }
        }
    }
    let fallback_at_ms = (file.mtime_ns / 1_000_000) as i64;
    let mut tokens: Vec<TokenEvent> = Vec::new();
    let mut usage: Vec<UsageEvent> = Vec::new();
    let end = for_each_line(
        &file.path,
        start,
        file.size,
        Some(CODEX_NEEDLES),
        false,
        |line, line_end| {
            let Ok(text) = std::str::from_utf8(line) else {
                return Ok(());
            };
            if !codex_relevant(text) {
                return Ok(());
            }
            let Ok(record) = serde_json::from_str::<CodexRecord>(text) else {
                return Ok(());
            };
            codex_handle_record(
                &record,
                line_end,
                file,
                fallback_at_ms,
                &mut state,
                &mut tokens,
                &mut usage,
                scan,
            )
        },
    )?;

    let billable = !usage.is_empty() || tokens.iter().any(|event| event.n.is_some());
    if billable && !state.meta_seen {
        return Err(ScanErr::Deferred);
    }
    if billable && state.parent_kind == ParentKind::Deferred {
        return Err(ScanErr::Deferred);
    }
    if state.parent_kind == ParentKind::Parent && state.replay_open && !tokens.is_empty() {
        let Some(cutoff) = state.cutoff_ns else {
            return Err(ScanErr::Deferred);
        };
        let Some(parent_id) = state.parent_id.clone() else {
            return Err(ScanErr::Deferred);
        };
        let signatures = scan.parent_signatures(&parent_id, cutoff)?;
        for event in tokens.iter_mut() {
            if !state.replay_open {
                break;
            }
            if let Some((found, _)) = signatures
                .iter()
                .enumerate()
                .skip(state.replay_pos)
                .find(|(_, sig)| sig.as_str() == event.sig.as_str())
            {
                state.replay_pos = found + 1;
                event.replay = true;
            } else {
                state.replay_open = false;
            }
        }
    }

    let project = state.project.clone();
    if !state.model.is_empty() && !state.unmodeled.is_empty() {
        let old_unmodeled = std::mem::take(&mut state.unmodeled);
        for item in old_unmodeled {
            let row = codex_row(
                item.key,
                &item.delta,
                &state.model,
                item.at,
                &project,
                item.requests,
            );
            upsert_row(&mut rows, row);
        }
    }
    let mut still_unmodeled = Vec::new();
    for event in &tokens {
        let Some(n) = event.n else {
            continue;
        };
        if event.replay {
            continue;
        }
        let key = row_key(&format!("codex:{}:{}", file.rollout_id, n));
        let row = codex_row(
            key,
            &event.delta,
            &event.model,
            event.at,
            &project,
            event.requests,
        );
        upsert_row(&mut rows, row);
        if event.model.is_empty() {
            still_unmodeled.push(UnmodeledRow {
                key,
                delta: event.delta.clone(),
                at: event.at,
                requests: event.requests,
            });
        }
    }
    for event in &usage {
        if tokens.get(event.trigger).is_some_and(|token| token.replay) {
            continue;
        }
        let row = codex_row(
            event.key,
            &event.delta,
            &event.model,
            event.at,
            &project,
            Some(1),
        );
        upsert_row(&mut rows, row);
        if event.model.is_empty() {
            still_unmodeled.push(UnmodeledRow {
                key: event.key,
                delta: event.delta.clone(),
                at: event.at,
                requests: Some(1),
            });
        }
    }
    state.unmodeled = still_unmodeled;
    state.v = CODEX_STATE_VERSION;
    let tail = tail_hash(&file.path, end)?;
    Ok(FileCache {
        agent: "codex".into(),
        size: file.size,
        mtime: file.mtime_ns,
        offset: end,
        tail,
        rows: sorted_rows(rows),
        pi: None,
        claude: None,
        codex: Some(state),
    })
}
