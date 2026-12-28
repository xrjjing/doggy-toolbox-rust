//! 参照 ArcMD 的十个本地时间锚点，天色缓变，文字和面板只在明暗交界处切换。
use chrono::{Local, Timelike};
use cpui::{Appearance, Color, Theme, Ui};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) struct Sky {
    pub name: &'static str,
    pub background: [Color; 3],
    pub dark: bool,
    ink: Color,
}

// 上空、天际、地平线、强调色。天空使用浅色纸面可读的明度，深夜保持中性黑灰。
const NIGHT: [u32; 4] = [0x101010, 0x171717, 0x242326, 0xbab2ff];
const STAGES: [(u16, &str, [u32; 4]); 11] = [
    (260, "夜色", NIGHT),
    (312, "破晓", [0x302a43, 0x553947, 0x784b46, 0xffada8]),
    (364, "日出", [0x473952, 0x724754, 0x99634c, 0xffbc90]),
    (450, "晨光", [0xc1ddf6, 0xf9e1cd, 0xffedca, 0x895321]),
    (555, "晴早", [0xafdcfa, 0xd1eafa, 0xf4fbff, 0x11609a]),
    (720, "正午", [0x9cd1fa, 0xc4e6ff, 0xe6f6ff, 0x0057a1]),
    (920, "午后", [0xb3daf7, 0xe3edf0, 0xffedcd, 0x1c6099]),
    (1060, "暮金", [0xe0ced5, 0xffdab0, 0xffedcb, 0x91440f]),
    (1115, "日落", [0x523e61, 0x89475d, 0xb2704d, 0xffb68c]),
    (1150, "黄昏", [0x2d263c, 0x55354e, 0x7d455c, 0xffacbc]),
    (1205, "夜色", NIGHT),
];

impl Sky {
    fn at(minute: u16) -> Self {
        let minute = if (260..1205).contains(&minute) { minute } else { 260 };
        let i = STAGES.partition_point(|s| s.0 < minute).max(1);
        let (start, from, a) = STAGES[i - 1];
        let (end, to, b) = STAGES[i];
        let f = f32::from(minute - start) / f32::from(end - start);
        let u = f * f * (3. - 2. * f);
        let is_day = |m| (450..=1060).contains(&m);
        let dark = !is_day(if f < 0.5 { start } else { end });
        let mut background = std::array::from_fn(|j| Color::hex(a[j]).mix(Color::hex(b[j]), u));
        // 明暗交界不让天空和文字同时落在中灰区。
        for c in &mut background {
            *c = if dark { c.mix(Color::hex(0x101010), 0.38) } else { c.mix(Color::hex(0xffffff), 0.34) };
        }
        let ink = if is_day(start) != is_day(end) { Color::hex(if f < 0.5 { a[3] } else { b[3] }) }
            else { Color::hex(a[3]).mix(Color::hex(b[3]), u) };
        Self { name: if f < 0.5 { from } else { to }, background, dark, ink }
    }

    pub fn now() -> Self {
        Self::at((Local::now().num_seconds_from_midnight() / 60) as u16)
    }

    pub fn appearance(self) -> Appearance {
        if self.dark { Appearance::Dark } else { Appearance::Light }
    }

    pub fn tint(self, ui: &mut Ui<'_>, mut theme: Theme) -> Theme {
        // 睡眠唤醒和时区切换都重新读本地时间，不累计定时器误差。
        let now = Local::now();
        ui.request_repaint_after(Duration::from_secs(60 - u64::from(now.second())));
        theme.background = self.background[0];
        theme.muted = theme.muted.mix(self.background[1], 0.22);
        theme.with_accent(self.ink)
    }
}

#[test]
fn day_cycle_crosses_midnight_without_changing_the_scene() {
    assert_eq!(Sky::at(1439).background, Sky::at(0).background);
    assert_eq!(Sky::at(0).background, Sky::at(260).background);
    assert_ne!(Sky::at(600).background, Sky::at(601).background);
    assert_eq!(Sky::at(720).name, "正午");
    for m in 0..1440 {
        let sky = Sky::at(m);
        assert_eq!(sky.dark, !(407..1088).contains(&m));
        let theme = if sky.dark { Theme::dark() } else { Theme::light() };
        assert_eq!(Theme { background: sky.background[0], ..theme }.is_dark(), sky.dark, "{m}");
    }
}
