//! 工具箱领域：把普通工具台、资料库与音频工具收拢在同一状态里。
mod audio;
mod video;

use cpui::Ui;
use doggy_library::Library;
use doggy_tools::{TOOLS, Workbench};
use rusqlite::Connection;

pub(crate) struct Toolbox {
    tools: Workbench,
    pub(crate) library: Library,
    audio: audio::Audio,
    video: video::Video,
    pub(crate) category: &'static str,
    pub(crate) origin: Option<(String, String)>,
}

impl Toolbox {
    pub(crate) fn load(db: &Connection) -> Result<Self, String> {
        Ok(Self {
            tools: Workbench::default(),
            library: Library::load(db)?,
            audio: audio::Audio::default(),
            video: video::Video::default(),
            category: "",
            origin: None,
        })
    }

    pub(crate) fn tick(&mut self, db: &Connection) -> bool {
        self.library.tick(db)
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui<'_>, page: &str, db: &Connection) {
        match page {
            "commands" | "credentials" | "prompts" | "http" => self.library.ui(ui, page, db),
            "audio" => self.audio.ui(ui),
            "video" => self.video.ui(ui),
            _ => self.tools.ui(ui, page),
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn translate_selection(
        &mut self,
        selection: Result<String, String>,
        waker: cpui::Waker,
    ) {
        self.tools.translate_selection(selection, waker);
    }

    /// 与宿主原入口条件一致：非敏感普通工具，以及资料库可复核的三个页面。
    pub(crate) fn can_review(page: &str) -> bool {
        Workbench::can_review(page) || matches!(page, "http" | "commands" | "prompts")
    }

    /// 与宿主原分发一致：普通工具走工具台草稿，其余交资料库。
    pub(crate) fn review(&self, page: &str) -> Option<String> {
        if TOOLS.iter().any(|t| t.0 == page) {
            self.tools.review(page)
        } else {
            self.library.review(page)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen};
    use serde_json::json;

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        crate::store::init(&db).unwrap();
        db
    }

    #[test]
    fn load_initializes_toolbox_state() {
        let db = memory_db();
        let mut toolbox = Toolbox::load(&db).unwrap();
        assert!(toolbox.category.is_empty());
        assert!(toolbox.origin.is_none());
        assert!(!toolbox.tick(&db));
    }

    #[test]
    fn review_routes_like_host_controls() {
        let db = memory_db();
        crate::store::put(
            &db,
            "commands",
            &json!({"commands":[{"id":"c1","title":"运行","lines":["node price.js"]}]}),
        )
        .unwrap();
        let mut toolbox = Toolbox::load(&db).unwrap();
        toolbox.library.open("commands", "c1");

        for page in ["base64", "commands", "prompts", "http"] {
            assert!(Toolbox::can_review(page), "{page}");
        }
        for page in ["jwt", "credentials", "audio", "video", "ledger"] {
            assert!(!Toolbox::can_review(page), "{page}");
        }
        assert!(toolbox.review("commands").unwrap().contains("node price.js"));
        assert!(toolbox.review("base64").is_some());
        assert!(toolbox.review("jwt").is_none());
        assert!(toolbox.review("audio").is_none());
        assert!(toolbox.review("video").is_none());
    }

    #[test]
    fn ui_dispatches_library_audio_and_tools() {
        struct Screen {
            toolbox: Toolbox,
            db: Connection,
            page: &'static str,
        }
        impl cpui::App for Screen {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let page = self.page;
                self.toolbox.ui(ui, page, &self.db);
            }
        }
        for (page, expected) in [
            ("commands", "新建命令"),
            ("audio", "选择音频文件"),
            ("video", "选择视频文件"),
            ("base64", "Base64"),
        ] {
            let db = memory_db();
            let mut screen = Screen {
                toolbox: Toolbox::load(&db).unwrap(),
                db,
                page,
            };
            let mut ctx = Context::new(cpui::Theme::light());
            let mut target = Offscreen::new(760., 900., 1.).unwrap();
            ctx.frame(&mut target, &mut screen);
            ctx.frame(&mut target, &mut screen);
            assert!(
                ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(expected)),
                "{page} 缺少 {expected}"
            );
        }
    }
}
