//! HTTP 实际发送：使用阻塞式 ureq 客户端，必须在后台线程调用，避免阻塞 UI 帧。
//!
//! 安全边界：
//! - 只允许 http:// 与 https://，URL 校验在 `resolve_request` 完成。
//! - 单次响应体最多读取 4 MiB，防止超大响应拖垮内存；历史额外裁剪到 10 万字符。
//! - 超时时间限制在 1s~120s，默认 30s。
//! - 不自动读取任何凭证库内容，也不扫描/探测目标地址。

use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::http::{HttpExecuteRequestResult, HttpHeader, HttpResolvedRequest, resolve_request};
use crate::http::HttpEnvironment;
use crate::http::HttpRequestRecord;
use crate::util::now_iso;

pub(crate) const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub(crate) const MIN_TIMEOUT_MS: u64 = 1_000;
pub(crate) const MAX_TIMEOUT_MS: u64 = 120_000;
/// 单次响应最多读取的字节数。
pub(crate) const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn normalize_timeout(value: Option<u64>) -> u64 {
    value
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

/// 解析环境变量并真正发送请求。
/// 返回 `Err` 只表示请求本身无法解析（如 URL 非法、请求不存在）；网络错误会返回 `ok = false` 的结果。
pub(crate) fn execute_request(
    request: &HttpRequestRecord,
    environment: Option<&HttpEnvironment>,
    timeout_ms: Option<u64>,
) -> Result<HttpExecuteRequestResult, String> {
    let resolved = resolve_request(request, environment)?;
    Ok(send_resolved(&resolved, timeout_ms))
}

/// 发送已解析的请求快照。测试可直接使用本函数，不经过后台线程。
pub(crate) fn send_resolved(
    resolved: &HttpResolvedRequest,
    timeout_ms: Option<u64>,
) -> HttpExecuteRequestResult {
    let timeout = normalize_timeout(timeout_ms);
    let executed_at = now_iso();
    let started = Instant::now();
    // ureq 的 `native-tls` feature 只提供适配器，不会自动启用 TLS 后端；
    // 必须显式把系统原生 TlsConnector 装进 Agent，否则 HTTPS 会报“no TLS backend is configured”。
    let connector = match native_tls::TlsConnector::new() {
        Ok(connector) => Arc::new(connector),
        Err(error) => {
            return error_result(
                resolved,
                executed_at,
                started,
                timeout,
                format!("初始化系统 TLS 失败：{error}"),
            );
        }
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(timeout))
        .tls_connector(connector)
        .build();

    let mut request = agent.request(&resolved.method, &resolved.url);
    for header in &resolved.headers {
        if !header.key.is_empty() {
            request = request.set(&header.key, &header.value);
        }
    }

    let has_body = !matches!(resolved.method.as_str(), "GET" | "HEAD")
        && resolved.body_type != "none"
        && !resolved.body.is_empty();
    let response = if has_body {
        request.send_string(&resolved.body)
    } else {
        request.call()
    };

    match response {
        Ok(response) => success_or_status_result(resolved, response, executed_at, started, timeout),
        Err(ureq::Error::Status(status, response)) => {
            let mut result = success_or_status_result(
                resolved,
                response,
                executed_at,
                started,
                timeout,
            );
            result.status = status;
            result.ok = false;
            result
        }
        Err(error) => error_result(
            resolved,
            executed_at,
            started,
            timeout,
            transport_error_message(&error, timeout),
        ),
    }
}

fn success_or_status_result(
    resolved: &HttpResolvedRequest,
    response: ureq::Response,
    executed_at: String,
    started: Instant,
    timeout: u64,
) -> HttpExecuteRequestResult {
    let status = response.status();
    let status_text = response.status_text().to_string();
    let mut headers = Vec::new();
    for name in response.headers_names() {
        for value in response.all(&name) {
            headers.push(HttpHeader {
                key: name.clone(),
                value: value.to_string(),
            });
        }
    }
    let mut buffer = Vec::new();
    let read_result = response
        .into_reader()
        .take(MAX_RESPONSE_BYTES)
        .read_to_end(&mut buffer);
    match read_result {
        Ok(_) => {
            let body = String::from_utf8_lossy(&buffer).into_owned();
            HttpExecuteRequestResult {
                request_id: resolved.request_id.clone(),
                environment_id: resolved.environment_id.clone(),
                executed_at,
                duration_ms: started.elapsed().as_millis() as u64,
                ok: (200..300).contains(&status),
                status,
                status_text,
                headers,
                body_size_bytes: buffer.len() as u64,
                body,
                resolved_request: resolved.clone(),
                error_message: None,
            }
        }
        Err(error) => {
            let _ = timeout;
            let mut result = error_result(
                resolved,
                executed_at,
                started,
                timeout,
                format!("读取响应失败：{error}"),
            );
            result.status = status;
            result.status_text = status_text;
            result.headers = headers;
            result
        }
    }
}

fn error_result(
    resolved: &HttpResolvedRequest,
    executed_at: String,
    started: Instant,
    timeout: u64,
    message: String,
) -> HttpExecuteRequestResult {
    let _ = timeout;
    HttpExecuteRequestResult {
        request_id: resolved.request_id.clone(),
        environment_id: resolved.environment_id.clone(),
        executed_at,
        duration_ms: started.elapsed().as_millis() as u64,
        ok: false,
        status: 0,
        status_text: "REQUEST_ERROR".to_string(),
        headers: Vec::new(),
        body: String::new(),
        body_size_bytes: 0,
        resolved_request: resolved.clone(),
        error_message: Some(message),
    }
}

fn transport_error_message(error: &ureq::Error, timeout: u64) -> String {
    let text = error.to_string();
    if text.to_ascii_lowercase().contains("timed out")
        || text.to_ascii_lowercase().contains("timeout")
    {
        format!("请求超时：{timeout}ms 内未收到响应")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpRequestRecord;

    /// 真实 HTTPS 校验：依赖外网，默认不参与单元测试；用
    /// `cargo test -p doggy-library -j 2 -- --ignored` 手动执行。
    /// 期望结果：status=200 且响应体包含 "Example Domain"。
    #[test]
    #[ignore = "需要外网：验证 native-tls 真实 HTTPS 握手"]
    fn https_real_request_via_native_tls() {
        let request = HttpRequestRecord {
            id: "https-example".into(),
            method: "GET".into(),
            url: "https://example.com/".into(),
            ..Default::default()
        };
        let result =
            execute_request(&request, None, Some(15_000)).expect("解析请求失败");
        assert!(
            result.ok,
            "status={} error={:?}",
            result.status, result.error_message
        );
        assert_eq!(result.status, 200);
        assert!(result.body.contains("Example Domain"));
    }
}
