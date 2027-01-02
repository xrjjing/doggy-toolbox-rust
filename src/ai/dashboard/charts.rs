//! 用量页的 CPUI 画布图表：按智能体堆叠趋势、占比环图、近 12 月热力与 24 小时分布。
//! 所有悬停提示都画在画布内部，避免依赖无高度上限的裁剪容器。
use super::model::{
    Breakdown, DonutDim, HEAT_WEEKS, Heatmap, Trend, compact, count, dim_label, money, percent,
};
use chrono::Datelike;
use cpui::{Color, Font, LineCap, Painter, Path, Rect, Sizing, StrokeStyle, Theme, Ui};
use std::f32::consts::{FRAC_PI_2, TAU};

const CATEGORY_RGB: [u32; 6] = [0x4fa88a, 0xd9a441, 0x9b7fd4, 0xd97a7a, 0x4a9bd1, 0x8aa35a];
const OTHER_RGB: u32 = 0x8b929c;

/// 堆叠顺序与 Token 构成共用：净输入、缓存读取、缓存写入、输出。
pub(super) fn token_colors(theme: &Theme) -> [Color; 4] {
    [
        theme.accent,
        Color::hex(CATEGORY_RGB[0]),
        Color::hex(CATEGORY_RGB[1]),
        Color::hex(CATEGORY_RGB[2]),
    ]
}

/// 堆叠柱与图例共用的智能体分色：第 0 个用主题强调色，其余循环使用分类色。
pub(super) fn agent_color(theme: &Theme, index: usize) -> Color {
    if index == 0 {
        theme.accent
    } else {
        Color::hex(CATEGORY_RGB[(index - 1) % CATEGORY_RGB.len()])
    }
}

/// 图例与环图必须使用同一套颜色，避免视觉对不上。
pub(super) fn slice_color(theme: &Theme, dim: DonutDim, index: usize, label: &str) -> Color {
    if dim == DonutDim::Token {
        return match label {
            "净输入" => token_colors(theme)[0],
            "缓存读取" => token_colors(theme)[1],
            "缓存写入" => token_colors(theme)[2],
            "输出" => token_colors(theme)[3],
            _ => theme.accent,
        };
    }
    if label == "其他" {
        Color::hex(OTHER_RGB)
    } else {
        agent_color(theme, index)
    }
}

fn tooltip(p: &mut Painter<'_>, at: (f32, f32), lines: &[String]) {
    let (w, h) = p.size();
    let (bg, fg) = {
        let t = p.theme();
        (t.tooltip, t.tooltip_foreground)
    };
    let font = Font::ui(11.);
    let lh = 15.;
    let text_w = lines.iter().map(|line| p.measure(font, line)).fold(0f32, f32::max);
    let box_w = text_w + 14.;
    let box_h = lines.len() as f32 * lh + 10.;
    let x = at.0.clamp(4., (w - box_w - 4.).max(4.));
    let y = at.1.clamp(4., (h - box_h - 4.).max(4.));
    p.rounded(Rect::new(x, y, box_w, box_h), 6., bg);
    for (i, line) in lines.iter().enumerate() {
        p.text(font, (x + 7., y + 5. + i as f32 * lh), line, fg);
    }
}

fn local_pointer(p: &Painter<'_>, pointer: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let rect = p.response().rect();
    pointer.map(|(x, y)| (x - rect.x, y - rect.y))
}

/// 堆叠柱状图：每个时间桶按智能体分色堆叠；虚线为每桶平均总 Token。
pub(super) fn trend(ui: &mut Ui<'_>, data: &Trend) {
    let pointer = ui.pointer();
    let average = compact(data.average.round() as u64);
    let label = format!(
        "Token 趋势图：{} 个时间桶，按{}汇总、按智能体堆叠，平均每{} {} Token",
        data.buckets.len(),
        data.granularity.unit(),
        data.granularity.unit(),
        average
    );
    ui.canvas(Sizing::FILL, 224.)
        .track_pointer()
        .aria_label("Token 趋势")
        .aria_description(label)
        .paint(|p| {
            let (w, h) = p.size();
            if w < 60. || h < 60. {
                return;
            }
            if data.buckets.is_empty() || data.agents.is_empty() {
                let font = Font::ui(11.);
                let hint = "当前范围内没有 Token 趋势数据";
                let hint_w = p.measure(font, hint);
                p.text(font, ((w - hint_w) / 2., h / 2. - 6.), hint, p.theme().muted_foreground);
                return;
            }
            let (muted, muted_fg, border) = {
                let t = p.theme();
                (t.muted, t.muted_foreground, t.border)
            };
            let colors: Vec<Color> = {
                let t = p.theme();
                (0..data.agents.len()).map(|i| agent_color(t, i)).collect()
            };
            let n = data.buckets.len();
            let max_total = data.buckets.iter().map(|b| b.total()).max().unwrap_or(0).max(1);
            let font = Font::ui(10.);
            let left = (p.measure(font, &compact(max_total)) + 12.).max(34.);
            let top = 10.;
            let bottom = h - 22.;
            let right = w - 10.;
            let plot_w = right - left;
            let plot_h = bottom - top;
            if plot_w < 20. || plot_h < 20. {
                return;
            }
            for frac in [0f32, 0.5, 1.] {
                let y = bottom - frac * plot_h;
                p.line((left, y), (right, y), 1., border.alpha(0.35));
                let value = (max_total as f64 * frac as f64) as u64;
                let text = compact(value);
                let tw = p.measure(font, &text);
                p.text(font, (left - tw - 6., y - 6.), text, muted_fg);
            }
            let slot = plot_w / n as f32;
            let bar_w = (slot * if n <= 8 { 0.34 } else { 0.62 }).clamp(2., 26.);
            let local = local_pointer(p, pointer);
            let hovered = local.and_then(|(x, y)| {
                if !p.response().hovered() || x < left || x > right || y < top || y > bottom + 18. {
                    return None;
                }
                Some((((x - left) / slot).floor() as isize).clamp(0, n as isize - 1) as usize)
            });
            if let Some(i) = hovered {
                p.rect(Rect::new(left + i as f32 * slot, top, slot, plot_h), muted.alpha(0.22));
            }
            for (i, bucket) in data.buckets.iter().enumerate() {
                let x = left + i as f32 * slot + (slot - bar_w) / 2.;
                let mut y = bottom;
                let top_idx = (0..bucket.values.len()).rev().find(|&k| bucket.values[k] > 0);
                for (k, value) in bucket.values.iter().enumerate() {
                    if *value == 0 {
                        continue;
                    }
                    let raw = (*value as f64 / max_total as f64) as f32 * plot_h;
                    let seg = raw.max(1.).min((y - top).max(0.));
                    if seg <= 0. {
                        continue;
                    }
                    let rect = Rect::new(x, y - seg, bar_w, seg);
                    if Some(k) == top_idx {
                        p.rounded(rect, [2., 2., 0., 0.], colors[k]);
                    } else {
                        p.rect(rect, colors[k]);
                    }
                    y -= seg;
                }
            }
            if data.average > 0. {
                let ratio = (data.average / max_total as f64).clamp(0., 1.) as f32;
                let y = bottom - ratio * plot_h;
                let dashes = [5., 4.];
                let mut path = Path::new();
                path.move_to(left, y).line_to(right, y);
                p.stroke_path(
                    &path,
                    StrokeStyle::new(1.2).cap(LineCap::Butt).dash(&dashes, 0.),
                    muted_fg.alpha(0.85),
                );
            }
            let max_labels = ((plot_w / 46.).floor() as usize).max(1);
            let step = n.div_ceil(max_labels).max(1);
            let mut i = 0;
            while i < n {
                let text = &data.buckets[i].label;
                let tw = p.measure(font, text);
                let x = (left + i as f32 * slot + (slot - tw) / 2.).clamp(0., (w - tw).max(0.));
                p.text(font, (x, bottom + 6.), text, muted_fg);
                i += step;
            }
            if let Some(i) = hovered {
                let bucket = &data.buckets[i];
                let mut lines = vec![bucket.tip.clone()];
                let mut shown = 0;
                let mut rest = 0u64;
                let mut rest_count = 0usize;
                for (k, name) in data.agents.iter().enumerate() {
                    let value = bucket.values.get(k).copied().unwrap_or(0);
                    if value == 0 {
                        continue;
                    }
                    if shown < 6 {
                        lines.push(format!("{name} {}", count(value)));
                        shown += 1;
                    } else {
                        rest = rest.saturating_add(value);
                        rest_count += 1;
                    }
                }
                if rest > 0 {
                    lines.push(format!("其余 {rest_count} 个智能体 {}", count(rest)));
                }
                lines.push(format!("合计 {}", count(bucket.total())));
                let (px, py) = local.unwrap_or((left + i as f32 * slot, top));
                let at = if px > w * 0.62 { (px - 170., py + 14.) } else { (px + 14., py + 14.) };
                tooltip(p, at, &lines);
            }
        });
}

/// 占比环形图。扇区顺序和 `Breakdown::items` 一致，图例复用 `slice_color`。
pub(super) fn donut(ui: &mut Ui<'_>, dim: DonutDim, data: &Breakdown) {
    let pointer = ui.pointer();
    let aria = format!(
        "{}占比环形图，共 {} Token，{} 项",
        dim_label(dim),
        count(data.total),
        data.items.len()
    );
    ui.canvas(148., 148.)
        .track_pointer()
        .aria_label(format!("{}占比", dim_label(dim)))
        .aria_description(aria)
        .paint(|p| {
            let (w, h) = p.size();
            if w < 30. || h < 30. {
                return;
            }
            let (track, text, muted_fg) = {
                let t = p.theme();
                (t.muted, t.foreground, t.muted_foreground)
            };
            let center = (w / 2., h / 2.);
            let (radius, width) = (46., 17.);
            let mut ring = Path::new();
            ring.arc(center, radius, 0., TAU);
            p.stroke_path(&ring, StrokeStyle::new(width).cap(LineCap::Butt), track);
            let local = local_pointer(p, pointer);
            let hovered = if data.total > 0 && p.response().hovered() {
                local.and_then(|(x, y)| {
                    let (dx, dy) = (x - center.0, y - center.1);
                    let dist = (dx * dx + dy * dy).sqrt();
                    if dist < radius - width / 2. - 2. || dist > radius + width / 2. + 2. {
                        return None;
                    }
                    let angle = (dy.atan2(dx) + FRAC_PI_2).rem_euclid(TAU);
                    let mut acc = 0f32;
                    for (i, item) in data.items.iter().enumerate() {
                        acc += item.value as f32 / data.total as f32 * TAU;
                        if angle <= acc {
                            return Some(i);
                        }
                    }
                    Some(data.items.len().saturating_sub(1))
                })
            } else {
                None
            };
            if data.total > 0 {
                let gap = if data.items.len() > 1 { 0.028 } else { 0. };
                let mut start = -FRAC_PI_2;
                for (i, item) in data.items.iter().enumerate() {
                    let sweep = item.value as f32 / data.total as f32 * TAU;
                    let from = start + gap / 2.;
                    let to = (start + sweep - gap / 2.).max(from);
                    if to > from {
                        let color = slice_color(p.theme(), dim, i, &item.label);
                        let mut path = Path::new();
                        path.arc(center, radius, from, to);
                        p.stroke_path(&path, StrokeStyle::new(width).cap(LineCap::Butt), color);
                    }
                    start += sweep;
                }
                if let Some(i) = hovered {
                    let mut cursor = -FRAC_PI_2;
                    for (k, item) in data.items.iter().enumerate() {
                        let sweep = item.value as f32 / data.total as f32 * TAU;
                        if k == i {
                            let from = cursor + 0.02;
                            let to = (cursor + sweep - 0.02).max(from);
                            if to > from {
                                let color = slice_color(p.theme(), dim, k, &item.label);
                                let mut path = Path::new();
                                path.arc(center, radius + 1.5, from, to);
                                p.stroke_path(
                                    &path,
                                    StrokeStyle::new(width + 1.5).cap(LineCap::Butt),
                                    color,
                                );
                            }
                            break;
                        }
                        cursor += sweep;
                    }
                }
            }
            let center_text = compact(data.total);
            let font = Font::ui(17.);
            let cw = p.measure(font, &center_text);
            p.text(font, (center.0 - cw / 2., center.1 - 14.), center_text, text);
            let sub = if dim == DonutDim::Token { "总 Token" } else { dim_label(dim) };
            let sub_font = Font::ui(10.);
            let sw = p.measure(sub_font, sub);
            p.text(sub_font, (center.0 - sw / 2., center.1 + 6.), sub, muted_fg);
            if let Some(i) = hovered
                && let Some(item) = data.items.get(i)
            {
                let lines = vec![
                    item.label.clone(),
                    format!("{} Token · {}", count(item.value), percent(data.share(item.value))),
                ];
                let (px, py) = local.unwrap_or(center);
                tooltip(p, (px + 14., py + 14.), &lines);
            }
        });
}

/// 计算热力图月份标签的周下标；起始周若只是残月（不是 1 号），先跳过该月，
/// 避免它的标签压住下个月（跨年时会漏掉 1 月）的标签。
fn month_label_weeks(data: &Heatmap) -> Vec<(usize, u32)> {
    let first = data.cell_date(0);
    let mut last_month = if first.day() == 1 { 0 } else { first.month() };
    let mut labels = Vec::new();
    for week in 0..HEAT_WEEKS {
        let date = data.cell_date(week * 7);
        if date > data.today {
            break;
        }
        if date.month() != last_month {
            last_month = date.month();
            labels.push((week, date.month()));
        }
    }
    labels
}

fn heat_color(accent: Color, empty: Color, level: u8) -> Color {
    match level {
        0 => empty,
        1 => accent.alpha(0.22),
        2 => accent.alpha(0.45),
        3 => accent.alpha(0.72),
        _ => accent,
    }
}

/// 近 12 个月（53 周）每日 Token 热力图；格子按周优先排列，末行显示色阶图例。
pub(super) fn heatmap(ui: &mut Ui<'_>, data: &Heatmap) {
    let pointer = ui.pointer();
    let aria = format!(
        "近 12 个月每日 Token 热力图：活跃 {} 天，当前连续 {} 天，最长连续 {} 天",
        data.active_days, data.current_streak, data.longest_streak
    );
    ui.canvas(Sizing::FILL, 136.)
        .track_pointer()
        .aria_label("近 12 个月活跃热力图")
        .aria_description(aria)
        .paint(|p| {
            let (w, h) = p.size();
            if w < 80. || h < 60. {
                return;
            }
            let (accent, muted_fg, fg, empty) = {
                let t = p.theme();
                (t.accent, t.muted_foreground, t.foreground, t.border.alpha(0.35))
            };
            let gap = 2.5;
            let cell = ((w - 4. - gap * (HEAT_WEEKS as f32 - 1.)) / HEAT_WEEKS as f32).clamp(6., 11.);
            let grid_w = cell * HEAT_WEEKS as f32 + gap * (HEAT_WEEKS as f32 - 1.);
            let x0 = ((w - grid_w) / 2.).max(0.);
            let y0 = 16.;
            let grid_h = cell * 7. + gap * 6.;
            let font = Font::ui(10.);
            let month_w = p.measure(font, "12月");
            let mut last_label_end = f32::MIN;
            for (week, month) in month_label_weeks(data) {
                let text = format!("{month}月");
                let tw = p.measure(font, &text);
                let x = (x0 + week as f32 * (cell + gap)).min((w - month_w - 2.).max(0.));
                if x >= last_label_end + 2. {
                    p.text(font, (x, 2.), text, muted_fg);
                    last_label_end = x + tw;
                }
            }
            for idx in 0..data.cells.len() {
                let date = data.cell_date(idx);
                if date > data.today {
                    continue;
                }
                let (week, dow) = (idx / 7, idx % 7);
                let x = x0 + week as f32 * (cell + gap);
                let y = y0 + dow as f32 * (cell + gap);
                if x + cell > w {
                    continue;
                }
                p.rounded(
                    Rect::new(x, y, cell, cell),
                    2.,
                    heat_color(accent, empty, data.level(idx)),
                );
            }
            let local = local_pointer(p, pointer);
            let hovered = local.and_then(|(x, y)| {
                if !p.response().hovered() || x < x0 || y < y0 {
                    return None;
                }
                let week = ((x - x0) / (cell + gap)).floor() as isize;
                let dow = ((y - y0) / (cell + gap)).floor() as isize;
                if week < 0 || week >= HEAT_WEEKS as isize || dow < 0 || dow >= 7 {
                    return None;
                }
                let cx = x0 + week as f32 * (cell + gap);
                let cy = y0 + dow as f32 * (cell + gap);
                if x > cx + cell || y > cy + cell {
                    return None;
                }
                let idx = week as usize * 7 + dow as usize;
                (data.cell_date(idx) <= data.today).then_some(idx)
            });
            if let Some(idx) = hovered {
                let (week, dow) = (idx / 7, idx % 7);
                let x = x0 + week as f32 * (cell + gap);
                let y = y0 + dow as f32 * (cell + gap);
                let mut outline = Path::new();
                outline.rounded_rect(Rect::new(x - 0.5, y - 0.5, cell + 1., cell + 1.), 2.);
                p.stroke_path(&outline, StrokeStyle::new(1.5), fg);
            }
            let legend_y = y0 + grid_h + 8.;
            let mut lx = x0;
            p.text(font, (lx, legend_y), "少", muted_fg);
            lx += p.measure(font, "少") + 5.;
            for level in 0..=4u8 {
                p.rounded(
                    Rect::new(lx, legend_y + 1., 8., 8.),
                    2.,
                    heat_color(accent, empty, level),
                );
                lx += 11.;
            }
            p.text(font, (lx + 2., legend_y), "多", muted_fg);
            if let Some(idx) = hovered {
                let date = data.cell_date(idx);
                let cell = data.cells[idx];
                let mut lines = vec![date.format("%Y-%m-%d").to_string()];
                if cell.rows == 0 {
                    lines.push("无记录".into());
                } else {
                    lines.push(format!("{} Token · {} 条记录", count(cell.tokens), cell.rows));
                }
                if cell.rows > 0 {
                    // 缺失部分明确标注份数，不把未知费用/请求数当成 0。
                    if cell.cost_known == 0 {
                        lines.push("费用：该日记录未提供".into());
                    } else if cell.cost_known < cell.rows {
                        lines.push(format!(
                            "费用 {}（{} / {} 条有数据）",
                            money(cell.cost),
                            cell.cost_known,
                            cell.rows
                        ));
                    } else {
                        lines.push(format!("费用 {}", money(cell.cost)));
                    }
                    if cell.requests_known == 0 {
                        lines.push("请求数：该日记录未提供".into());
                    } else if cell.requests_known < cell.rows {
                        lines.push(format!(
                            "请求 {}（{} / {} 条有数据）",
                            count(cell.requests),
                            cell.requests_known,
                            cell.rows
                        ));
                    } else {
                        lines.push(format!("请求 {}", count(cell.requests)));
                    }
                }
                let (px, py) = local.unwrap_or((x0, y0));
                let at = if px > w * 0.6 { (px - 170., py + 14.) } else { (px + 14., py + 14.) };
                tooltip(p, at, &lines);
            }
        });
}

/// 24 小时分布柱图（按本地时间、当前筛选范围）：强调色标最忙小时，淡底色带罩住最忙连续 9 小时。
pub(super) fn hourly(ui: &mut Ui<'_>, hours: &[u64; 24]) {
    let pointer = ui.pointer();
    let total: u64 = hours.iter().copied().fold(0, u64::saturating_add);
    let peak = busiest_hour(hours);
    let span = busiest_span(hours);
    let mut label = format!("24 小时 Token 分布：共 {} Token", count(total));
    if let Some(peak) = peak {
        label.push_str(&format!("；最忙 {peak:02}:00–{peak:02}:59"));
    }
    if let Some(from) = span {
        let to = (from + HOURLY_SPAN) % 24;
        label.push_str(&format!("；最忙连续 {HOURLY_SPAN} 小时 {from:02}:00–{to:02}:00"));
    }
    ui.canvas(Sizing::FILL, 160.)
        .track_pointer()
        .aria_label("24 小时分布")
        .aria_description(label)
        .paint(|p| {
            let (w, h) = p.size();
            if w < 60. || h < 50. {
                return;
            }
            let (accent, muted, muted_fg, border) = {
                let t = p.theme();
                (t.accent, t.muted, t.muted_foreground, t.border)
            };
            let font = Font::ui(10.);
            let max = hours.iter().copied().max().unwrap_or(0);
            let top = 10.;
            let bottom = h - 22.;
            let left = (p.measure(font, &compact(max.max(1))) + 12.).max(34.);
            let right = w - 8.;
            let plot_w = right - left;
            let plot_h = bottom - top;
            if plot_w < 20. || plot_h < 20. {
                return;
            }
            let bar_w0 = plot_w / 24. * 0.62;
            for frac in [0f32, 0.5, 1.] {
                let y = bottom - frac * plot_h;
                p.line((left, y), (right, y), 1., border.alpha(0.35));
            }
            if max == 0 {
                let hint = "当前范围内没有小时分布数据";
                let hw = p.measure(font, hint);
                p.text(font, ((w - hw) / 2., (top + bottom) / 2. - 5.), hint, muted_fg);
                return;
            }
            let slot = plot_w / 24.;
            let bar_w = bar_w0.clamp(3., 16.);
            // 工作带跨午夜时拆成两段，避免绕回画到左侧之外。
            if let Some(from) = span {
                let band = accent.alpha(0.08);
                let end = from + HOURLY_SPAN;
                if end <= 24 {
                    p.rect(Rect::new(left + from as f32 * slot, top, HOURLY_SPAN as f32 * slot, plot_h), band);
                } else {
                    p.rect(Rect::new(left + from as f32 * slot, top, (24 - from) as f32 * slot, plot_h), band);
                    p.rect(Rect::new(left, top, (end - 24) as f32 * slot, plot_h), band);
                }
            }
            let local = local_pointer(p, pointer);
            let hovered = local.and_then(|(x, y)| {
                if !p.response().hovered() || x < left || x > right || y < top || y > bottom + 18. {
                    return None;
                }
                Some((((x - left) / slot).floor() as isize).clamp(0, 23) as usize)
            });
            if let Some(i) = hovered {
                p.rect(Rect::new(left + i as f32 * slot, top, slot, plot_h), muted.alpha(0.22));
            }
            for (hour, value) in hours.iter().enumerate() {
                if *value == 0 {
                    continue;
                }
                let seg = ((*value as f64 / max as f64) as f32 * plot_h).max(1.);
                let x = left + hour as f32 * slot + (slot - bar_w) / 2.;
                let color = if Some(hour) == peak {
                    accent
                } else if hovered == Some(hour) {
                    accent.alpha(0.72)
                } else {
                    accent.alpha(0.32)
                };
                p.rounded(Rect::new(x, bottom - seg, bar_w, seg), [2., 2., 0., 0.], color);
            }
            for hour in [0usize, 6, 12, 18] {
                let text = format!("{hour:02}");
                let tw = p.measure(font, &text);
                let x = (left + hour as f32 * slot + (slot - tw) / 2.).clamp(0., (w - tw).max(0.));
                p.text(font, (x, bottom + 6.), text, muted_fg);
            }
            if let Some(hour) = hovered {
                let lines = vec![
                    format!("{hour:02}:00–{hour:02}:59"),
                    format!("{} Token", count(hours[hour])),
                ];
                let (px, py) = local.unwrap_or((left, top));
                let at = if px > w * 0.62 { (px - 130., py + 14.) } else { (px + 14., py + 14.) };
                tooltip(p, at, &lines);
            }
        });
}

const HOURLY_SPAN: usize = 9;

/// Token 最高的小时；并列时取更早的小时，全 0 时返回 None。
fn busiest_hour(hours: &[u64; 24]) -> Option<usize> {
    let max = hours.iter().copied().max().unwrap_or(0);
    (max > 0).then(|| hours.iter().position(|&value| value == max).unwrap_or(0))
}

/// 最忙的连续 9 小时起点（可跨午夜）；总和并列时取更早的起点，全 0 时返回 None。
fn busiest_span(hours: &[u64; 24]) -> Option<usize> {
    if hours.iter().all(|&value| value == 0) {
        return None;
    }
    let mut best = (0usize, 0u64);
    for from in 0..24 {
        let sum = (0..HOURLY_SPAN).fold(0u64, |acc, k| acc.saturating_add(hours[(from + k) % 24]));
        if from == 0 || sum > best.1 {
            best = (from, sum);
        }
    }
    Some(best.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::dashboard::model::HeatCell;
    use chrono::NaiveDate;

    #[test]
    fn heatmap_skips_partial_first_month_without_dropping_january() {
        let data = Heatmap {
            start: NaiveDate::from_ymd_opt(2025, 12, 22).unwrap(),
            today: NaiveDate::from_ymd_opt(2026, 12, 27).unwrap(),
            cells: vec![HeatCell::default(); HEAT_WEEKS * 7],
            max: 0,
            active_days: 0,
            current_streak: 0,
            longest_streak: 0,
        };
        let labels: Vec<u32> = month_label_weeks(&data).into_iter().map(|(_, month)| month).collect();
        let expected: Vec<u32> = (1..=12).collect();
        assert_eq!(labels, expected);
    }

    #[test]
    fn busiest_hour_and_nine_hour_band_wrap_midnight() {
        let mut hours = [0u64; 24];
        // 21:00 起连跨午夜 9 小时各 10 Token（21..24 与 0..6），中午另有单小时峰值。
        for hour in [21, 22, 23, 0, 1, 2, 3, 4, 5] {
            hours[hour] = 10;
        }
        hours[12] = 50;
        assert_eq!(busiest_hour(&hours), Some(12));
        assert_eq!(busiest_span(&hours), Some(21));
        assert_eq!(hours.iter().copied().sum::<u64>(), 140);
        // 并列最忙小时与并列最忙工作带都取更早的起点。
        let mut ties = [0u64; 24];
        ties[2] = 7;
        ties[12] = 7;
        assert_eq!(busiest_hour(&ties), Some(2));
        assert_eq!(busiest_span(&ties), Some(0));
        // 全 0 时不高亮、不画带。
        assert_eq!(busiest_hour(&[0u64; 24]), None);
        assert_eq!(busiest_span(&[0u64; 24]), None);
    }
}
