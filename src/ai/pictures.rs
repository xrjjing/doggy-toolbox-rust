//! 草稿只持有私有临时文件。发送后按内容独立存储，历史和提示词都不嵌入图片数据。
use super::store;
use base64::{Engine, engine::general_purpose::STANDARD};
use cpui::{Bitmap, IconName as Icon, Ui};
use crate::images::{encode, fit};
pub(super) use crate::images::Source;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, io::Write, sync::{Arc, mpsc}, time::Duration};
use tempfile::NamedTempFile;

const LIMIT: usize = 20;
const REQUEST: usize = 20 * 1024 * 1024;
const IMAGE: usize = 15 * 1024 * 1024 / 4;
// 缩略图展示逻辑长边最多 50，考虑 2 倍屏与 120% 界面缩放，120 像素采样即可避免放大。
const THUMB: u32 = 120;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Picture {
    id: String,
    size: usize,
    #[serde(skip)]
    staged: Option<Arc<NamedTempFile>>,
}

fn temp(bytes: &[u8]) -> Result<NamedTempFile, String> {
    let mut file = tempfile::Builder::new().suffix(".png").tempfile().map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    Ok(file)
}

fn prepare(source: Source) -> Result<(Picture, Bitmap), String> {
    // 统一重编码以去掉定位等元数据，并兼容只接受 PNG/JPEG 的模型。
    let mut image = source.load(2000)?;
    let mut data = encode(&image);
    while data.len() > IMAGE {
        let (w,h) = image.size();
        image = fit(&image, w.max(h) * 3 / 4);
        data = encode(&image);
    }
    let id = format!("{:x}", Sha256::digest(&data));
    Ok((Picture { id, size: data.len(), staged: Some(Arc::new(temp(&data)?)) }, fit(&image, THUMB)))
}

#[cfg(test)]
pub(super) fn fixture_picture() -> Picture {
    prepare(Source::Paste(cpui_render::png::encode(2, 2, &[42, 12, 80, 255].repeat(4))))
        .unwrap().0
}

#[derive(Default)]
pub(super) struct Pictures {
    pub items: Vec<Picture>,
    pending: Option<mpsc::Receiver<Result<(Picture, Bitmap), String>>>,
}

impl Pictures {
    pub fn busy(&self) -> bool { self.pending.is_some() }
    pub fn empty(&self) -> bool { self.items.is_empty() && !self.busy() }
    pub fn queue(&mut self, sources: Vec<Source>) -> Result<(), String> {
        if self.busy() { return Err("请等待当前图片处理完成".into()); }
        if self.items.len() + sources.len() > LIMIT { return Err("每轮最多 20 张图片".into()); }
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for source in sources {
                if tx.send(prepare(source)).is_err() { break; }
            }
        });
        self.pending = Some(rx);
        Ok(())
    }
    pub fn tray(&mut self, ui: &mut Ui<'_>, cache: &mut Thumbs, db: &Connection, notice: &mut String) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok((pic, thumb))) => {
                    if self.items.iter().any(|p| p.id == pic.id) {
                        *notice = "这张图片已添加".into();
                    } else {
                        cache.remember(&pic.id, thumb);
                        self.items.push(pic);
                    }
                }
                Ok(Err(e)) => *notice = e,
                Err(mpsc::TryRecvError::Empty) => (),
                Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
            }
            ui.request_repaint_after(Duration::from_millis(40));
        }
        if self.busy() { ui.row().items_center().gap(6).children(|ui| { ui.spinner(); ui.text("正在处理图片…").text_sm(); }); }
        if self.items.is_empty() { return; }
        let mut discard = None;
        ui.scroll().w_fill().h(62).children(|ui| {
            ui.row().w_fill().flex_wrap().items_center().gap(8).children(|ui| {
                let bg = ui.theme().background;
                for (i, pic) in self.items.iter().enumerate() {
                    ui.row().p(4).gap(2).items_center().rounded(9).bg(bg).children(|ui| {
                        cache.show(ui, db, pic, i);
                        if ui.button(format!("移除图片 {}", i + 1)).icon(Icon::Close).icon_only().small().ghost().tooltip("移除图片").clicked() { discard = Some(i); }
                    });
                }
            });
        });
        if let Some(i) = discard { self.items.remove(i); }
    }
}

// 每张最多 120×120×4 字节，120 张合计不超过 7 MiB。历史里只保留内容标识。
#[derive(Default)]
pub(super) struct Thumbs(VecDeque<(String, Bitmap)>);
impl Thumbs {
    fn remember(&mut self, id: &str, bitmap: Bitmap) {
        self.0.retain(|(key, _)| key != id);
        self.0.push_front((id.to_owned(), bitmap));
        if self.0.len() > 120 { self.0.pop_back(); }
    }
    pub fn show(&mut self, ui: &mut Ui<'_>, db: &Connection, pic: &Picture, index: usize) {
        let label = format!("图片 {} · {} KiB", index + 1, pic.size.div_ceil(1024));
        if let Some((_, bitmap)) = self.0.iter().find(|(id, _)| id == &pic.id) {
            let (w, h) = bitmap.size();
            let scale = 50. / w.max(h) as f32;
            ui.image(bitmap).size(w as f32 * scale, h as f32 * scale).alt(&label).tooltip(&label);
        } else if ui.button(&label).small().icon(Icon::Image).ghost().tooltip("加载预览").clicked() {
            if let Ok(bytes) = pic.bytes(db) && let Ok(image) = Bitmap::from_png(&bytes) {
                self.remember(&pic.id, fit(&image, THUMB));
            } else { ui.toast("本机没有可用的原图，请重新添加"); }
        }
    }
}

impl Picture {
    fn key(&self) -> String { format!("aiImage:{}", self.id) }
    fn bytes(&self, db: &Connection) -> Result<Vec<u8>, String> {
        let data = if let Some(file) = &self.staged {
            std::fs::read(file.path()).map_err(|e| e.to_string())?
        } else {
            let raw: String = store::get(db, &self.key())?;
            STANDARD.decode(raw).map_err(|_| "图片数据无效")?
        };
        if data.is_empty() || data.len() != self.size || data.len() > IMAGE || format!("{:x}", Sha256::digest(&data)) != self.id {
            return Err("本机图片缺失或已损坏，请重新添加".into());
        }
        Ok(data)
    }
}

/// 校验重试所需的全部图片后再启动 SDK。备份中的标识永不作为本机文件路径。
pub(super) fn files(db: &Connection, pictures: &[Picture], prompt: &str) -> Result<Vec<Arc<NamedTempFile>>, String> {
    if pictures.is_empty() { return Ok(vec![]); }
    let mut total = prompt.len();
    if pictures.len() > LIMIT { return Err("每轮最多 20 张图片".into()); }
    for p in pictures {
        if p.size > IMAGE { return Err("单张图片过大".into()); }
        total += p.size.div_ceil(3) * 4;
    }
    if total > REQUEST { return Err("图片和上下文合计超过 20 MiB，请减少图片或新建会话".into()); }
    pictures.iter().map(|p| {
        if let Some(file) = &p.staged { return Ok(file.clone()); }
        Ok(Arc::new(temp(&p.bytes(db)?)?))
    }).collect()
}

pub(super) fn persist(db: &Connection, pictures: &mut [Picture]) -> Result<(), String> {
    for p in pictures.iter_mut().filter(|p| p.staged.is_some()) {
        store::put(db, &p.key(), &STANDARD.encode(p.bytes(db)?))?;
        p.staged = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{App, Context, Offscreen, Theme};

    struct ThumbApp {
        cache: Thumbs,
        db: Connection,
        pic: Picture,
    }
    impl App for ThumbApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let Self { cache, db, pic } = self;
            ui.column().p(10.).children(|ui| cache.show(ui, db, pic, 0));
        }
    }

    #[test]
    fn attachment_limits_cache_and_roundtrip() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let png = cpui_render::png::encode(2400, 12, &[12, 63, 80, 255].repeat(2400*12));
        let (mut pic, thumb) = prepare(Source::Paste(png)).unwrap();
        assert_eq!(thumb.size().0, THUMB);
        let original = pic.bytes(&db).unwrap();
        assert_eq!(Bitmap::from_png(&original).unwrap().size(), (2000, 10));
        assert!(prepare(Source::Paste(vec![1,2,3])).is_err());
        assert!(files(&db, &vec![pic.clone(); LIMIT + 1], "问").is_err());
        let mut large = pic.clone();
        large.size = IMAGE;
        assert!(files(&db, &vec![large; 4], "问").is_err());
        let mut cache = Thumbs::default();
        for i in 0..130 { cache.remember(&i.to_string(), thumb.clone()); }
        assert_eq!(cache.0.len(), 120);
        assert_eq!(cache.0.back().unwrap().0, "10");
        persist(&db, std::slice::from_mut(&mut pic)).unwrap();
        assert!(pic.staged.is_none());
        let raw = serde_json::to_string(&pic).unwrap();
        assert!(!raw.contains("png") && raw.len() < 120);
        let restored: Picture = serde_json::from_str(&raw).unwrap();
        let reopened = files(&db, &[restored], "重试").unwrap();
        assert_eq!(std::fs::read(reopened[0].path()).unwrap(), original);
        store::put(&db, &pic.key(), &"YQ==").unwrap();
        assert!(files(&db, &[pic], "重试").is_err());
    }

    #[test]
    fn thumbnail_renders_at_fifty_logical_pixels_and_loads_history_on_demand() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        // 240×120 纯蓝图：缩略图应为 120×60，持久化后模拟重开历史。
        let png = cpui_render::png::encode(240, 120, &[0, 0, 255, 255].repeat(240 * 120));
        let (mut pic, thumb) = prepare(Source::Paste(png)).unwrap();
        assert_eq!(thumb.size(), (THUMB, THUMB / 2));
        persist(&db, std::slice::from_mut(&mut pic)).unwrap();
        let mut app = ThumbApp { cache: Thumbs::default(), db, pic };
        let mut ctx = Context::new(Theme::light());
        let mut target = Offscreen::new(160.0, 100.0, 2.0).unwrap();
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        // 历史缩略图不预载：先显示按需加载按钮。
        assert!(app.cache.0.is_empty());
        let label = format!("图片 1 · {} KiB", app.pic.size.div_ceil(1024));
        let button = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, n)| {
                (n.role() == Role::Button && n.label() == Some(label.as_str())).then_some(id)
            })
            .expect("历史图片应先显示按需加载按钮");
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: button,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert_eq!(app.cache.0.len(), 1);
        assert_eq!(app.cache.0[0].1.size(), (THUMB, THUMB / 2));
        let bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find_map(|(_, n)| {
                (n.role() == Role::Image && n.label() == Some(label.as_str()))
                    .then(|| n.bounds())
                    .flatten()
            })
            .expect("缩略图应实际渲染为图片节点");
        let (w, h) = (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0);
        assert!((w - 50.).abs() <= 1., "缩略图逻辑宽应为 50，实际 {w}");
        assert!((h - 25.).abs() <= 1., "缩略图逻辑高应为 25，实际 {h}");
        // 在 2 倍屏快照上核对中心像素，确认缩略图真的绘制出来而不只是无障碍节点。
        let snap = target.snapshot();
        let x = (((bounds.x0 + bounds.x1) / 2. * 2.) as usize).min(snap.width as usize - 1);
        let y = (((bounds.y0 + bounds.y1) / 2. * 2.) as usize).min(snap.height as usize - 1);
        let pixel = snap.pixels[y * snap.width as usize + x];
        assert_eq!(pixel & 0x00ff_ffff, 0x0000ff, "缩略图中心应绘制原图蓝色");
        assert_eq!(pixel >> 24, 0xff, "缩略图应不透明绘制");
    }
}
