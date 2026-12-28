//! 音频组只保留本次操作状态，原文、音频和输出路径都不进入数据库或备份。
use cpui::{FileDialog, Ui};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

const AUDIO: &[&str] = &["mp3", "m4a", "aac", "flac", "ogg", "wma", "wav"];
const TEXT: &[&str] = &["txt", "text", "md"];
const VOICES: &[(&str, &str)] = &[
    #[cfg(target_os = "macos")]
    ("Tingting", "本机 · 婷婷"),
    #[cfg(target_os = "macos")]
    ("Samantha", "本机 · Samantha"),
    ("zh-CN-XiaoxiaoNeural", "晓晓 · 普通话"),
    ("zh-CN-XiaoyiNeural", "晓伊 · 普通话"),
    ("zh-CN-YunjianNeural", "云健 · 普通话"),
    ("zh-CN-YunxiNeural", "云希 · 普通话"),
    ("zh-CN-YunxiaNeural", "云夏 · 普通话"),
    ("zh-CN-YunyangNeural", "云扬 · 普通话"),
    ("zh-HK-HiuGaaiNeural", "曉佳 · 粤语"),
    ("zh-HK-HiuMaanNeural", "曉曼 · 粤语"),
    ("zh-HK-WanLungNeural", "允龍 · 粤语"),
    ("zh-TW-HsiaoChenNeural", "曉臻 · 台湾"),
    ("zh-TW-HsiaoYuNeural", "曉雨 · 台湾"),
    ("zh-TW-YunJheNeural", "雲哲 · 台湾"),
];

#[derive(Clone)]
struct Settings {
    folder: String,
    codec: &'static str,
    hz: String,
    channels: u8,
    voice: &'static str,
    speed: i32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: dirs::desktop_dir()
                .unwrap_or_default()
                .display()
                .to_string(),
            codec: "pcm_alaw",
            hz: "8000".into(),
            channels: 1,
            voice: VOICES[0].0,
            speed: 0,
        }
    }
}

#[derive(Default)]
pub struct Audio {
    speech: bool,
    documents: bool,
    audio: Vec<PathBuf>,
    scripts: Vec<PathBuf>,
    text: String,
    settings: Settings,
    ongoing: Option<mpsc::Receiver<String>>,
    results: Vec<String>,
}

// 仅把原文写到标准输入，避免进程列表暴露文本。SDK 使用自己的流式接口，失败时不把半段音频当成成功。
const EDGE: &str = r#"
import asyncio, os, sys
try:
    import edge_tts
except ImportError:
    sys.exit(42)
async def speech():
    text = sys.stdin.buffer.read().decode('utf-8')
    client = edge_tts.Communicate(text, sys.argv[1], rate=sys.argv[2], proxy=os.getenv('HTTPS_PROXY') or os.getenv('https_proxy'))
    async for part in client.stream():
        if part['type'] == 'audio':
            sys.stdout.buffer.write(part['data'])
try:
    asyncio.run(speech())
except Exception as exc:
    if getattr(exc, 'status', None) == 403:
        sys.exit(43)
    raise
"#;

impl Settings {
    fn validate(&self) -> Result<(), String> {
        if !Path::new(&self.folder).is_absolute() || !Path::new(&self.folder).is_dir() {
            return Err("请选择已存在的输出目录。".into());
        }
        if !matches!(self.hz.parse::<u32>(), Ok(1..=384000)) {
            return Err("采样率需要填写 1 至 384000 之间的整数。".into());
        }
        Ok(())
    }

    fn speak(&self, text: &str) -> Result<Vec<u8>, String> {
        if text.trim().is_empty() {
            return Err("请先输入朗读内容。".into());
        }
        if !self.voice.ends_with("Neural") {
            // say 要求可定位的文件才能回写 AIFF 头，临时目录在失败时也随作用域释放。
            let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
            let path = tmp.path().join("speech.aiff");
            let rate = (175 * (100 + self.speed) / 100).to_string();
            let mut child = Command::new("/usr/bin/say")
                .args(["-v", self.voice, "-r", &rate, "-o"])
                .arg(&path)
                .stdin(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("无法启动本机朗读：{e}"))?;
            let input = child.stdin.take().unwrap().write_all(text.as_bytes());
            let status = child.wait().map_err(|e| e.to_string())?;
            if !status.success() || input.is_err() {
                return Err("本地合成失败，请检查系统音色。".into());
            }
            return std::fs::read(path).map_err(|e| e.to_string());
        }
        let python = std::env::var_os("DOGGY_TTS_PYTHON").unwrap_or_else(|| "python3".into());
        let mut child = Command::new(python)
            .args(["-IB", "-c", EDGE, self.voice, &format!("{:+}%", self.speed)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("无法启动 Python，请检查 DOGGY_TTS_PYTHON：{e}"))?;
        let input = child.stdin.take().unwrap().write_all(text.as_bytes());
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if out.status.code() == Some(42) {
            return Err(
                "当前 Python 缺少 edge-tts，请用 DOGGY_TTS_PYTHON 指定已安装它的解释器。".into(),
            );
        }
        if out.status.code() == Some(43) {
            return Err("Edge 拒绝了语音请求（HTTP 403），请切换本机音色。".into());
        }
        if !out.status.success() || out.stdout.is_empty() || input.is_err() {
            return Err("Edge 语音合成失败，请检查网络、代理与音色。".into());
        }
        Ok(out.stdout)
    }

    /// 输出和目标放在同一文件系统，转码成功才发布，目录中有同名文件时绝不覆盖。
    fn render(&self, source: Option<&Path>, text: Option<&str>) -> Result<PathBuf, String> {
        self.validate()?;
        let mut filename = source
            .and_then(Path::file_stem)
            .map(|s| s.to_owned())
            .unwrap_or_else(|| {
                format!(
                    "语音合成-{}",
                    chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")
                )
                .into()
            });
        filename.push(".wav");
        let dest = Path::new(&self.folder).join(filename);
        if dest.try_exists().map_err(|e| e.to_string())? {
            return Err(format!("同名文件已存在，未覆盖：{}", dest.display()));
        }
        let staging =
            tempfile::tempdir_in(&self.folder).map_err(|e| format!("输出目录不可写：{e}"))?;
        let wav = staging.path().join("output.wav");
        let mut command = Command::new("ffmpeg");
        command.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-n",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
        ]);
        let bytes = if let Some(text) = text {
            command.arg("pipe:0").stdin(Stdio::piped());
            Some(self.speak(text)?)
        } else {
            command
                .arg(source.ok_or("请选择音频文件。")?)
                .stdin(Stdio::null());
            None
        };
        let mut child = command
            .args([
                "-map",
                "0:a:0",
                "-ar",
                &self.hz,
                "-ac",
                &self.channels.to_string(),
                "-c:a",
                self.codec,
            ])
            .arg(&wav)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("无法启动 FFmpeg：{e}"))?;
        let write = bytes
            .map(|data| child.stdin.take().unwrap().write_all(&data))
            .transpose();
        let status = child.wait().map_err(|e| e.to_string())?;
        if !status.success() || write.is_err() {
            return Err("转换失败，请检查音频能否解码和目录写入权限。".into());
        }
        std::fs::hard_link(&wav, &dest).map_err(|e| format!("无法保存 {}：{e}", dest.display()))?;
        Ok(dest)
    }
}

impl Audio {
    /// 点击时固定本批输入与参数，切到其他工作区不打断后台任务。
    fn start(&mut self, waker: cpui::Waker) {
        let settings = self.settings.clone();
        let speech = self.speech;
        let inline = speech && !self.documents;
        let files = if inline {
            vec![]
        } else if speech {
            self.scripts.clone()
        } else {
            self.audio.clone()
        };
        let text = if inline {
            self.text.clone()
        } else {
            String::new()
        };
        let (tx, rx) = mpsc::channel();
        self.ongoing = Some(rx);
        self.results.clear();
        std::thread::spawn(move || {
            let report = |name: &str, result: Result<PathBuf, String>| {
                let msg = match result {
                    Ok(path) => format!("已导出　{}", path.display()),
                    Err(e) => format!("{name}　{e}"),
                };
                let sent = tx.send(msg).is_ok();
                waker.wake();
                sent
            };
            if inline {
                report("语音合成", settings.render(None, Some(&text)));
            }
            for file in files {
                let result = if speech {
                    std::fs::read_to_string(&file)
                        .map_err(|e| format!("读取 UTF-8 文本失败：{e}"))
                        .and_then(|s| settings.render(Some(&file), Some(&s)))
                } else {
                    settings.render(Some(&file), None)
                };
                if !report(&file.display().to_string(), result) {
                    break;
                }
            }
            drop(tx);
            waker.wake();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        if let Some(rx) = &self.ongoing {
            loop {
                match rx.try_recv() {
                    Ok(msg) => self.results.push(msg),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.ongoing = None;
                        break;
                    }
                }
            }
        }
        // 音频页按「来源输入」「输出配置」「执行与结果反馈」三块独立面板分层。
        ui.tabs(
            &mut self.speech,
            &[(false, "音频转换"), (true, "语音合成 TTS")],
        )
        .line()
        .aria_label("音频工具");

        let mut ready = false;
        crate::desktop::panel(ui).children(|ui| {
            let s = &mut self.settings;
            if self.speech {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.text("朗读来源").font_semibold();
                        ui.spacer();
                        ui.segmented(&mut self.documents)
                            .aria_label("文本来源")
                            .children(|g| {
                                g.item(false, "直接输入");
                                g.item(true, "文本文件");
                            });
                    });
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.text("音色").text_sm().muted();
                        ui.select(&mut s.voice, VOICES).aria_label("音色");
                        ui.text("语速").text_sm().muted();
                        ui.select(
                            &mut s.speed,
                            &[
                                (-50, "慢 50%"),
                                (-25, "慢 25%"),
                                (0, "正常语速"),
                                (25, "快 25%"),
                                (50, "快 50%"),
                            ],
                        )
                        .aria_label("语速");
                    });
                let hint = if s.voice.ends_with("Neural") {
                    "点击合成后，所填文字或所选文本文件内容将发送给 Microsoft Edge 语音服务。"
                } else {
                    "本机离线合成，文字只在此 Mac 上处理。"
                };
                ui.text(hint).text_sm().muted().w_fill();
                ui.separator();
            }
            ready = if self.speech && !self.documents {
                ui.textarea(&mut self.text)
                    .w_fill()
                    .multiline(5)
                    .placeholder("输入需要合成的文字");
                !self.text.trim().is_empty()
            } else {
                let (key, files, extensions, label) = if self.speech {
                    ("scripts", &mut self.scripts, TEXT, "选择文本文件")
                } else {
                    ("audio", &mut self.audio, AUDIO, "选择音频文件")
                };
                if let Some(paths) = ui.file_dialog_result(key) {
                    *files = paths.to_vec();
                }
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        if !self.speech {
                            ui.text("待转音频").font_semibold();
                        }
                        if ui.button(label).outline().clicked() {
                            ui.show_file_dialog(
                                key,
                                FileDialog::open_files().filter(label, extensions),
                            );
                        }
                        ui.text(format!("可多选 · {}", extensions.join(" / ")))
                            .muted()
                            .text_sm();
                    });
                if !files.is_empty() {
                    ui.separator();
                    for (idx, file) in files.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        ui.text(file.display()).text_sm().w_fill();
                    }
                }
                !files.is_empty()
            };
        });

        let s = &mut self.settings;
        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("输出 WAV").font_semibold();
                ui.text("转换与合成共用输出设置，同名文件不会被覆盖。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
            ui.row()
                .w_fill()
                .flex_wrap()
                .gap(8)
                .items_center()
                .children(|ui| {
                    ui.segmented(&mut s.codec).aria_label("编码").children(|g| {
                        g.item("pcm_alaw", "G.711 A-Law");
                        g.item("pcm_s16le", "PCM 16 位");
                    });
                    ui.segmented(&mut s.channels)
                        .aria_label("声道")
                        .children(|g| {
                            g.item(1, "单声道");
                            g.item(2, "双声道");
                        });
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("采样率").text_sm().muted();
                        ui.text_input(&mut s.hz)
                            .w(92)
                            .aria_label("采样率")
                            .placeholder("Hz");
                        ui.text("Hz").text_sm().muted();
                    });
                });
            if let Some([folder]) = ui.file_dialog_result("audio-output") {
                s.folder = folder.display().to_string();
            }
            ui.separator();
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut s.folder)
                    .w_fill()
                    .placeholder("输出目录完整路径");
                if ui.button("选择目录").outline().clicked() {
                    ui.show_file_dialog("audio-output", FileDialog::open_folder());
                }
            });
        });

        let label = if self.ongoing.is_some() {
            "处理中…"
        } else if self.speech {
            "开始合成"
        } else {
            "开始转换"
        };
        let busy = self.ongoing.is_some();
        let mut start_clicked = false;
        let mut clear_results = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    if ui.button(label).primary().disabled(!ready || busy).clicked() {
                        start_clicked = true;
                    }
                    ui.text(if busy {
                        "后台处理中，可先切去其他页面。"
                    } else if self.results.is_empty() {
                        "选择来源与输出目录后开始处理。"
                    } else {
                        "本次处理反馈："
                    })
                    .text_sm()
                    .muted()
                    .w_fill();
                    if !busy && !self.results.is_empty() && ui.button("清空反馈").ghost().small().clicked() {
                        clear_results = true;
                    }
                });
            if !self.results.is_empty() {
                ui.separator();
                for (idx, msg) in self.results.iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    ui.text(msg).text_sm().selectable().w_fill();
                }
            }
        });
        if start_clicked {
            self.start(ui.waker());
        } else if clear_results {
            self.results.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cannot_overwrite_source() {
        // 本轮夹具放系统临时目录，测试结束随 tempdir 自动清理，不往 target/verification 留产物。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("电话.1.wav");
        std::fs::write(&path, b"original").unwrap();
        let settings = Settings {
            folder: dir.path().display().to_string(),
            ..Default::default()
        };
        assert!(
            settings
                .render(Some(&path), None)
                .unwrap_err()
                .contains("未覆盖")
        );
        assert_eq!(std::fs::read(path).unwrap(), b"original");
    }
    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "需要 FFmpeg、macOS 本地语音和独立验收目录"]
    fn live_wav() {
        let folder = std::env::var("DOGGY_AUDIO_VERIFY").unwrap();
        let mut settings = Settings {
            folder: folder.clone(),
            ..Default::default()
        };
        let source = Path::new(&folder).join("voice.test.mp3");
        settings.render(Some(&source), None).unwrap();
        settings.hz = "16000".into();
        settings.codec = "pcm_s16le";
        let first = settings
            .render(None, Some("这是一次语音合成测试。"))
            .unwrap();
        let second = settings
            .render(None, Some("第二次合成，应保留前一条语音。"))
            .unwrap();
        assert_ne!(first, second);
        assert!(first.is_file() && second.is_file());
        let bad = Path::new(&folder).join("bad.mp3");
        std::fs::File::create_new(&bad)
            .unwrap()
            .write_all(b"bad input")
            .unwrap();
        assert!(settings.render(Some(&bad), None).is_err());
        assert!(!bad.with_extension("wav").exists());
    }
}
