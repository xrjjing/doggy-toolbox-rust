//! 本地自定义壁纸：复用图片解码限制与 app_documents 存储，按需缓存模糊结果，绘制时不重复处理。
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use cpui::{FileDialog, FileDialogOutcome};
use std::sync::mpsc;

// 强度默认 100% 保持内置壁纸原貌，可向下调节；模糊默认对齐 Kettu 4px。
pub(super) const DEFAULT_STRENGTH: u8 = 100;
pub(super) const DEFAULT_BLUR: u8 = 4;
pub(super) const MAX_BLUR: u8 = 40;

#[derive(Default)]
pub(super) struct Wallpaper {
    image: Option<Bitmap>,
    // (模糊量, 处理后的半分辨率位图)：仅在模糊量变化时重建，滚动与调整强度不触发重新计算。
    cache: Option<(u8, Bitmap)>,
    pending: Option<mpsc::Receiver<Result<Bitmap, String>>>,
}

impl Wallpaper {
    const KEY: &str = "wallpaper-image";
    const SIDE: u32 = 960;

    pub(super) fn load(db: &Connection) -> Result<Self, String> {
        let Some(data) = store::get::<Option<String>>(db, Self::KEY)? else { return Ok(Self::default()) };
        let bytes = STANDARD.decode(data).map_err(|_| "壁纸数据无效")?;
        let image = Bitmap::from_png(&bytes).map_err(|_| "壁纸格式无效")?;
        Ok(Self { image: Some(image), cache: None, pending: None })
    }

    /// 返回当前自定义壁纸位图；模糊为 0 时直接复用原图，其余按模糊量缓存半分辨率结果。
    pub(super) fn bitmap(&mut self, blur: u8) -> Option<Bitmap> {
        let image = self.image.as_ref()?;
        let blur = blur.min(MAX_BLUR);
        if blur == 0 {
            return Some(image.clone());
        }
        if let Some((cached_blur, bitmap)) = &self.cache && *cached_blur == blur {
            return Some(bitmap.clone());
        }
        let processed = blur_bitmap(image, blur);
        self.cache = Some((blur, processed.clone()));
        Some(processed)
    }

    fn set(&mut self, db: &Connection, image: Option<Bitmap>) -> Result<(), String> {
        let data = image.as_ref().map(|b| STANDARD.encode(crate::images::encode(b)));
        store::put(db, Self::KEY, &data)?;
        self.image = image;
        self.cache = None;
        Ok(())
    }

    pub(super) fn tick(&mut self, ui: &mut Ui<'_>, db: &Connection, notice: &mut String) {
        match ui.file_dialog_outcome(Self::KEY) {
            Some(FileDialogOutcome::Chosen([path])) => {
                let source = crate::images::Source::File(path.clone());
                let (tx, rx) = mpsc::channel();
                let waker = ui.waker();
                self.pending = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(source.load(Self::SIDE));
                    waker.wake();
                });
            }
            Some(FileDialogOutcome::Unavailable) => *notice = "无法打开图片选择窗口".into(),
            _ => {}
        }
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("图片处理异常".into()),
        };
        self.pending = None;
        *notice = result.and_then(|b| self.set(db, Some(b))).err().unwrap_or_default();
    }

    pub(super) fn controls(&mut self, ui: &mut Ui<'_>, db: &Connection, notice: &mut String) {
        ui.row().w_fill().items_center().gap(8).flex_wrap().children(|ui| {
            if self.pending.is_some() {
                ui.text("正在处理壁纸图片…").muted();
                return;
            }
            if ui.button("选择本地壁纸").small().clicked() {
                ui.show_file_dialog(Self::KEY, FileDialog::open_file().title("选择本地壁纸").filter("图片", &["png", "jpg", "jpeg", "webp"]));
            }
            if self.image.is_some() && ui.button("恢复内置壁纸").small().ghost().clicked() {
                *notice = self.set(db, None).err().unwrap_or_default();
                ui.request_repaint();
            }
            ui.text(if self.image.is_some() {
                "已启用本地壁纸，可调节下方强度与模糊。"
            } else {
                "默认使用当前主题插画（同样可调强度与模糊），或选择 PNG、JPEG、WebP，最大 20 MiB。"
            }).text_sm().muted();
        });
    }
}

/// 半分辨率执行模糊，降低拖动滑杆与内置壁纸切换时的重复计算；拉伸后的等效模糊半径不变。
pub(super) fn blur_bitmap(image: &Bitmap, blur: u8) -> Bitmap {
    let blur = blur.min(MAX_BLUR);
    if blur == 0 {
        return image.clone();
    }
    let (w, h) = image.size();
    let (tw, th) = ((w / 2).max(1), (h / 2).max(1));
    let small = if (tw, th) != (w, h) {
        cpui_render::scale_rgba(image.rgba(), w, (0, 0, w, h), (tw, th))
    } else {
        image.rgba().to_vec()
    };
    let rgba = blur_rgba(tw, th, &small, (f32::from(blur) * 0.5).max(0.5));
    Bitmap::from_rgba(tw, th, rgba).expect("壁纸模糊生成失败")
}

/// 三遍可分离盒式模糊（等效高斯半径 `radius`），预乘 alpha 后累加避免透明边缘发黑。
pub(super) fn blur_rgba(width: u32, height: u32, rgba: &[u8], radius: f32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let radius = radius.max(0.).round() as usize;
    if radius == 0 || w == 0 || h == 0 {
        return rgba.to_vec();
    }
    let len = w * h;
    let pixels = rgba.as_chunks::<4>().0;
    let mut src: Vec<[u8; 4]> = Vec::with_capacity(len);
    for px in pixels {
        let a = u16::from(px[3]);
        let premul = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
        src.push([premul(px[0]), premul(px[1]), premul(px[2]), px[3]]);
    }
    let mut tmp = vec![[0u8; 4]; len];
    for _ in 0..3 {
        box_pass(&src, &mut tmp, w, h, radius, true);
        box_pass(&tmp, &mut src, w, h, radius, false);
    }
    // 复用最终 src 存储反预乘，避免再分配第三份 RGBA 缓冲。
    for p in &mut src {
        let a = u32::from(p[3]);
        if a == 0 {
            *p = [0, 0, 0, 0];
        } else {
            let half = a / 2;
            p[0] = ((u32::from(p[0]) * 255 + half) / a).min(255) as u8;
            p[1] = ((u32::from(p[1]) * 255 + half) / a).min(255) as u8;
            p[2] = ((u32::from(p[2]) * 255 + half) / a).min(255) as u8;
        }
    }
    src.into_flattened()
}

/// 横纵共用同一滑动窗口流程：步长 1 为横向行，步长 w 为纵向列。
fn box_pass(src: &[[u8; 4]], dst: &mut [[u8; 4]], w: usize, h: usize, r: usize, horizontal: bool) {
    let (lines, len, step) = if horizontal { (h, w, 1) } else { (w, h, w) };
    if len == 0 {
        return;
    }
    let span = (2 * r + 1) as u32;
    let inv = ((1u32 << 16) + span / 2) / span;
    let last = len - 1;
    macro_rules! norm {
        ($v:expr) => {
            ((($v.max(0) as u32) * inv + 32768) >> 16).min(255) as u8
        };
    }
    for line in 0..lines {
        let base = if horizontal { line * w } else { line };
        let (mut s0, mut s1, mut s2, mut s3) = (0i32, 0i32, 0i32, 0i32);
        // 初始窗口 [-r, r] 的边界夹取等价于 i.saturating_sub(r).min(last)。
        for i in 0..(2 * r + 1) {
            let p = src[base + i.saturating_sub(r).min(last) * step];
            s0 += i32::from(p[0]);
            s1 += i32::from(p[1]);
            s2 += i32::from(p[2]);
            s3 += i32::from(p[3]);
        }
        for x in 0..len {
            dst[base + x * step] = [norm!(s0), norm!(s1), norm!(s2), norm!(s3)];
            let left = src[base + x.saturating_sub(r) * step];
            let right = src[base + x.saturating_add(r + 1).min(last) * step];
            s0 += i32::from(right[0]) - i32::from(left[0]);
            s1 += i32::from(right[1]) - i32::from(left[1]);
            s2 += i32::from(right[2]) - i32::from(left[2]);
            s3 += i32::from(right[3]) - i32::from(left[3]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_smooths_hard_edge_and_leaves_radius_zero_untouched() {
        let rgba = vec![0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255];
        assert_eq!(blur_rgba(4, 1, &rgba, 0.), rgba);
        let blurred = blur_rgba(4, 1, &rgba, 2.);
        assert_eq!(blurred.len(), 16);
        let lum = |i: usize| i32::from(blurred[i * 4]);
        assert!(lum(1) > 0 && lum(2) < 255, "模糊应摊开阶跃边缘: {blurred:?}");
        assert!(lum(1) <= lum(2), "模糊后亮度应单调过渡: {blurred:?}");
    }

    #[test]
    fn blur_rgba_matches_reference_with_alpha_and_boundaries() {
        let rgba = vec![
            0, 0, 0, 0, 200, 100, 50, 128, 255, 255, 255, 255,
            10, 20, 30, 64, 100, 150, 200, 255, 250, 200, 100, 0,
        ];
        assert_eq!(
            blur_rgba(3, 2, &rgba, 1.),
            vec![
                144, 144, 156, 103, 169, 169, 175, 118, 186, 186, 194, 133,
                137, 142, 154, 104, 161, 166, 177, 117, 182, 184, 192, 130,
            ],
            "三遍横纵盒式模糊的边界夹取、预乘舍入与反预乘应保持不变"
        );
        assert_eq!(blur_rgba(1, 1, &[10, 20, 30, 0], 2.), vec![0, 0, 0, 0]);
    }

    #[test]
    fn wallpaper_roundtrips_and_reset_clears_cached_blur() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut pixels = vec![0u8; 8 * 4 * 4];
        for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[(i as u8) * 4, 40, 80, 255]);
        }
        let png = cpui_render::png::encode(8, 4, &pixels);
        let image = crate::images::Source::Paste(png).load(Wallpaper::SIDE).unwrap();
        let mut wallpaper = Wallpaper::default();
        assert!(wallpaper.bitmap(12).is_none());
        wallpaper.set(&db, Some(image)).unwrap();
        assert_eq!(wallpaper.bitmap(0).unwrap().rgba(), &pixels[..]);
        assert_eq!(wallpaper.bitmap(12).unwrap().size(), (4, 2));
        assert!(wallpaper.cache.is_some());
        let mut reloaded = Wallpaper::load(&db).unwrap();
        assert_eq!(reloaded.image.as_ref().unwrap().rgba(), &pixels[..]);
        reloaded.set(&db, None).unwrap();
        assert!(reloaded.image.is_none() && reloaded.cache.is_none());
        assert!(Wallpaper::load(&db).unwrap().image.is_none());
    }
}
