//! 桌宠和对话附件共用本地图片读取、解码及等比缩放，不共享持久化数据。
use cpui::Bitmap;
use std::{fs::File, io::Read, path::PathBuf, sync::Mutex};

pub enum Source {
    File(PathBuf),
    Paste(Vec<u8>),
}

impl Source {
    pub fn load(self, side: u32) -> Result<Bitmap, String> {
        // 一次只解码一张大图，避免切换页面时同时保留多份原始像素。
        static DECODE: Mutex<()> = Mutex::new(());
        const LIMIT: usize = 20 * 1024 * 1024;
        let _guard = DECODE.lock().map_err(|_| "图片处理异常")?;
        let bytes = match self {
            Self::Paste(bytes) => bytes,
            Self::File(path) => {
                if !path.is_file() { return Err("请选择图片文件".into()); }
                let mut bytes = Vec::new();
                File::open(path).and_then(|f| f.take(LIMIT as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
                bytes
            }
        };
        if bytes.len() > LIMIT { return Err("单张原图不能超过 20 MiB".into()); }
        let decoded = if bytes.starts_with(b"\x89PNG") { Bitmap::from_png(&bytes) }
            else if bytes.starts_with(b"\xff\xd8") { Bitmap::from_jpeg(&bytes) }
            else { Bitmap::from_webp(&bytes) }.map_err(|_| "无法读取图片，请使用有效的 PNG、JPEG 或 WebP")?;
        drop(bytes);
        Ok(fit(&decoded, side))
    }
}

pub fn fit(bitmap: &Bitmap, side: u32) -> Bitmap {
    let (w, h) = bitmap.size();
    let edge = w.max(h);
    if edge <= side { return bitmap.clone(); }
    let size = ((w * side / edge).max(1), (h * side / edge).max(1));
    Bitmap::from_rgba(size.0, size.1, cpui_render::scale_rgba(bitmap.rgba(), w, (0, 0, w, h), size)).unwrap()
}

pub fn encode(bitmap: &Bitmap) -> Vec<u8> {
    let (w, h) = bitmap.size();
    cpui_render::png::encode(w, h, bitmap.rgba())
}
