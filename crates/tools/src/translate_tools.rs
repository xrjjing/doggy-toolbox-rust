//! 翻译页。只把本次明确选中的原文交给翻译服务，不传聊天记录。
use crate::ui_kit::{self, Snapshot};
use cpui::Ui;
use serde_json::Value;
use std::{ops::Range, sync::{Arc, mpsc}, time::Duration};

const LANGUAGES: &[(&str, &str)] = &[
    ("auto", "自动检测"), ("zh-CN", "简体中文"), ("zh-TW", "繁体中文"),
    ("en", "英语"), ("ja", "日语"), ("ko", "韩语"), ("fr", "法语"),
    ("de", "德语"), ("es", "西班牙语"), ("ru", "俄语"),
];
const GOOGLE: &str = "https://translate.googleapis.com/translate_a/single";
type Translation = Result<String, String>;

pub struct State {
    input: String,
    source: &'static str,
    target: &'static str,
    deeplx_url: Option<String>,
    use_deeplx: bool,
    output: String,
    error: Option<String>,
    pending: Option<mpsc::Receiver<Translation>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            input: String::new(), source: "auto", target: "zh-CN",
            deeplx_url: std::env::var("DEEPLX_URL").ok().filter(|s| !s.trim().is_empty()),
            use_deeplx: false, output: String::new(), error: None, pending: None,
        }
    }
}

fn selected_text(input: &str, range: Range<usize>) -> Option<&str> {
    input.get(range).filter(|s| !s.trim().is_empty())
}

impl State {
    // 每次请求独占回传通道。编辑或重新划词后，旧结果即使迟到也不能覆盖当前页。
    fn invalidate(&mut self) {
        self.pending = None;
        self.output.clear();
        self.error = None;
    }

    pub fn external(&mut self, selection: Translation, waker: cpui::Waker) {
        self.invalidate();
        match selection {
            Ok(text) if !text.trim().is_empty() => {
                self.input = text;
                self.start(0..self.input.len(), waker);
            }
            Ok(_) => self.error = Some("没有选中文字。".into()),
            Err(e) => self.error = Some(e),
        }
    }

    fn start(&mut self, range: Range<usize>, waker: cpui::Waker) {
        self.invalidate();
        let Some(text) = selected_text(&self.input, range) else {
            self.error = Some(if self.input.trim().is_empty() {"请先输入原文。"} else {"请先在原文中选中要翻译的内容。"}.into());
            return;
        };
        let text = text.to_owned();
        let (source, target) = (self.source, self.target);
        let endpoint = if self.use_deeplx { self.deeplx_url.clone() } else { None };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            if tx.send(translate(&text, source, target, endpoint.as_deref())).is_ok() {
                waker.wake();
            }
        });
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => self.error = Some("翻译任务已中断，请重试。".into()),
            Ok(Err(err)) => self.error = Some(err),
            Ok(Ok(text)) => self.output = text,
        }
        self.pending = None;
    }
}

pub fn ui(ui: &mut Ui<'_>, state: &mut State, _: &str) {
    state.poll();
    ui_kit::page(ui, "翻译", |ui| {
        let before = (state.use_deeplx, state.source, state.target);
        ui.row().gap(8).items_center().children(|ui| {
            if state.deeplx_url.is_some() {
                ui.select(&mut state.use_deeplx, &[(false,"Google"), (true,"DeepLX")]);
            } else {
                ui.text("Google").muted();
            }
            ui.select(&mut state.source, LANGUAGES);
            ui.text("→").muted();
            ui.select(&mut state.target, &LANGUAGES[1..]);
        });
        let response = ui.textarea(&mut state.input).w_fill().multiline(5)
            .placeholder("输入或粘贴原文，可选中其中一段翻译").response();
        if response.changed() || before != (state.use_deeplx, state.source, state.target) {
            state.invalidate();
        }
        let selection = ui.text_selection(&response).map(|s| s.range()).unwrap_or_default();
        ui.row().gap(8).items_center().children(|ui| {
            if state.pending.is_some() {
                ui.text("正在翻译…").muted();
            } else {
                if ui.button("翻译").primary().clicked() {
                    state.start(0..state.input.len(), ui.waker());
                }
                if ui.button("翻译选中内容").outline().clicked() {
                    state.start(selection, ui.waker());
                }
                ui_kit::copy_button(ui, "复制译文", &state.output);
            }
        });
        ui_kit::status(ui, state.error.as_deref(), "");
        ui_kit::output_block(ui, "译文", &mut state.output, 5);
    });
}

pub fn snapshot(state: &State, _: &str) -> Snapshot {
    Snapshot { input: state.input.clone(), output: state.output.clone(), extra: format!("{} → {}", state.source, state.target) }
}

fn deepl_code(code: &str, target: bool) -> String {
    match code {
        "zh-CN" if target => "ZH-HANS".into(),
        "zh-TW" if target => "ZH-HANT".into(),
        "zh-CN" | "zh-TW" => "ZH".into(),
        _ => code.to_ascii_uppercase(),
    }
}

// 只在工作线程中执行。自建端点不走环境代理，不跟随重定向，不在错误中回显地址或正文。
fn translate(text: &str, source: &str, target: &str, deeplx: Option<&str>) -> Translation {
    let tls = native_tls::TlsConnector::new().map_err(|_| "无法初始化安全连接。")?;
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(15)).redirects(0)
        .try_proxy_from_env(deeplx.is_none()).tls_connector(Arc::new(tls)).build();
    let response = if let Some(endpoint) = deeplx {
        let url = url::Url::parse(endpoint).map_err(|_| "DEEPLX_URL 地址无效。")?;
        if !(url.scheme() == "https" || (url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))) {
            return Err("请为 DeepLX 使用 HTTPS 或本机回环地址。".into());
        }
        let body = serde_json::json!({"text": text, "source_lang": deepl_code(source, false), "target_lang": deepl_code(target, true)});
        agent.post(endpoint).set("Content-Type", "application/json").send_string(&body.to_string())
    } else {
        agent.post(GOOGLE).query("client", "gtx").query("sl", source).query("tl", target)
            .query("dt", "t").send_form(&[("q", text)])
    }.map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("翻译服务返回 HTTP {code}。"),
        _ => "无法连接翻译服务，请检查网络或代理设置。".into(),
    })?;
    if response.status() != 200 { return Err(format!("翻译服务返回 HTTP {}。", response.status())); }
    let body: Value = serde_json::from_reader(response.into_reader()).map_err(|_| "翻译服务未返回有效的 JSON。")?;
    parse_translation(&body, deeplx.is_some())
}

fn parse_translation(body: &Value, deeplx: bool) -> Translation {
    let invalid = "翻译服务未返回有效译文。";
    let text = if deeplx {
        if body.get("code").is_some_and(|code| code != 200) { return Err("DeepLX 翻译失败，请检查服务配置。".into()); }
        body["data"].as_str().ok_or(invalid)?.to_owned()
    } else {
        body[0].as_array().ok_or(invalid)?.iter().map(|part| part[0].as_str().ok_or(invalid)).collect::<Result<String, _>>()?
    };
    if text.trim().is_empty() { return Err(invalid.into()); }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_request_preserves_text_and_is_taken_once() {
        let text = "  Hello\nworld!\n";
        assert_eq!(selected_text(text, 0..text.len()), Some(text));
        let mut state = State::default();
        let (tx, rx) = mpsc::channel();
        state.pending = Some(rx);
        tx.send(Ok("你好世界".into())).unwrap();
        state.poll();
        assert_eq!(state.output, "你好世界");
        assert!(state.pending.is_none());
    }

    #[test]
    fn selection_request_uses_chosen_languages_and_only_selected_bytes() {
        assert_eq!(selected_text("前缀狗🐕后缀", 6..13), Some("狗🐕"));
        assert_eq!(deepl_code("zh-CN", false), "ZH");
        assert_eq!(deepl_code("en", true), "EN");
    }

    #[test]
    fn utf8_selection_rejects_empty_invalid_and_out_of_bounds_ranges() {
        let input = "A中🐕 \n";
        assert_eq!(selected_text(input, 1..8), Some("中🐕"));
        for range in [0..0, 4..4, 2..8, 1..7, 8..10, 0..11] {
            assert_eq!(selected_text(input, range), None);
        }
    }

    #[test]
    fn multi_sentence_and_service_errors() {
        assert_eq!(parse_translation(&json!([[["你好。\n"],["世界！"]]]), false).unwrap(), "你好。\n世界！");
        assert_eq!(parse_translation(&json!({"code":200,"data":"你好"}), true).unwrap(), "你好");
        assert!(parse_translation(&json!({"code":429,"data":"error"}), true).is_err());
        assert!(parse_translation(&json!([[]]), false).is_err());
    }

    #[test]
    fn empty_or_denied_selection_never_resends_old_input() {
        let mut state = State { input: "已有原文".into(), ..State::default() };
        for event in [Ok("   ".into()), Err("没有辅助功能权限".into())] {
            state.external(event, cpui::Waker::new(|| {}));
            assert!(state.pending.is_none() && state.error.is_some());
            assert_eq!(state.input, "已有原文");
        }
    }
}
