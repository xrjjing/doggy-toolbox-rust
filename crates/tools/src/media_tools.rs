//! 图片与实时通信类工具：二维码生成、图片 Base64 互转、WebSocket 测试。
//! 语义对齐参考实现 `core-qrcode.ts`、`core-image-base64.ts`、`core-websocket.ts`。
//!
//! 耗时操作（WebSocket 连接与收发、文件读写）全部放在后台线程通过 mpsc 通道与界面交互。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use cpui::{Bitmap, ClipboardImage, FileDialog, Waker, Ui};
use qrcode::{EcLevel, QrCode};
use serde_json::Value;
use tungstenite::Message;
use tungstenite::stream::MaybeTlsStream;

use crate::ui_kit::{self, Snapshot};
use crate::util::{
    base64_decode, base64_encode, civil_from_days, json_pretty, now_unix_millis, pad2, pad3,
};

#[derive(Default)]
pub struct State {
    pub qrcode: QrState,
    pub img_base64: ImgState,
    pub websocket: WsState,
}

// ===================== 二维码 =====================

pub struct QrState {
    pub text: String,
    /// choice: 0 L，1 M，2 Q，3 H。
    pub level: usize,
    pub size: String,
    pub margin: String,
    pub dark: String,
    pub light: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    pub bitmap: Option<Bitmap>,
    pub png: Vec<u8>,
}

impl Default for QrState {
    fn default() -> Self {
        Self {
            text: String::new(),
            level: 1,
            size: "256".to_string(),
            margin: "4".to_string(),
            dark: "#000000".to_string(),
            light: "#ffffff".to_string(),
            output: String::new(),
            extra: String::new(),
            error: None,
            bitmap: None,
            png: Vec::new(),
        }
    }
}

impl QrState {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: self.text.clone(),
            output: self.extra.clone(),
            extra: self.output.clone(),
        }
    }
}

/// 各容错等级下的参考容量（数字 / 字母数字 / 字节）。
pub fn qr_capacity(level: &str) -> (u32, u32, u32) {
    match level {
        "L" => (7089, 4296, 2953),
        "M" => (5596, 3391, 2331),
        "Q" => (3993, 2420, 1663),
        _ => (3057, 1852, 1273),
    }
}

fn parse_hex_color(text: &str) -> Result<(u8, u8, u8), String> {
    let raw = text.trim().trim_start_matches('#');
    let expanded = match raw.len() {
        3 => raw.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => raw.to_string(),
        _ => return Err(format!("颜色格式无效：{text}（应为 #RRGGBB）")),
    };
    let parse = |range: std::ops::Range<usize>| -> Result<u8, String> {
        u8::from_str_radix(&expanded[range], 16).map_err(|_| format!("颜色格式无效：{text}"))
    };
    Ok((parse(0..2)?, parse(2..4)?, parse(4..6)?))
}

/// 二维码生成结果。
pub struct QrResult {
    pub svg: String,
    pub module_count: usize,
    pub actual_size: u32,
    pub byte_length: usize,
    pub capacity: (u32, u32, u32),
    pub rgba: Vec<u8>,
    pub png: Vec<u8>,
}

/// 生成二维码矩阵并渲染为 SVG / RGBA / PNG。
pub fn generate_qr_code(
    text: &str,
    size: u32,
    margin: u32,
    level: &str,
    dark: &str,
    light: &str,
) -> Result<QrResult, String> {
    let content = text.trim();
    if content.is_empty() {
        return Err("请输入要编码到二维码的内容".to_string());
    }
    let (dark_rgb, light_rgb) = (parse_hex_color(dark)?, parse_hex_color(light)?);
    let ec = match level {
        "L" => EcLevel::L,
        "M" => EcLevel::M,
        "Q" => EcLevel::Q,
        _ => EcLevel::H,
    };
    let code = QrCode::with_error_correction_level(content.as_bytes(), ec)
        .map_err(|error| format!("二维码生成失败：{error}"))?;
    let module_count = code.width();
    let colors = code.to_colors();
    let cell_size = ((size.saturating_sub(margin * 2)) / module_count as u32).max(1);
    let actual_size = cell_size * module_count as u32 + margin * 2;

    // SVG：与参考实现保持“同一矩阵 + 自定义颜色 + cellSize / margin”的结果
    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {actual_size} {actual_size}\" width=\"{actual_size}\" height=\"{actual_size}\" shape-rendering=\"crispEdges\">"
    ));
    svg.push_str(&format!(
        "<rect width=\"{actual_size}\" height=\"{actual_size}\" fill=\"{light}\"/>"
    ));
    svg.push_str(&format!("<path fill=\"{dark}\" d=\""));
    for (index, color) in colors.iter().enumerate() {
        if *color == qrcode::Color::Dark {
            let row = index / module_count;
            let column = index % module_count;
            let x = margin + column as u32 * cell_size;
            let y = margin + row as u32 * cell_size;
            svg.push_str(&format!(
                "M{x} {y}h{cell_size}v{cell_size}h-{cell_size}z"
            ));
        }
    }
    svg.push_str("\"/></svg>");

    // RGBA 像素：先铺浅色背景，再按矩阵绘制深色模块
    let mut rgba = vec![0u8; (actual_size as usize) * (actual_size as usize) * 4];
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[light_rgb.0, light_rgb.1, light_rgb.2, 255]);
    }
    for (index, color) in colors.iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let row = index / module_count;
        let column = index % module_count;
        let x0 = margin + column as u32 * cell_size;
        let y0 = margin + row as u32 * cell_size;
        for y in y0..(y0 + cell_size) {
            for x in x0..(x0 + cell_size) {
                let offset = ((y * actual_size + x) * 4) as usize;
                rgba[offset..offset + 4]
                    .copy_from_slice(&[dark_rgb.0, dark_rgb.1, dark_rgb.2, 255]);
            }
        }
    }
    let png = cpui_render::png::encode(actual_size, actual_size, &rgba);

    Ok(QrResult {
        svg,
        module_count,
        actual_size,
        byte_length: content.len(),
        capacity: qr_capacity(level),
        rgba,
        png,
    })
}

// ===================== 图片 Base64 =====================

pub struct ImgState {
    pub input: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    /// choice: 0 Base64/Data URI -> 信息与预览，1 选择图片文件 -> Base64。
    pub mode: usize,
    /// 切换输出形式：false 输出 Data URI，true 只输出纯 Base64。
    pub plain_base64: bool,
    pub bitmap: Option<Bitmap>,
    /// 最近一次解析出的图片内容，用于“导出图片文件”。
    pub decoded: Option<(String, Vec<u8>)>,
}

impl Default for ImgState {
    fn default() -> Self {
        Self {
            input: String::new(),
            output: String::new(),
            extra: String::new(),
            error: None,
            mode: 0,
            plain_base64: false,
            bitmap: None,
            decoded: None,
        }
    }
}

impl ImgState {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: self.input.clone(),
            output: self.output.clone(),
            extra: self.extra.clone(),
        }
    }
}

const SUPPORTED_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/svg+xml",
    "image/bmp",
    "image/x-icon",
    "image/vnd.microsoft.icon",
];

fn image_mime_from_filename(filename: &str) -> Option<&'static str> {
    let extension = filename.rsplit('.').next()?.to_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

fn image_extension_from_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        _ => "png",
    }
}

fn format_image_file_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.2} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / 1024.0 / 1024.0)
    }
}

/// 去掉空白并补齐 padding。
pub fn normalize_base64_text(value: &str) -> String {
    let cleaned: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    match cleaned.len() % 4 {
        2 => format!("{cleaned}=="),
        3 => format!("{cleaned}="),
        _ => cleaned,
    }
}

/// 纯文本层面的 Base64 校验。
pub fn is_valid_base64_string(value: &str) -> bool {
    let normalized = normalize_base64_text(value);
    if normalized.is_empty() || normalized.len() % 4 == 1 {
        return false;
    }
    normalized
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
}

/// Data URI 解析结果。
pub struct ParsedImageDataUri {
    pub mime_type: String,
    pub base64: String,
    pub is_valid: bool,
}

/// 解析 `data:<mime>;base64,<内容>` 形式的 Data URI。
pub fn parse_image_data_uri(data_uri: &str) -> ParsedImageDataUri {
    let Some(rest) = data_uri.strip_prefix("data:") else {
        return ParsedImageDataUri {
            mime_type: String::new(),
            base64: String::new(),
            is_valid: false,
        };
    };
    let Some((meta, payload)) = rest.split_once(',') else {
        return ParsedImageDataUri {
            mime_type: String::new(),
            base64: String::new(),
            is_valid: false,
        };
    };
    let (mime_part, params) = match meta.split_once(';') {
        Some((mime, params)) => (mime, params),
        None => (meta, ""),
    };
    let mime_type = if mime_part.is_empty() {
        "application/octet-stream".to_string()
    } else {
        mime_part.to_string()
    };
    let base64 = normalize_base64_text(payload);
    let is_base64_encoded = params.to_lowercase().contains(";base64")
        || meta.to_lowercase().split(';').any(|item| item == "base64");
    if is_base64_encoded && !is_valid_base64_string(&base64) {
        return ParsedImageDataUri {
            mime_type: String::new(),
            base64: String::new(),
            is_valid: false,
        };
    }
    ParsedImageDataUri {
        mime_type,
        base64,
        is_valid: true,
    }
}

/// 由 Base64 长度近似还原原始字节数。
pub fn get_original_image_size_from_base64(base64: &str) -> usize {
    let normalized = normalize_base64_text(base64);
    let padding = normalized.chars().rev().take_while(|c| *c == '=').count();
    normalized.len() * 3 / 4 - padding
}

/// 用 magic prefix 推断图片 MIME。
pub fn infer_image_mime_type_from_base64(base64: &str) -> &'static str {
    let normalized = normalize_base64_text(base64);
    if normalized.starts_with("/9j/") {
        return "image/jpeg";
    }
    if normalized.starts_with("R0lG") {
        return "image/gif";
    }
    if normalized.starts_with("UklGR") {
        return "image/webp";
    }
    if normalized.starts_with("iVBOR") {
        return "image/png";
    }
    if normalized.starts_with("Qk") {
        return "image/bmp";
    }
    "image/png"
}

/// 兼容完整 Data URI 与纯 Base64 两种输入，返回 (Data URI, MIME, Base64)。
pub fn ensure_image_data_uri(input: &str) -> Result<(String, String, String), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入图片 Base64 或 Data URI".to_string());
    }
    if trimmed.starts_with("data:image/") {
        let parsed = parse_image_data_uri(trimmed);
        if !parsed.is_valid || !SUPPORTED_IMAGE_MIME_TYPES.contains(&parsed.mime_type.as_str()) {
            return Err("无效的图片 Data URI".to_string());
        }
        return Ok((
            format!("data:{};base64,{}", parsed.mime_type, parsed.base64),
            parsed.mime_type,
            parsed.base64,
        ));
    }
    let normalized = normalize_base64_text(trimmed);
    if !is_valid_base64_string(&normalized) {
        return Err("无效的 Base64 格式".to_string());
    }
    let mime_type = infer_image_mime_type_from_base64(&normalized).to_string();
    Ok((
        format!("data:{mime_type};base64,{normalized}"),
        mime_type,
        normalized,
    ))
}

/// 文件选择与预览的字节上限，对应参考实现的 5MB 限制。
pub const MAX_PREVIEW_FILE_BYTES: usize = 5 * 1024 * 1024;
/// 预览图单边最大像素数。
pub const MAX_PREVIEW_IMAGE_SIDE: u32 = 8192;
/// 预览图总像素上限（对应约 64MB 非预乘 RGBA 缓冲区）。
pub const MAX_PREVIEW_IMAGE_PIXELS: u64 = 16_000_000;

/// 解码前统一校验尺寸上限，避免超大图片占满内存。
fn check_preview_dimensions(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效（宽高不能为 0）".to_string());
    }
    if width > MAX_PREVIEW_IMAGE_SIDE
        || height > MAX_PREVIEW_IMAGE_SIDE
        || u64::from(width) * u64::from(height) > MAX_PREVIEW_IMAGE_PIXELS
    {
        return Err(format!(
            "图片尺寸 {width}×{height} 超出预览上限（单边 ≤ {MAX_PREVIEW_IMAGE_SIDE}，总像素 ≤ {MAX_PREVIEW_IMAGE_PIXELS}）"
        ));
    }
    Ok(())
}

/// 把字节解码成 CPUI 位图：PNG / JPEG / GIF（首帧）/ WebP（首帧）/ BMP / ICO / SVG。
///
/// 每种格式都先校验尺寸上限再解码；SVG 只允许内嵌 data URI 资源，不读取本地文件或网络。
pub fn decode_bitmap(mime_type: &str, bytes: &[u8]) -> Result<Bitmap, String> {
    match mime_type {
        "image/png" => {
            if let Some((width, height)) = png_dimensions(bytes) {
                check_preview_dimensions(width, height)?;
            }
            Bitmap::from_png(bytes).map_err(|error| format!("PNG 解码失败：{error}"))
        }
        "image/jpeg" => {
            if let Some((width, height)) = jpeg_dimensions(bytes) {
                check_preview_dimensions(width, height)?;
            }
            Bitmap::from_jpeg(bytes).map_err(|error| format!("JPEG 解码失败：{error}"))
        }
        "image/gif" => decode_gif(bytes),
        "image/webp" => decode_webp(bytes),
        "image/bmp" => decode_bmp(bytes),
        "image/x-icon" | "image/vnd.microsoft.icon" => decode_ico(bytes),
        "image/svg+xml" => decode_svg(bytes),
        other => Err(format!("不支持的图片类型：{other}")),
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some((
        u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
    ))
}

/// 扫描 JPEG 段找 SOF 尺寸，用于解码前拦截超大图片。
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut index = 2usize;
    while index + 1 < bytes.len() {
        if bytes[index] != 0xFF {
            index += 1;
            continue;
        }
        let mut marker = bytes[index + 1];
        while marker == 0xFF {
            index += 1;
            marker = *bytes.get(index + 1)?;
        }
        index += 2;
        match marker {
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 | 0xDA => return None,
            _ => {}
        }
        let length = u16::from_be_bytes([*bytes.get(index)?, *bytes.get(index + 1)?]) as usize;
        if length < 2 {
            return None;
        }
        if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
            if index + 7 > bytes.len() {
                return None;
            }
            let height = u16::from_be_bytes([bytes[index + 3], bytes[index + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[index + 5], bytes[index + 6]]) as u32;
            return Some((width, height));
        }
        index += length;
    }
    None
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return None;
    }
    Some((
        u16::from_le_bytes([bytes[6], bytes[7]]) as u32,
        u16::from_le_bytes([bytes[8], bytes[9]]) as u32,
    ))
}

/// GIF 预览取首帧，按逻辑屏幕尺寸合成到透明画布（首帧可能只是子矩形）。
fn decode_gif(bytes: &[u8]) -> Result<Bitmap, String> {
    if let Some((width, height)) = gif_dimensions(bytes) {
        check_preview_dimensions(width, height)?;
    }
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.check_frame_consistency(true);
    let mut decoder = options
        .read_info(std::io::Cursor::new(bytes))
        .map_err(|error| format!("GIF 解码失败：{error}"))?;
    let width = decoder.width() as u32;
    let height = decoder.height() as u32;
    check_preview_dimensions(width, height)?;
    let frame = decoder
        .read_next_frame()
        .map_err(|error| format!("GIF 解码失败：{error}"))?
        .ok_or_else(|| "GIF 没有可显示的帧".to_string())?;
    let frame_width = frame.width as usize;
    let frame_height = frame.height as usize;
    let expected = frame_width * frame_height * 4;
    if frame.buffer.len() < expected {
        return Err("GIF 帧数据不完整".to_string());
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for row in 0..frame_height {
        let y = frame.top as usize + row;
        if y >= height as usize {
            break;
        }
        for col in 0..frame_width {
            let x = frame.left as usize + col;
            if x >= width as usize {
                continue;
            }
            let source = (row * frame_width + col) * 4;
            let target = (y * width as usize + x) * 4;
            rgba[target..target + 4].copy_from_slice(&frame.buffer[source..source + 4]);
        }
    }
    Bitmap::from_rgba(width, height, rgba).ok_or_else(|| "GIF 像素数据与画布尺寸不匹配".to_string())
}

/// 从 RIFF 头解析 WebP 尺寸（VP8 / VP8L / VP8X），在完整解码前拦截超大图片。
fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " => {
            if bytes[23..26] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let width = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3FFF;
            let height = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3FFF;
            Some((width, height))
        }
        b"VP8L" => {
            if bytes[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => {
            let width =
                u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]).checked_add(1)?;
            let height =
                u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]).checked_add(1)?;
            Some((width, height))
        }
        _ => None,
    }
}

fn decode_webp(bytes: &[u8]) -> Result<Bitmap, String> {
    if let Some((width, height)) = webp_dimensions(bytes) {
        check_preview_dimensions(width, height)?;
    }
    let bitmap = Bitmap::from_webp(bytes).map_err(|error| format!("WebP 解码失败：{error}"))?;
    check_preview_dimensions(bitmap.size().0, bitmap.size().1)?;
    Ok(bitmap)
}

/// 按位掩码提取通道并缩放到 0..=255。
fn extract_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    let raw = (value >> shift) & max;
    (((u64::from(raw) * 255 + u64::from(max) / 2) / u64::from(max)).min(255)) as u8
}

fn palette_color(dib: &[u8], palette_offset: usize, palette_count: usize, index: usize) -> (u8, u8, u8) {
    if index >= palette_count {
        return (0, 0, 0);
    }
    let base = palette_offset + index * 4;
    (dib[base + 2], dib[base + 1], dib[base])
}

/// 解码 BMP / ICO 的 DIB 位图数据；`pixel_offset` 为相对 `dib` 起点的像素偏移（ICO 省略时自动计算）。
fn decode_dib(dib: &[u8], ico: bool, pixel_offset: Option<usize>) -> Result<Bitmap, String> {
    if dib.len() < 40 {
        return Err("BMP/ICO 位图头不完整".to_string());
    }
    let header_size = read_u32_le(dib, 0).unwrap() as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(format!("不支持的 BMP/ICO 位图头大小：{header_size}"));
    }
    let raw_width = read_u32_le(dib, 4).unwrap() as i32;
    let raw_height = read_u32_le(dib, 8).unwrap() as i32;
    let bpp = read_u16_le(dib, 14).unwrap();
    let compression = read_u32_le(dib, 16).unwrap();
    let colors_used = read_u32_le(dib, 32).unwrap() as usize;
    if raw_width <= 0 {
        return Err("BMP/ICO 宽度无效".to_string());
    }
    let width = raw_width as u32;
    let (height, top_down) = if ico {
        let doubled = raw_height.unsigned_abs() / 2;
        if doubled == 0 {
            return Err("ICO 高度无效".to_string());
        }
        (doubled, false)
    } else if raw_height < 0 {
        ((-raw_height) as u32, true)
    } else if raw_height == 0 {
        return Err("BMP 高度无效".to_string());
    } else {
        (raw_height as u32, false)
    };
    check_preview_dimensions(width, height)?;
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(format!("不支持的 BMP 位深：{bpp}"));
    }
    if !matches!(compression, 0 | 3 | 6) {
        return Err(format!("不支持的 BMP 压缩方式：{compression}"));
    }
    let has_masks = matches!(compression, 3 | 6);
    let mut masks = [0u32; 4];
    let mut masks_len = 0usize;
    if has_masks {
        if header_size >= 52 {
            masks[0] = read_u32_le(dib, 40).unwrap_or(0);
            masks[1] = read_u32_le(dib, 44).unwrap_or(0);
            masks[2] = read_u32_le(dib, 48).unwrap_or(0);
            masks[3] = read_u32_le(dib, 52).unwrap_or(0);
        } else {
            masks[0] = read_u32_le(dib, header_size).ok_or("BMP 位域掩码不完整")?;
            masks[1] = read_u32_le(dib, header_size + 4).ok_or("BMP 位域掩码不完整")?;
            masks[2] = read_u32_le(dib, header_size + 8).ok_or("BMP 位域掩码不完整")?;
            masks_len = 12;
        }
    } else {
        masks = match bpp {
            16 => [0x7C00, 0x03E0, 0x001F, 0],
            32 => [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, if ico { 0xFF00_0000 } else { 0 }],
            _ => [0; 4],
        };
    }
    let palette_offset = header_size + masks_len;
    let palette_count = if bpp <= 8 {
        if colors_used == 0 { 1usize << bpp } else { colors_used }
    } else {
        0
    };
    let palette_end = palette_offset
        .checked_add(palette_count * 4)
        .ok_or_else(|| "BMP/ICO 调色板偏移溢出".to_string())?;
    if palette_end > dib.len() {
        return Err("BMP/ICO 调色板不完整".to_string());
    }
    let data_offset = pixel_offset.unwrap_or(palette_end);
    let row_stride = ((width as usize * bpp as usize + 31) / 32) * 4;
    let needed = row_stride
        .checked_mul(height as usize)
        .ok_or_else(|| "BMP/ICO 像素数据过大".to_string())?;
    let pixel_end = data_offset
        .checked_add(needed)
        .ok_or_else(|| "BMP/ICO 像素数据过大".to_string())?;
    if pixel_end > dib.len() {
        return Err("BMP/ICO 像素数据不完整".to_string());
    }
    let pixels = &dib[data_offset..pixel_end];
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for row_index in 0..height as usize {
        let source_row = if top_down { row_index } else { height as usize - 1 - row_index };
        let row = &pixels[source_row * row_stride..(source_row + 1) * row_stride];
        for column in 0..width as usize {
            let (red, green, blue, alpha) = match bpp {
                24 => {
                    let at = column * 3;
                    (row[at + 2], row[at + 1], row[at], 255)
                }
                32 => {
                    let at = column * 4;
                    let value =
                        u32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
                    let alpha = if masks[3] == 0 {
                        255
                    } else {
                        extract_channel(value, masks[3])
                    };
                    (
                        extract_channel(value, masks[0]),
                        extract_channel(value, masks[1]),
                        extract_channel(value, masks[2]),
                        alpha,
                    )
                }
                16 => {
                    let value = u32::from(u16::from_le_bytes([row[column * 2], row[column * 2 + 1]]));
                    (
                        extract_channel(value, masks[0]),
                        extract_channel(value, masks[1]),
                        extract_channel(value, masks[2]),
                        255,
                    )
                }
                8 => {
                    let (red, green, blue) =
                        palette_color(dib, palette_offset, palette_count, row[column] as usize);
                    (red, green, blue, 255)
                }
                4 => {
                    let byte = row[column / 2];
                    let index = if column % 2 == 0 { byte >> 4 } else { byte & 0x0F } as usize;
                    let (red, green, blue) =
                        palette_color(dib, palette_offset, palette_count, index);
                    (red, green, blue, 255)
                }
                _ => {
                    let byte = row[column / 8];
                    let bit = (byte >> (7 - column % 8)) & 1;
                    let (red, green, blue) =
                        palette_color(dib, palette_offset, palette_count, bit as usize);
                    (red, green, blue, 255)
                }
            };
            let target = (row_index * width as usize + column) * 4;
            rgba[target..target + 4].copy_from_slice(&[red, green, blue, alpha]);
        }
    }
    if ico {
        // 32 位 ICO 全透明时回退到 AND 掩码，避免把全 0 alpha 当成完全不可见
        let alpha_all_zero = bpp == 32 && rgba.chunks_exact(4).all(|pixel| pixel[3] == 0);
        let and_offset = pixel_end;
        let and_stride = (width as usize).div_ceil(32) * 4;
        let and_end = and_offset + and_stride * height as usize;
        if and_end <= dib.len() && (bpp != 32 || alpha_all_zero) {
            for row_index in 0..height as usize {
                let source_row = height as usize - 1 - row_index;
                let row = &dib[and_offset + source_row * and_stride..][..and_stride];
                for column in 0..width as usize {
                    let masked = (row[column / 8] >> (7 - column % 8)) & 1 == 1;
                    let target = (row_index * width as usize + column) * 4;
                    if masked {
                        rgba[target + 3] = 0;
                    } else if alpha_all_zero {
                        rgba[target + 3] = 255;
                    }
                }
            }
        }
    }
    Bitmap::from_rgba(width, height, rgba).ok_or_else(|| "BMP/ICO 像素数据与尺寸不匹配".to_string())
}

fn decode_bmp(bytes: &[u8]) -> Result<Bitmap, String> {
    if bytes.len() < 54 || &bytes[..2] != b"BM" {
        return Err("BMP 文件头无效".to_string());
    }
    let pixel_offset = read_u32_le(bytes, 10).ok_or("BMP 文件头无效")? as usize;
    if pixel_offset < 14 {
        return Err("BMP 像素偏移无效".to_string());
    }
    decode_dib(&bytes[14..], false, Some(pixel_offset - 14))
}

fn decode_ico(bytes: &[u8]) -> Result<Bitmap, String> {
    if bytes.len() < 6 || read_u16_le(bytes, 0) != Some(0) || read_u16_le(bytes, 2) != Some(1) {
        return Err("ICO 文件头无效".to_string());
    }
    let count = read_u16_le(bytes, 4).unwrap() as usize;
    if count == 0 {
        return Err("ICO 不包含图像条目".to_string());
    }
    let mut best: Option<(u32, usize, usize)> = None;
    for index in 0..count {
        let base = 6 + index * 16;
        if base + 16 > bytes.len() {
            break;
        }
        let width = if bytes[base] == 0 { 256u32 } else { u32::from(bytes[base]) };
        let height = if bytes[base + 1] == 0 { 256u32 } else { u32::from(bytes[base + 1]) };
        let bit_count = u32::from(read_u16_le(bytes, base + 6).unwrap_or(0));
        let size = read_u32_le(bytes, base + 8).unwrap_or(0) as usize;
        let offset = read_u32_le(bytes, base + 12).unwrap_or(0) as usize;
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > bytes.len()) {
            continue;
        }
        let score = width.saturating_mul(height).saturating_mul(bit_count.max(1));
        if best.is_none_or(|(best_score, _, _)| score > best_score) {
            best = Some((score, offset, size));
        }
    }
    let Some((_, offset, size)) = best else {
        return Err("ICO 中没有可解析的图像条目".to_string());
    };
    let data = &bytes[offset..offset + size];
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        if let Some((width, height)) = png_dimensions(data) {
            check_preview_dimensions(width, height)?;
        }
        return Bitmap::from_png(data).map_err(|error| format!("ICO 内 PNG 解码失败：{error}"));
    }
    decode_dib(data, true, None)
}

/// SVG 解析选项：只允许内嵌 data URI 图片，拒绝本地路径与 URL，避免预览触发外部文件读取。
fn svg_options() -> resvg::usvg::Options<'static> {
    resvg::usvg::Options {
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..resvg::usvg::Options::default()
    }
}

/// 用 resvg 把 SVG 光栅化到非预乘 RGBA；未启用文本与外部资源，尺寸超限直接报错。
fn decode_svg(bytes: &[u8]) -> Result<Bitmap, String> {
    if bytes.starts_with(&[0x1F, 0x8B]) {
        return Err("暂不支持预览 SVGZ 压缩格式，请提供未压缩的 SVG".to_string());
    }
    let tree = resvg::usvg::Tree::from_data(bytes, &svg_options())
        .map_err(|error| format!("SVG 解析失败：{error}"))?;
    let (width, height) = tree.size().to_int_size().dimensions();
    check_preview_dimensions(width, height)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "SVG 渲染缓冲区创建失败".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    // resvg 输出预乘 alpha，CPUI Bitmap 需要非预乘 RGBA
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in pixmap.data().chunks_exact(4) {
        let alpha = pixel[3];
        if alpha == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else if alpha == 255 {
            rgba.extend_from_slice(pixel);
        } else {
            let scale = |channel: u8| {
                ((u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255)
                    as u8
            };
            rgba.extend_from_slice(&[
                scale(pixel[0]),
                scale(pixel[1]),
                scale(pixel[2]),
                alpha,
            ]);
        }
    }
    Bitmap::from_rgba(width, height, rgba).ok_or_else(|| "SVG 像素数据与尺寸不匹配".to_string())
}

// ===================== WebSocket =====================

/// 客户端发往后台线程的指令。
enum WsCommand {
    Send(String),
    Close,
}

/// 后台线程发回界面的事件。
enum WsEvent {
    Connected,
    Sent(String),
    Received(String),
    System(String),
    Error(String),
    Closed,
}

/// 一条收发记录。
pub struct WsRecord {
    pub kind: &'static str,
    pub timestamp: String,
    pub content: String,
}

pub struct WsState {
    pub url: String,
    pub send_text: String,
    pub auto_format: bool,
    pub auto_reconnect: bool,
    pub records: Vec<WsRecord>,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    pub connected: bool,
    pub connecting: bool,
    command: Option<Sender<WsCommand>>,
    events: Option<Receiver<WsEvent>>,
}

impl Default for WsState {
    fn default() -> Self {
        Self {
            url: String::new(),
            send_text: String::new(),
            auto_format: true,
            auto_reconnect: false,
            records: Vec::new(),
            output: String::new(),
            extra: String::new(),
            error: None,
            connected: false,
            connecting: false,
            command: None,
            events: None,
        }
    }
}

impl WsState {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: format!("{}\n---\n{}", self.url, self.send_text),
            output: self.output.clone(),
            extra: self.extra.clone(),
        }
    }
}

/// 只接受 `ws://` 与 `wss://` 协议。
pub fn is_valid_websocket_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(parsed) => matches!(parsed.scheme(), "ws" | "wss"),
        Err(_) => false,
    }
}

/// 看起来像 JSON 时格式化，否则原样返回。
pub fn try_format_websocket_json(text: &str) -> String {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => json_pretty(&value, "  "),
        Err(_) => text.to_string(),
    }
}

fn ws_timestamp() -> String {
    let millis = now_unix_millis();
    let days = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let (_, _, _) = civil_from_days(days);
    format!(
        "{}:{}:{}.{}",
        pad2(rem / 3_600_000),
        pad2((rem % 3_600_000) / 60_000),
        pad2((rem % 60_000) / 1000),
        pad3(rem % 1000)
    )
}

fn set_read_timeout(stream: &mut MaybeTlsStream<std::net::TcpStream>) {
    let timeout = Some(Duration::from_millis(120));
    if let MaybeTlsStream::Plain(tcp) = stream {
        let _ = tcp.set_read_timeout(timeout);
        return;
    }
    if let MaybeTlsStream::NativeTls(tls) = stream {
        let _ = tls.get_ref().set_read_timeout(timeout);
    }
}

/// 向界面发送事件；界面接收端已释放时返回 `false`，后台线程据此停止重连并退出。
fn ws_emit(events: &Sender<WsEvent>, waker: &Waker, event: WsEvent) -> bool {
    if events.send(event).is_err() {
        return false;
    }
    waker.wake();
    true
}

/// 连接前 / 重连等待期间检查停止指令：手动关闭或前端通道断开都返回 `true`。
fn ws_should_stop(commands: &Receiver<WsCommand>) -> bool {
    loop {
        match commands.try_recv() {
            Ok(WsCommand::Close) | Err(TryRecvError::Disconnected) => return true,
            // 重连期间没有可用连接，待发文本直接丢弃，避免把旧消息发给新连接
            Ok(WsCommand::Send(_)) => continue,
            Err(TryRecvError::Empty) => return false,
        }
    }
}

/// 重连退避 1 秒，期间每 50ms 检查一次关闭指令或前端释放，保证手动断开立即生效。
fn ws_wait_reconnect(commands: &Receiver<WsCommand>) -> bool {
    let deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        if ws_should_stop(commands) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return ws_should_stop(commands);
        }
        std::thread::sleep(deadline.saturating_duration_since(now).min(Duration::from_millis(50)));
    }
}

/// 后台线程：连接、收发与（可选）自动重连。
///
/// 手动关闭（`WsCommand::Close`）或界面释放（事件通道 / 指令通道断开）后线程立即退出，
/// 即使勾选了自动重连也不会再发起新连接。
fn ws_worker(
    url: String,
    auto_reconnect: bool,
    commands: Receiver<WsCommand>,
    events: Sender<WsEvent>,
    waker: Waker,
) {
    loop {
        if ws_should_stop(&commands) {
            return;
        }
        let connection = tungstenite::connect(url.as_str());
        let mut socket = match connection {
            Ok((mut socket, _response)) => {
                if !ws_emit(&events, &waker, WsEvent::Connected) {
                    let _ = socket.close(None);
                    return;
                }
                socket
            }
            Err(error) => {
                if !ws_emit(&events, &waker, WsEvent::Error(format!("连接失败：{error}"))) {
                    return;
                }
                if !auto_reconnect || ws_wait_reconnect(&commands) {
                    return;
                }
                continue;
            }
        };
        set_read_timeout(socket.get_mut());

        let mut should_close = false;
        let mut manual_close = false;
        while !should_close {
            loop {
                match commands.try_recv() {
                    Ok(WsCommand::Send(text)) => {
                        if let Err(error) = socket.send(Message::text(text.clone())) {
                            let _ = ws_emit(
                                &events,
                                &waker,
                                WsEvent::Error(format!("发送失败：{error}")),
                            );
                            should_close = true;
                            break;
                        }
                        if !ws_emit(&events, &waker, WsEvent::Sent(text)) {
                            let _ = socket.close(None);
                            return;
                        }
                    }
                    Ok(WsCommand::Close) => {
                        manual_close = true;
                        let _ = socket.close(None);
                        should_close = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        // 前端状态已释放，主动关闭并退出，不再自动重连
                        manual_close = true;
                        let _ = socket.close(None);
                        should_close = true;
                        break;
                    }
                }
            }
            if should_close {
                break;
            }
            match socket.read() {
                Ok(Message::Text(text)) => {
                    if !ws_emit(&events, &waker, WsEvent::Received(text)) {
                        let _ = socket.close(None);
                        return;
                    }
                }
                Ok(Message::Binary(bytes)) => {
                    let message = format!(
                        "[二进制消息 {} 字节] {}",
                        bytes.len(),
                        String::from_utf8_lossy(&bytes)
                    );
                    if !ws_emit(&events, &waker, WsEvent::Received(message)) {
                        let _ = socket.close(None);
                        return;
                    }
                }
                Ok(Message::Close(_)) => {
                    if !ws_emit(&events, &waker, WsEvent::System("对端关闭连接".to_string())) {
                        return;
                    }
                    should_close = true;
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    // 读超时只是为了让上面那轮指令检查能跑起来
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    should_close = true;
                }
                Err(error) => {
                    if !ws_emit(
                        &events,
                        &waker,
                        WsEvent::Error(format!("接收失败：{error}")),
                    ) {
                        return;
                    }
                    should_close = true;
                }
            }
            waker.wake();
        }
        if !ws_emit(&events, &waker, WsEvent::Closed) {
            return;
        }
        // 手动断开或界面已释放：不再重连
        if manual_close || !auto_reconnect {
            return;
        }
        if !ws_emit(
            &events,
            &waker,
            WsEvent::System("连接已断开，1 秒后自动重连".to_string()),
        ) {
            return;
        }
        if ws_wait_reconnect(&commands) {
            return;
        }
    }
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "qrcode" => ui_qrcode(ui, state),
        "img-base64" => ui_img_base64(ui, state),
        "websocket" => ui_websocket(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "qrcode" => state.qrcode.snapshot(),
        "img-base64" => state.img_base64.snapshot(),
        "websocket" => state.websocket.snapshot(),
        _ => Snapshot::default(),
    }
}

fn ui_qrcode(ui: &mut Ui<'_>, state: &mut State) {
    let qr = &mut state.qrcode;
    ui_kit::page(ui, "二维码生成", |ui| {
        ui_kit::input_block(ui, "内容", &mut qr.text, "输入要编码到二维码的文本或网址", 3);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut qr.level,
                &[(0usize, "L 7%"), (1, "M 15%"), (2, "Q 25%"), (3, "H 30%")],
            );
            ui.text("尺寸").text_sm().muted();
            ui.text_input(&mut qr.size).w(72).placeholder("256");
            ui.text("边距").text_sm().muted();
            ui.text_input(&mut qr.margin).w(56).placeholder("4");
            ui.text("前景").text_sm().muted();
            ui.text_input(&mut qr.dark).w(88).placeholder("#000000");
            ui.text("背景").text_sm().muted();
            ui.text_input(&mut qr.light).w(88).placeholder("#ffffff");
            if ui.button("生成").primary().clicked() {
                let level = ["L", "M", "Q", "H"][qr.level.min(3)];
                let size = qr.size.trim().parse::<u32>().unwrap_or(256).clamp(64, 4096);
                let margin = qr.margin.trim().parse::<u32>().unwrap_or(4).min(64);
                match generate_qr_code(&qr.text, size, margin, level, &qr.dark, &qr.light) {
                    Ok(result) => {
                        let (numeric, alphanumeric, byte) = result.capacity;
                        qr.extra = format!(
                            "模块数：{}，实际像素：{}，输入 {} 字节\n容错等级 {level} 参考容量：数字 {numeric} / 字母数字 {alphanumeric} / 字节 {byte}",
                            result.module_count, result.actual_size, result.byte_length
                        );
                        qr.output = result.svg;
                        qr.png = result.png;
                        qr.bitmap = Bitmap::from_rgba(
                            result.actual_size,
                            result.actual_size,
                            result.rgba,
                        );
                        qr.error = None;
                    }
                    Err(error) => {
                        qr.output.clear();
                        qr.extra.clear();
                        qr.png.clear();
                        qr.bitmap = None;
                        qr.error = Some(error);
                    }
                }
            }
            ui_kit::copy_button(ui, "复制 SVG", &qr.output.clone());
            if !qr.png.is_empty() && ui.button("复制图片").small().clicked()
                && let Some(image) = ClipboardImage::from_png(qr.png.clone())
            {
                ui.copy_image(image);
            }
            if !qr.png.is_empty() && ui.button("导出 PNG").small().clicked() {
                ui.show_file_dialog(
                    "qr-save",
                    FileDialog::save_file()
                        .filter("PNG 图片", &["png"])
                        .file_name("qrcode.png"),
                );
            }
            if let Some(paths) = ui.file_dialog_result("qr-save").map(|paths| paths.to_vec())
                && let Some(path) = paths.first()
                && let Err(error) = std::fs::write(path, &qr.png)
            {
                qr.error = Some(format!("写入文件失败：{error}"));
            }
        });
        if let Some(bitmap) = &qr.bitmap {
            ui.image(bitmap).alt("二维码预览").size(256, 256);
        }
        ui_kit::status(ui, qr.error.as_deref(), &qr.extra);
        ui.collapsible("SVG 文本").children(|ui| {
            ui_kit::output_block(ui, "SVG", &mut qr.output, 6);
        });
    });
}

fn ui_img_base64(ui: &mut Ui<'_>, state: &mut State) {
    let img = &mut state.img_base64;
    ui_kit::page(ui, "图片 Base64", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut img.mode,
                &[(0usize, "Base64/Data URI 解析"), (1, "选择图片文件")],
            );
            ui.checkbox(&mut img.plain_base64, "只输出纯 Base64");
            if img.mode == 1 && ui.button("选择图片文件…").primary().clicked() {
                ui.show_file_dialog(
                    "img-open",
                    FileDialog::open_file().filter(
                        "图片",
                        &["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "svg"],
                    ),
                );
            }
            if let Some(paths) = ui.file_dialog_result("img-open").map(|paths| paths.to_vec())
                && let Some(path) = paths.first()
            {
                match std::fs::read(path) {
                    Ok(bytes) => {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("image");
                        match image_mime_from_filename(name) {
                            None => {
                                img.bitmap = None;
                                img.decoded = None;
                                img.error = Some(
                                    "不支持的图片格式，请选择 PNG/JPG/GIF/WebP/SVG/BMP/ICO"
                                        .to_string(),
                                );
                            }
                            Some(_) if bytes.len() > MAX_PREVIEW_FILE_BYTES => {
                                img.bitmap = None;
                                img.decoded = None;
                                img.error = Some(format!(
                                    "图片过大（{}），最大支持 5MB",
                                    format_image_file_size(bytes.len())
                                ));
                            }
                            Some(mime) => {
                                let base64 = base64_encode(&bytes);
                                img.input = format!("data:{mime};base64,{base64}");
                                img.output = if img.plain_base64 {
                                    base64
                                } else {
                                    img.input.clone()
                                };
                                let (bitmap, error) = match decode_bitmap(mime, &bytes) {
                                    Ok(bitmap) => (Some(bitmap), None),
                                    Err(message) => (None, Some(message)),
                                };
                                let size_note = bitmap
                                    .as_ref()
                                    .map(|item| {
                                        format!("，尺寸：{}×{}", item.size().0, item.size().1)
                                    })
                                    .unwrap_or_default();
                                img.extra = format!(
                                    "文件：{name}，MIME：{mime}，大小：{}{size_note}",
                                    format_image_file_size(bytes.len())
                                );
                                img.bitmap = bitmap;
                                img.decoded = Some((mime.to_string(), bytes));
                                img.error = error;
                            }
                        }
                    }
                    Err(error) => {
                        img.bitmap = None;
                        img.decoded = None;
                        img.error = Some(format!("读取文件失败：{error}"));
                    }
                }
            }
            if img.mode == 0 && ui.button("解析").primary().clicked() {
                match ensure_image_data_uri(&img.input) {
                    Ok((data_uri, mime_type, base64)) => match base64_decode(&base64) {
                        Ok(bytes) => {
                            let estimated = get_original_image_size_from_base64(&base64);
                            let summary = format!(
                                "MIME：{mime_type}，Base64 估算大小：{}，实际字节：{}，读取到 {} 字节",
                                format_image_file_size(estimated),
                                format_image_file_size(bytes.len()),
                                bytes.len()
                            );
                            img.output = if img.plain_base64 { base64.clone() } else { data_uri };
                            let extension = image_extension_from_mime(&mime_type);
                            let (bitmap, error) = match decode_bitmap(&mime_type, &bytes) {
                                Ok(bitmap) => (Some(bitmap), None),
                                Err(message) => (None, Some(message)),
                            };
                            let size_note = bitmap
                                .as_ref()
                                .map(|item| format!("，尺寸：{}×{}", item.size().0, item.size().1))
                                .unwrap_or_default();
                            img.extra = format!(
                                "{summary}\n扩展名：{extension}，Data URI 长度：{}{size_note}",
                                img.output.len()
                            );
                            img.bitmap = bitmap;
                            img.decoded = Some((mime_type, bytes));
                            img.error = error;
                        }
                        Err(message) => {
                            img.output.clear();
                            img.bitmap = None;
                            img.decoded = None;
                            img.error = Some(message);
                        }
                    },
                    Err(error) => {
                        img.output.clear();
                        img.bitmap = None;
                        img.decoded = None;
                        img.error = Some(error);
                    }
                }
            }
            ui_kit::copy_button(ui, "复制结果", &img.output.clone());
            if img.decoded.is_some() && ui.button("导出图片文件").small().clicked() {
                let extension = img
                    .decoded
                    .as_ref()
                    .map(|(mime, _)| image_extension_from_mime(mime))
                    .unwrap_or("png");
                ui.show_file_dialog(
                    "img-save",
                    FileDialog::save_file()
                        .filter("图片", &["png", "jpg", "gif", "webp", "bmp", "ico", "svg"])
                        .file_name(format!("image.{extension}")),
                );
            }
            if let Some(paths) = ui.file_dialog_result("img-save").map(|paths| paths.to_vec())
                && let Some(path) = paths.first()
                && let Some((_, bytes)) = &img.decoded
                && let Err(error) = std::fs::write(path, bytes)
            {
                img.error = Some(format!("写入文件失败：{error}"));
            }
        });
        ui_kit::input_block(
            ui,
            "图片 Data URI 或 Base64",
            &mut img.input,
            "data:image/png;base64,iVBORw0KGgo...",
            5,
        );
        if let Some(bitmap) = &img.bitmap {
            ui.image(bitmap).alt("图片预览").size(240, 240);
        }
        ui_kit::output_block(ui, "结果", &mut img.output, 5);
        ui_kit::status(ui, img.error.as_deref(), &img.extra);
    });
}

fn ws_push(ws: &mut WsState, kind: &'static str, content: String) {
    ws.records.push(WsRecord {
        kind,
        timestamp: ws_timestamp(),
        content,
    });
    // 只保留最近 200 条历史，避免长时间连接把内存撑大
    if ws.records.len() > 200 {
        let overflow = ws.records.len() - 200;
        ws.records.drain(..overflow);
    }
    let text = ws
        .records
        .iter()
        .map(|record| {
            let content = if ws.auto_format && record.kind == "received" {
                try_format_websocket_json(&record.content)
            } else {
                record.content.clone()
            };
            format!("[{}] {}: {}", record.timestamp, record.kind, content)
        })
        .collect::<Vec<_>>()
        .join("\n");
    ws.output = text;
}

fn poll_ws_events(ui: &mut Ui<'_>, ws: &mut WsState) {
    let mut events = Vec::new();
    if let Some(receiver) = ws.events.as_ref() {
        loop {
            match receiver.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // 后台线程正常退出前会先发 Closed；这里只回收句柄，不覆盖正常断开状态
                    ws.connected = false;
                    ws.connecting = false;
                    ws.events = None;
                    ws.command = None;
                    break;
                }
            }
        }
    }
    for event in events {
        match event {
            WsEvent::Connected => {
                ws.connected = true;
                ws.connecting = false;
                ws.error = None;
                ws_push(ws, "system", "已连接".to_string());
            }
            WsEvent::Sent(text) => ws_push(ws, "sent", text),
            WsEvent::Received(text) => ws_push(ws, "received", text),
            WsEvent::System(text) => ws_push(ws, "system", text),
            WsEvent::Error(message) => {
                ws.error = Some(message.clone());
                ws_push(ws, "system", message);
            }
            WsEvent::Closed => {
                ws.connected = false;
                ws.connecting = false;
                ws.command = None;
                ws.events = None;
                ws_push(ws, "system", "连接已关闭".to_string());
            }
        }
    }
    if ws.connecting || ws.connected {
        ui.request_repaint_after(Duration::from_millis(100));
    }
}

fn ui_websocket(ui: &mut Ui<'_>, state: &mut State) {
    let ws = &mut state.websocket;
    ui_kit::page(ui, "WebSocket 测试", |ui| {
        poll_ws_events(ui, ws);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("地址").text_sm().muted();
            ui.text_input(&mut ws.url)
                .w_fill()
                .placeholder("wss://echo.websocket.events");
            ui.checkbox(&mut ws.auto_format, "JSON 美化");
            ui.checkbox(&mut ws.auto_reconnect, "自动重连");
            if !ws.connected && ui.button("连接").primary().clicked() {
                if !is_valid_websocket_url(&ws.url) {
                    ws.error = Some("WebSocket 地址必须以 ws:// 或 wss:// 开头".to_string());
                } else {
                    let (command_tx, command_rx) = mpsc::channel();
                    let (event_tx, event_rx) = mpsc::channel();
                    ws.command = Some(command_tx);
                    ws.events = Some(event_rx);
                    ws.connecting = true;
                    ws.error = None;
                    let url = ws.url.trim().to_string();
                    let auto_reconnect = ws.auto_reconnect;
                    let waker = ui.waker();
                    std::thread::spawn(move || {
                        ws_worker(url, auto_reconnect, command_rx, event_tx, waker);
                    });
                }
            }
            if (ws.connected || ws.connecting) && ui.button("断开").outline().clicked() {
                if let Some(sender) = &ws.command {
                    let _ = sender.send(WsCommand::Close);
                }
                ws.connecting = false;
            }
            if ws.connected {
                ui.badge("已连接").success();
            } else if ws.connecting {
                ui.spinner();
                ui.badge("连接中");
            } else {
                ui.badge("未连接");
            }
            if ui.button("清空记录").small().clicked() {
                ws.records.clear();
                ws.output.clear();
            }
            ui_kit::copy_button(ui, "复制记录", &ws.output.clone());
        });
        ui_kit::input_block(ui, "发送内容", &mut ws.send_text, "输入要发送的文本或 JSON", 3);
        if ui.button("发送").primary().clicked() {
            if !ws.connected {
                ws.error = Some("尚未连接，无法发送".to_string());
            } else if let Some(sender) = &ws.command {
                if sender.send(WsCommand::Send(ws.send_text.clone())).is_ok() {
                    ws.error = None;
                } else {
                    ws.error = Some("连接已失效，请重新连接".to_string());
                }
            }
        }
        ui_kit::output_block(ui, "收发记录", &mut ws.output, 10);
        ui_kit::status(ui, ws.error.as_deref(), &ws.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_generates_matrix_svg_and_png() {
        let result = generate_qr_code("hello", 256, 4, "M", "#000000", "#ffffff").unwrap();
        assert!(result.module_count >= 21);
        assert!(result.svg.starts_with("<svg"));
        assert!(result.svg.contains("fill=\"#000000\""));
        assert!(result.svg.contains("fill=\"#ffffff\""));
        assert!(result.png.starts_with(&[0x89, b'P', b'N', b'G']));
        let expected = result.actual_size as usize * result.actual_size as usize * 4;
        assert_eq!(result.rgba.len(), expected);
        assert_eq!(result.capacity, (5596, 3391, 2331));
        assert!(generate_qr_code("   ", 256, 4, "M", "#000000", "#ffffff").is_err());
    }

    #[test]
    fn qr_png_decodes_with_bitmap() {
        let result = generate_qr_code("https://example.com", 200, 4, "L", "#112233", "#ffffff").unwrap();
        let bitmap = Bitmap::from_png(&result.png).unwrap();
        assert_eq!(bitmap.size(), (result.actual_size, result.actual_size));
    }

    #[test]
    fn data_uri_roundtrip_and_validation() {
        let (data_uri, mime, base64) = ensure_image_data_uri("iVBORw0KGgo=").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(base64, "iVBORw0KGgo=");
        assert!(data_uri.starts_with("data:image/png;base64,"));
        let (_, mime2, _) = ensure_image_data_uri(&data_uri).unwrap();
        assert_eq!(mime2, "image/png");
        assert!(ensure_image_data_uri("data:text/plain;base64,aGk=").is_err());
        assert!(ensure_image_data_uri("***").is_err());
    }

    #[test]
    fn image_helpers_match_reference() {
        assert_eq!(infer_image_mime_type_from_base64("/9j/abc"), "image/jpeg");
        assert_eq!(infer_image_mime_type_from_base64("R0lGabc"), "image/gif");
        assert_eq!(get_original_image_size_from_base64("aGVsbG8="), 5);
        assert!(is_valid_base64_string("aGVsbG8="));
        assert!(is_valid_base64_string("aGVsbG8"));
        assert!(!is_valid_base64_string("aGVsb"));
        assert!(!is_valid_base64_string("***"));
        assert_eq!(format_image_file_size(2048), "2.00 KB");
        assert_eq!(image_extension_from_mime("image/jpeg"), "jpg");
        assert_eq!(normalize_base64_text("aGVs bG8"), "aGVsbG8=");
    }

    #[test]
    fn websocket_url_and_json_preview() {
        assert!(is_valid_websocket_url("wss://echo.websocket.events"));
        assert!(is_valid_websocket_url("ws://127.0.0.1:9001"));
        assert!(!is_valid_websocket_url("http://example.com"));
        assert!(!is_valid_websocket_url("not a url"));
        assert_eq!(try_format_websocket_json("{\"a\":1}"), "{\n  \"a\": 1\n}");
        assert_eq!(try_format_websocket_json("plain"), "plain");
    }

    fn pixel_at(bitmap: &Bitmap, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * bitmap.size().0 + x) * 4) as usize;
        let rgba = bitmap.rgba();
        [rgba[offset], rgba[offset + 1], rgba[offset + 2], rgba[offset + 3]]
    }

    /// 构造 2×2、24 位未压缩 BMP：左上红、右上绿、左下蓝、右下白（文件行序自底向上）。
    fn sample_bmp() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"BM");
        bytes.extend_from_slice(&70u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&54u32.to_le_bytes());
        bytes.extend_from_slice(&40u32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&2i32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&24u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        // 底行：蓝、白；顶行：红、绿；每行 6 字节像素 + 2 字节对齐
        bytes.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        bytes.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bytes
    }

    /// 构造 2×2、24 位 DIB 的 ICO：左上角用 AND 掩码标记透明。
    fn sample_dib_ico() -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&4i32.to_le_bytes()); // ICO 高度为实际高度的两倍
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&24u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&16u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        dib.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]); // 底行：蓝、白
        dib.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]); // 顶行：红、绿
        dib.extend_from_slice(&[0, 0, 0, 0]); // 底行 AND 掩码
        dib.extend_from_slice(&[0x80, 0, 0, 0]); // 顶行 AND 掩码：左像素透明
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&[2, 2, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&24u16.to_le_bytes());
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&dib);
        ico
    }

    /// 构造 PNG 内嵌的 1×1 红色 ICO。
    fn sample_png_ico() -> Vec<u8> {
        let png = cpui_render::png::encode(1, 1, &[255, 0, 0, 255]);
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&[1, 1, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png);
        ico
    }

    /// 用 gif 编码器生成 2×1 两色 GIF，验证首帧按逻辑画布合成。
    fn sample_gif() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder =
                gif::Encoder::new(&mut bytes, 2, 1, &[255, 0, 0, 0, 255, 0]).unwrap();
            let frame = gif::Frame::from_indexed_pixels(2, 1, vec![0u8, 1], None);
            encoder.write_frame(&frame).unwrap();
        }
        bytes
    }

    /// 1×1 无损红色 WebP（与 cpui `Bitmap::from_webp` 文档示例一致）。
    const RED_WEBP: &[u8] = &[
        0x52, 0x49, 0x46, 0x46, 0x1c, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50,
        0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x00, 0x00, 0x00, 0x00, 0x07, 0x10, 0xfd,
        0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    #[test]
    fn preview_decoders_cover_gif_webp_bmp_ico_svg() {
        let gif_bitmap = decode_bitmap("image/gif", &sample_gif()).unwrap();
        assert_eq!(gif_bitmap.size(), (2, 1));
        assert_eq!(pixel_at(&gif_bitmap, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel_at(&gif_bitmap, 1, 0), [0, 255, 0, 255]);

        let webp_bitmap = decode_bitmap("image/webp", RED_WEBP).unwrap();
        assert_eq!(webp_bitmap.size(), (1, 1));
        assert_eq!(pixel_at(&webp_bitmap, 0, 0), [255, 0, 0, 255]);

        let bmp_bitmap = decode_bitmap("image/bmp", &sample_bmp()).unwrap();
        assert_eq!(bmp_bitmap.size(), (2, 2));
        assert_eq!(pixel_at(&bmp_bitmap, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel_at(&bmp_bitmap, 1, 0), [0, 255, 0, 255]);
        assert_eq!(pixel_at(&bmp_bitmap, 0, 1), [0, 0, 255, 255]);
        assert_eq!(pixel_at(&bmp_bitmap, 1, 1), [255, 255, 255, 255]);

        let ico_bitmap = decode_bitmap("image/x-icon", &sample_dib_ico()).unwrap();
        assert_eq!(ico_bitmap.size(), (2, 2));
        assert_eq!(pixel_at(&ico_bitmap, 0, 0), [255, 0, 0, 0]);
        assert_eq!(pixel_at(&ico_bitmap, 1, 0), [0, 255, 0, 255]);
        let png_ico = decode_bitmap("image/x-icon", &sample_png_ico()).unwrap();
        assert_eq!(png_ico.size(), (1, 1));
        assert_eq!(pixel_at(&png_ico, 0, 0), [255, 0, 0, 255]);

        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#ff0000"/></svg>"##;
        let svg_bitmap = decode_bitmap("image/svg+xml", svg).unwrap();
        assert_eq!(svg_bitmap.size(), (2, 2));
        assert_eq!(pixel_at(&svg_bitmap, 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn preview_rejects_oversized_dimensions_before_decode() {
        // 9000×1 BMP：只有文件头，尺寸校验发生在像素读取之前
        let mut oversized_bmp = sample_bmp();
        oversized_bmp[18..22].copy_from_slice(&9000i32.to_le_bytes());
        oversized_bmp[22..26].copy_from_slice(&1i32.to_le_bytes());
        let error = decode_bitmap("image/bmp", &oversized_bmp).unwrap_err();
        assert!(error.contains("超出预览上限"), "error: {error}");

        let oversized_svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="9000" height="1"></svg>"#;
        let error = decode_bitmap("image/svg+xml", oversized_svg).unwrap_err();
        assert!(error.contains("超出预览上限"), "error: {error}");

        // GIF 逻辑屏幕超限时在解码前被拦截
        let mut oversized_gif = b"GIF89a".to_vec();
        oversized_gif.extend_from_slice(&9000u16.to_le_bytes());
        oversized_gif.extend_from_slice(&1u16.to_le_bytes());
        oversized_gif.extend_from_slice(&[0; 8]);
        let error = decode_bitmap("image/gif", &oversized_gif).unwrap_err();
        assert!(error.contains("超出预览上限"), "error: {error}");

        assert!(check_preview_dimensions(8192, 8192).is_err());
        assert!(check_preview_dimensions(4000, 4000).is_ok());
        assert!(check_preview_dimensions(0, 1).is_err());

        // SVGZ 压缩包直接拒绝，避免解压炸弹
        let svgz = [0x1f, 0x8b, 0x08, 0x00];
        assert!(decode_bitmap("image/svg+xml", &svgz).is_err());
    }

    #[test]
    fn preview_svg_blocks_external_resources() {
        let options = svg_options();
        for href in [
            "https://example.com/a.png",
            "file:///etc/hosts",
            "/etc/hosts",
            "../secret.png",
        ] {
            assert!(
                (options.image_href_resolver.resolve_string)(href, &options).is_none(),
                "外部引用应被拒绝：{href}"
            );
        }
        // 带外部 image 引用的 SVG 仍能渲染其余矢量内容，且不报错、不读取文件
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="2" height="2"><image xlink:href="file:///etc/hosts" width="2" height="2"/><rect width="2" height="2" fill="#00ff00"/></svg>"##;
        let bitmap = decode_bitmap("image/svg+xml", svg).unwrap();
        assert_eq!(pixel_at(&bitmap, 0, 0), [0, 255, 0, 255]);
    }

    /// 启动本地回环回显服务器；接收一条连接后关闭监听，避免重连误挂起。
    fn start_echo_server() -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(listener);
            let mut socket = tungstenite::accept(stream).unwrap();
            loop {
                match socket.read() {
                    Ok(Message::Text(text)) => {
                        let _ = socket.send(Message::text(format!("echo:{text}")));
                    }
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        (url, server)
    }

    #[test]
    fn websocket_loopback_echo_send_receive_and_close() {
        let (url, server) = start_echo_server();
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ws_worker(url, false, command_rx, event_tx, Waker::new(|| {}));
            let _ = done_tx.send(());
        });
        assert!(matches!(
            event_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            WsEvent::Connected
        ));
        command_tx
            .send(WsCommand::Send("hello".to_string()))
            .unwrap();
        let mut sent = false;
        let mut received = None;
        for _ in 0..10 {
            match event_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                WsEvent::Sent(text) => {
                    assert_eq!(text, "hello");
                    sent = true;
                }
                WsEvent::Received(text) => {
                    received = Some(text);
                    break;
                }
                _ => {}
            }
        }
        assert!(sent, "应收到已发送事件");
        assert_eq!(received.as_deref(), Some("echo:hello"));
        command_tx.send(WsCommand::Close).unwrap();
        assert!(matches!(
            event_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            WsEvent::Closed
        ));
        assert!(
            done_rx.recv_timeout(Duration::from_secs(3)).is_ok(),
            "手动关闭后后台线程应退出"
        );
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn websocket_manual_close_stops_auto_reconnect() {
        let (url, server) = start_echo_server();
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ws_worker(url, true, command_rx, event_tx, Waker::new(|| {}));
            let _ = done_tx.send(());
        });
        assert!(matches!(
            event_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            WsEvent::Connected
        ));
        command_tx.send(WsCommand::Close).unwrap();
        loop {
            match event_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                WsEvent::Closed => break,
                _ => continue,
            }
        }
        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "开启自动重连时手动关闭也不应继续重连"
        );
        worker.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn websocket_frontend_dropped_stops_auto_reconnect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (release_tx, release_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(listener);
            let socket = tungstenite::accept(stream).unwrap();
            let _ = release_rx.recv();
            drop(socket);
        });
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ws_worker(url, true, command_rx, event_tx, Waker::new(|| {}));
            let _ = done_tx.send(());
        });
        assert!(matches!(
            event_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            WsEvent::Connected
        ));
        // 模拟界面状态被释放：丢掉事件接收端，但对端随后断开
        drop(event_rx);
        release_tx.send(()).unwrap();
        assert!(
            done_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "前端事件通道丢失后应停止自动重连并退出"
        );
        worker.join().unwrap();
        server.join().unwrap();
        drop(command_tx);
    }
}
