//! 屏保转码只把选中的视频按原脚本预设写入系统屏保视频库，不改数据库、备份或 `.selection`。
use cpui::{FileDialog, Ui};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
};

// 屏保宿主只扫描这个目录顶层的视频。
const LIBRARY_SUBPATH: &str =
    "Library/Containers/com.apple.ScreenSaver.Engine.legacyScreenSaver/Data/Documents";
const SCALE_CROP: &str = "scale=2560:1664:force_original_aspect_ratio=increase,crop=2560:1664";

#[derive(Default)]
pub struct Video {
    source: String,
    ongoing: Option<mpsc::Receiver<Result<PathBuf, String>>>,
    result: Option<Result<PathBuf, String>>,
}

fn library_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(LIBRARY_SUBPATH)
}

fn validate_source(input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请选择或粘贴源视频路径。".into());
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err("请填写本机视频的完整路径。".into());
    }
    if !path.is_file() {
        return Err(format!("找不到源视频文件：{}", path.display()));
    }
    Ok(path)
}

// 与 vls-add.sh 的 `${BASE%.*}_2560.mp4` 一致，保留原文件名中的其余点号。
fn output_name(source: &Path) -> Result<String, String> {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "无法从源文件名生成输出文件名。".to_owned())?;
    Ok(format!("{stem}_2560.mp4"))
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

// Finder 启动时 PATH 往往只有系统目录，按常见安装位置补齐后再查找本机 ffmpeg。
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    for dir in [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        let dir = PathBuf::from(dir);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn find_ffmpeg(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join("ffmpeg"))
        .find(|path| executable(path))
}

fn ffmpeg_path() -> Option<PathBuf> {
    find_ffmpeg(&search_dirs())
}

// 参数与 vls-add.sh 一致：2560x1664 等比放大后裁切、HEVC VideoToolbox 4M、hvc1、yuv420p、无音轨。
fn ffmpeg_args(source: &Path, output: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-nostdin", "-y", "-hide_banner", "-loglevel", "error", "-i"]
        .map(OsString::from)
        .to_vec();
    args.push(source.as_os_str().to_owned());
    args.extend(
        [
            "-vf",
            SCALE_CROP,
            "-c:v",
            "hevc_videotoolbox",
            "-b:v",
            "4M",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-an",
        ]
        .map(OsString::from),
    );
    args.push(output.as_os_str().to_owned());
    args
}

/// 在视频库的临时子目录转码，成功后硬链接到顶层，同名文件不会被替换。
fn transcode(source: &Path, library: &Path, ffmpeg: &Path) -> Result<PathBuf, String> {
    let dest = library.join(output_name(source)?);
    if dest
        .try_exists()
        .map_err(|e| format!("无法检查目标文件：{e}"))?
    {
        return Err(format!("同名文件已存在，未覆盖：{}", dest.display()));
    }
    std::fs::create_dir_all(library)
        .map_err(|e| format!("无法创建视频库目录 {}：{e}", library.display()))?;
    let staging = tempfile::Builder::new()
        .prefix("transcode-")
        .tempdir_in(library)
        .map_err(|e| format!("视频库目录不可写：{e}"))?;
    let output = staging.path().join("output.mp4");
    let output_result = Command::new(ffmpeg)
        .args(ffmpeg_args(source, &output))
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("无法启动本机 FFmpeg（{}）：{e}", ffmpeg.display()))?;
    if !output_result.status.success() {
        let detail = String::from_utf8_lossy(&output_result.stderr)
            .trim()
            .to_owned();
        return Err(if detail.is_empty() {
            "转码失败，请确认源视频可解码并含视频流。".to_owned()
        } else {
            format!("转码失败：{detail}")
        });
    }
    std::fs::hard_link(&output, &dest).map_err(|e| {
        if dest.try_exists().unwrap_or(false) {
            format!("同名文件已存在，未覆盖：{}", dest.display())
        } else {
            format!("无法保存到视频库：{e}")
        }
    })?;
    Ok(dest)
}

fn run(source: &str) -> Result<PathBuf, String> {
    let source = validate_source(source)?;
    let ffmpeg = ffmpeg_path()
        .ok_or_else(|| "未找到本机 FFmpeg，请先安装并确认终端可运行 ffmpeg。".to_owned())?;
    transcode(&source, &library_dir(), &ffmpeg)
}

impl Video {
    /// 点击时固定源路径，后台单任务转码；结束后通过 Waker 回到界面。
    fn start(&mut self, waker: cpui::Waker) {
        if self.ongoing.is_some() {
            return;
        }
        let source = self.source.clone();
        let (tx, rx) = mpsc::channel();
        self.ongoing = Some(rx);
        self.result = None;
        std::thread::spawn(move || {
            let outcome = run(&source);
            let _ = tx.send(outcome);
            waker.wake();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>) {
        let mut update = None;
        if let Some(rx) = &self.ongoing {
            match rx.try_recv() {
                Ok(result) => update = Some(result),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    update = Some(Err("转码中断，请重试。".into()));
                }
            }
        }
        if let Some(result) = update {
            self.ongoing = None;
            self.result = Some(result);
        }

        let busy = self.ongoing.is_some();
        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("源视频").font_semibold();
                ui.text("选择或粘贴本机视频，转码后放入系统屏保视频库。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
            if let Some([path]) = ui.file_dialog_result("video-source")
                && !busy
            {
                self.source = path.display().to_string();
                self.result = None;
            }
            ui.row()
                .w_fill()
                .flex_wrap()
                .gap(8)
                .items_center()
                .children(|ui| {
                    let input = ui
                        .text_input(&mut self.source)
                        .w_fill()
                        .placeholder("源视频完整路径，例如 /Users/…/dog.mp4");
                    let input = if busy { input.read_only() } else { input };
                    if input.response().changed() {
                        self.result = None;
                    }
                    if ui.button("选择视频文件").outline().disabled(busy).clicked() {
                        ui.show_file_dialog(
                            "video-source",
                            FileDialog::open_file().title("选择要转码的视频"),
                        );
                    }
                });
        });
        let ready = !self.source.trim().is_empty();

        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("输出预设").font_semibold();
                ui.text("沿用原脚本参数，输出到屏保宿主容器的视频库。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
            ui.separator();
            for (label, value) in [
                ("画面", "2560×1664 · 等比放大后居中裁切".to_owned()),
                ("编码", "HEVC VideoToolbox · 4 Mbps · hvc1 · yuv420p".to_owned()),
                ("音频", "无音轨（-an）".to_owned()),
                ("视频库", library_dir().display().to_string()),
            ] {
                ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                    ui.text(label).text_sm().muted();
                    ui.text(value).text_sm().selectable().w_fill();
                });
            }
            ui.separator();
            ui.text("在「系统设置 › 屏幕保护程序 › 选项…」里选择视频库中的文件；本工具不改变当前选中的视频。")
                .text_sm()
                .muted()
                .w_fill();
        });

        let mut start_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    if ui
                        .button(if busy { "转码中…" } else { "开始转码" })
                        .primary()
                        .disabled(!ready || busy)
                        .clicked()
                    {
                        start_clicked = true;
                    }
                    let status = match (&self.ongoing, &self.result) {
                        (Some(_), _) => "后台转码中，可先切去其他页面。",
                        (None, None) => "选择源视频后开始转码。",
                        (None, Some(Ok(_))) => "转码完成，已放入屏保视频库。",
                        (None, Some(Err(_))) => "转码失败，输入已保留，可修正后重试。",
                    };
                    ui.text(status).text_sm().muted().w_fill();
                });
            if let Some(result) = &self.result {
                ui.separator();
                match result {
                    Ok(path) => {
                        ui.text("结果文件").font_semibold();
                        ui.text(path.display().to_string())
                            .text_sm()
                            .selectable()
                            .w_fill();
                    }
                    Err(message) => {
                        ui.text(message).text_sm().selectable().w_fill();
                    }
                }
            }
        });
        if start_clicked {
            self.start(ui.waker());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_command(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn video_preset_args_match_vls_add_script() {
        let args = ffmpeg_args(
            Path::new("/tmp/源 视频.mp4"),
            Path::new("/tmp/lib/transcode-x/output.mp4"),
        );
        let expected = [
            "-nostdin",
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "/tmp/源 视频.mp4",
            "-vf",
            "scale=2560:1664:force_original_aspect_ratio=increase,crop=2560:1664",
            "-c:v",
            "hevc_videotoolbox",
            "-b:v",
            "4M",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p",
            "-an",
            "/tmp/lib/transcode-x/output.mp4",
        ];
        assert_eq!(args, expected.map(OsString::from).to_vec());
    }

    #[test]
    fn video_output_name_and_library_match_script() {
        assert_eq!(
            output_name(Path::new("/Users/a/Movies/电话.1.mp4")).unwrap(),
            "电话.1_2560.mp4"
        );
        assert_eq!(
            output_name(Path::new("/Users/a/dog")).unwrap(),
            "dog_2560.mp4"
        );
        assert!(library_dir().ends_with(LIBRARY_SUBPATH));
    }

    #[test]
    fn video_source_validation_rejects_relative_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dog.mp4");
        std::fs::write(&file, b"x").unwrap();
        assert!(validate_source("").unwrap_err().contains("选择或粘贴"));
        assert!(validate_source("dog.mp4").unwrap_err().contains("完整路径"));
        assert!(
            validate_source(&dir.path().join("missing.mp4").display().to_string())
                .unwrap_err()
                .contains("找不到")
        );
        assert_eq!(
            validate_source(&format!("  {}  ", file.display())).unwrap(),
            file
        );
    }

    #[test]
    fn video_finds_ffmpeg_across_finder_paths() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fake = bin.join("ffmpeg");
        std::fs::write(&fake, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(find_ffmpeg(&[dir.path().join("empty"), bin]), Some(fake));
        let dirs = search_dirs();
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
    }

    #[test]
    fn video_transcode_refuses_overwrite_and_preserves_selection() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("library");
        std::fs::create_dir_all(&lib).unwrap();
        let source = dir.path().join("电话.1.mp4");
        std::fs::write(&source, b"input").unwrap();
        let dest = lib.join("电话.1_2560.mp4");
        std::fs::write(&dest, b"original").unwrap();
        std::fs::write(lib.join(".selection"), b"keep.mp4").unwrap();
        let err = transcode(&source, &lib, &dir.path().join("ffmpeg-never-started")).unwrap_err();
        assert!(err.contains("未覆盖"), "{err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"original");
        assert_eq!(
            std::fs::read_to_string(lib.join(".selection")).unwrap(),
            "keep.mp4"
        );
        assert_eq!(
            std::fs::read_dir(&lib).unwrap().count(),
            2,
            "拒绝覆盖时视频库应保持原样"
        );
    }

    #[test]
    #[cfg(unix)]
    fn video_transcode_failure_removes_staging_and_writes_no_selection() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("library");
        let source = dir.path().join("dog.mp4");
        std::fs::write(&source, b"bad").unwrap();
        let ffmpeg = fake_command(
            dir.path(),
            "ffmpeg-fail",
            "#!/bin/sh\necho 'encoder unavailable' >&2\nexit 1\n",
        );
        let err = transcode(&source, &lib, &ffmpeg).unwrap_err();
        assert!(err.contains("encoder unavailable"), "{err}");
        assert!(lib.is_dir());
        assert_eq!(
            std::fs::read_dir(&lib).unwrap().count(),
            0,
            "失败后应清理临时目录"
        );
        assert!(!lib.join("dog_2560.mp4").exists());
        assert!(!lib.join(".selection").exists());
    }

    #[test]
    #[cfg(unix)]
    fn video_transcode_publishes_from_staging_without_touching_selection() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("library");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join(".selection"), "keep.mp4").unwrap();
        let source = dir.path().join("dog.mp4");
        std::fs::write(&source, b"input").unwrap();
        let script = "#!/bin/sh\nfor last do :; done\nprintf '%s' \"$last\" > \"${0%/*}/staging-path.txt\"\nprintf 'encoded' > \"$last\"\n";
        let ffmpeg = fake_command(dir.path(), "ffmpeg-ok", script);
        let dest = transcode(&source, &lib, &ffmpeg).unwrap();
        assert_eq!(dest, lib.join("dog_2560.mp4"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"encoded");
        assert_eq!(
            std::fs::read_to_string(lib.join(".selection")).unwrap(),
            "keep.mp4"
        );
        let staging =
            PathBuf::from(std::fs::read_to_string(dir.path().join("staging-path.txt")).unwrap());
        assert_eq!(staging.file_name().unwrap(), "output.mp4");
        let staging_dir = staging.parent().unwrap();
        assert_eq!(
            staging_dir.parent().unwrap(),
            lib,
            "临时目录应位于视频库内同一文件系统"
        );
        let temp_name = staging_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_lowercase();
        assert!(
            ![".mp4", ".mov", ".m4v"]
                .iter()
                .any(|ext| temp_name.ends_with(ext)),
            "临时目录名不能带视频扩展名"
        );
        let mut names: Vec<String> = std::fs::read_dir(&lib)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![".selection".to_owned(), "dog_2560.mp4".to_owned()]
        );
    }

    #[test]
    fn video_page_shows_preset_guide_and_keeps_source_after_failure() {
        use cpui::{Context, Offscreen};
        struct Screen {
            video: Video,
        }
        impl cpui::App for Screen {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                self.video.ui(ui);
            }
        }
        let source = "/Users/example/Movies/dog.mp4".to_owned();
        let mut screen = Screen {
            video: Video {
                source: source.clone(),
                ongoing: None,
                result: Some(Err("转码失败，请确认源视频可解码并含视频流。".into())),
            },
        };
        let mut ctx = Context::new(cpui::Theme::light());
        let mut target = Offscreen::new(760., 900., 1.).unwrap();
        ctx.frame(&mut target, &mut screen);
        ctx.frame(&mut target, &mut screen);
        let text = |ctx: &Context| {
            ctx.accessibility()
                .nodes
                .iter()
                .filter_map(|(_, n)| n.value().or_else(|| n.label()))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let content = text(&ctx);
        for expected in [
            "选择视频文件",
            "2560×1664",
            "HEVC VideoToolbox",
            "4 Mbps",
            "hvc1",
            "yuv420p",
            "无音轨",
            "系统设置",
            "屏幕保护程序",
            "转码失败",
            source.as_str(),
        ] {
            assert!(content.contains(expected), "缺少 {expected}：\n{content}");
        }
        screen.video.result = Some(Ok(PathBuf::from("/tmp/video-library/dog_2560.mp4")));
        ctx.frame(&mut target, &mut screen);
        ctx.frame(&mut target, &mut screen);
        assert!(
            text(&ctx).contains("/tmp/video-library/dog_2560.mp4"),
            "成功状态应显示结果文件路径"
        );
        use cpui::accesskit::{Action, ActionData, ActionRequest, TreeId};
        let input = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.value() == Some(source.as_str()) && node.supports_action(Action::SetValue)
            })
            .expect("空闲时源视频应可编辑")
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::SetValue,
            target_tree: TreeId::ROOT,
            target_node: input,
            data: Some(ActionData::Value("/tmp/new.mp4".into())),
        }));
        ctx.frame(&mut target, &mut screen);
        assert_eq!(screen.video.source, "/tmp/new.mp4");
        assert!(screen.video.result.is_none(), "换源后仍显示旧结果");
        let (tx, rx) = mpsc::channel();
        screen.video.ongoing = Some(rx);
        ctx.frame(&mut target, &mut screen);
        let editable = |ctx: &Context| {
            ctx.accessibility().nodes.iter().any(|(_, n)| {
                n.value() == Some("/tmp/new.mp4") && n.supports_action(Action::SetValue)
            })
        };
        assert!(!editable(&ctx), "转码中仍能换源");
        tx.send(Err("转码失败".into())).unwrap();
        ctx.frame(&mut target, &mut screen);
        assert!(editable(&ctx), "结束后应恢复编辑");
    }

    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "需要本机 FFmpeg、VideoToolbox 和独立验收目录"]
    fn video_live_hevc_transcode() {
        let folder = PathBuf::from(std::env::var("DOGGY_VIDEO_VERIFY").unwrap());
        assert!(folder.is_absolute(), "DOGGY_VIDEO_VERIFY 需要绝对路径");
        std::fs::create_dir_all(&folder).unwrap();
        let ffmpeg = ffmpeg_path().expect("未找到本机 FFmpeg");
        let source = folder.join("sample.test.mp4");
        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
            ])
            .args([
                "testsrc=size=640x480:rate=24:duration=0.5",
                "-f",
                "lavfi",
                "-i",
            ])
            .args(["sine=frequency=440:duration=0.5", "-c:v", "mpeg4"])
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success(), "生成合成源失败");
        let library = folder.join("library");
        let out = transcode(&source, &library, &ffmpeg).unwrap();
        assert_eq!(out, library.join("sample.test_2560.mp4"));
        assert!(out.is_file());
        let again = transcode(&source, &library, &ffmpeg).unwrap_err();
        assert!(again.contains("未覆盖"), "{again}");
        let probe = Command::new(&ffmpeg)
            .args(["-hide_banner", "-i"])
            .arg(&out)
            .output()
            .unwrap();
        let info = String::from_utf8_lossy(&probe.stderr);
        for expected in ["Video: hevc", "2560x1664", "yuv420p"] {
            assert!(info.contains(expected), "探测缺少 {expected}：\n{info}");
        }
        assert!(!info.contains("Audio:"), "输出不应包含音轨：\n{info}");
        assert!(!library.join(".selection").exists());
    }
}
