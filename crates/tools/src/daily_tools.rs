//! 日常工具：四则计算器与倒计时。宿主持有同一份状态，切换工具时计时继续。

use std::time::{Duration, Instant};

use cpui::Ui;

use crate::ui_kit::{self, Snapshot, TextState};

#[derive(Default)]
pub struct State {
    calculator: TextState,
    timer: Timer,
}

/// 每帧只渲染当前工具；未知键由宿主处理。
pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "calculator" => ui_calculator(ui, &mut state.calculator),
        "timer" => ui_timer(ui, &mut state.timer),
        _ => {}
    }
}

/// 倒计时按读取时刻取值，不依赖工具页最后一次重绘的时间。
pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "calculator" => state.calculator.snapshot(),
        "timer" => state.timer.snapshot(Instant::now()),
        _ => Snapshot::default(),
    }
}

// ===================== 计算器 =====================

fn calculate(input: &str) -> Result<f64, &'static str> {
    let mut parser = Parser(input.trim());
    if parser.0.is_empty() {
        return Err("请输入表达式");
    }
    let value = parser.expression(0)?;
    if !parser.0.is_empty() {
        return Err("存在多余字符或缺少运算符");
    }
    Ok(value)
}

/// 只在符号之间跳过空白，避免把 `1 2` 拼成 `12`。
struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn take(&mut self, symbol: char) -> bool {
        self.0 = self.0.trim_start();
        if let Some(rest) = self.0.strip_prefix(symbol) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn expression(&mut self, depth: usize) -> Result<f64, &'static str> {
        let mut value = self.term(depth)?;
        loop {
            if self.take('+') {
                value += self.term(depth)?;
            } else if self.take('-') {
                value -= self.term(depth)?;
            } else {
                return Ok(value);
            }
            if !value.is_finite() {
                return Err("计算结果超出范围");
            }
        }
    }

    fn term(&mut self, depth: usize) -> Result<f64, &'static str> {
        let mut value = self.factor(depth)?;
        loop {
            if self.take('*') {
                value *= self.factor(depth)?;
            } else if self.take('/') {
                let divisor = self.factor(depth)?;
                if divisor == 0.0 {
                    return Err("除数不能为零");
                }
                value /= divisor;
            } else {
                return Ok(value);
            }
            if !value.is_finite() {
                return Err("计算结果超出范围");
            }
        }
    }

    fn factor(&mut self, depth: usize) -> Result<f64, &'static str> {
        let negative = self.take('-');
        if !negative {
            self.take('+');
        }
        let value = if self.take('(') {
            // 仅括号产生递归，限制粘贴深层嵌套表达式时的栈占用。
            if depth >= 128 {
                return Err("括号嵌套不能超过 128 层");
            }
            let inner = self.expression(depth + 1)?;
            if !self.take(')') {
                return Err("缺少右括号");
            }
            inner
        } else {
            let rest = self
                .0
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            let number = &self.0[..self.0.len() - rest.len()];
            self.0 = rest;
            let value = number
                .parse::<f64>()
                .map_err(|_| "请输入有效数字或括号表达式")?;
            if !value.is_finite() {
                return Err("数字超出范围");
            }
            value
        };
        Ok(if negative { -value } else { value })
    }
}

fn ui_calculator(ui: &mut Ui<'_>, st: &mut TextState) {
    ui_kit::page(ui, "计算器", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("计算").primary().clicked() {
                match calculate(&st.input) {
                    Ok(value) => st.done(value.to_string(), ""),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output);
        });
        let previous = st.input.clone();
        ui_kit::input_line(ui, "表达式", &mut st.input, "(1.5 + 2) * 4 / 7");
        if st.input != previous {
            st.done("", "");
        }
        ui_kit::output_block(ui, "计算结果", &mut st.output, 1);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

// ===================== 倒计时 =====================

#[derive(Default)]
struct Timer {
    seconds: String,
    phase: Phase,
    error: Option<&'static str>,
}

#[derive(Default, Clone, Copy)]
enum Phase {
    #[default]
    Ready,
    Running(Instant),
    Paused(Duration),
    Finished,
}

impl Timer {
    fn duration(&self) -> Option<Duration> {
        let seconds = self.seconds.trim().parse::<u32>().ok()?;
        (seconds > 0).then(|| Duration::from_secs(seconds.into()))
    }

    /// 按单调时钟的截止时间结算，跳帧或离开页面不会延长倒计时。
    fn phase_at(&self, now: Instant) -> Phase {
        match self.phase {
            Phase::Running(end) if end <= now => Phase::Finished,
            phase => phase,
        }
    }

    fn toggle(&mut self, now: Instant) {
        let duration = match self.phase_at(now) {
            Phase::Running(end) => {
                self.phase = Phase::Paused(end - now);
                return;
            }
            Phase::Paused(left) => left,
            Phase::Ready | Phase::Finished => {
                let Some(duration) = self.duration() else {
                    self.error = Some("请输入大于零的整数秒数（最多 4294967295 秒）");
                    return;
                };
                duration
            }
        };
        self.error = None;
        self.phase = Phase::Running(now + duration);
    }

    fn reset(&mut self) {
        self.phase = Phase::Ready;
        self.error = None;
    }

    fn snapshot(&self, now: Instant) -> Snapshot {
        let (remaining, status) = match self.phase_at(now) {
            Phase::Ready => (self.duration().unwrap_or_default(), "未开始"),
            Phase::Running(end) => (end - now, "计时中"),
            Phase::Paused(left) => (left, "已暂停"),
            Phase::Finished => (Duration::ZERO, "倒计时结束"),
        };
        // 只对显示值向上取整；暂停时保留不足一秒的余量。
        let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0);
        Snapshot {
            input: format!("设定秒数：{}", self.seconds),
            output: format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ),
            extra: self.error.unwrap_or(status).to_string(),
        }
    }
}

fn ui_timer(ui: &mut Ui<'_>, timer: &mut Timer) {
    let now = Instant::now();
    ui_kit::page(ui, "倒计时", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            let label = match timer.phase_at(now) {
                Phase::Running(_) => "暂停",
                Phase::Paused(_) => "继续",
                Phase::Ready | Phase::Finished => "开始",
            };
            if ui.button(label).primary().clicked() {
                timer.toggle(now);
            }
            if ui.button("重置").outline().clicked() {
                timer.reset();
            }
        });
        // 运行和暂停时锁定原始秒数，重置后可编辑并从该时长重新开始。
        if matches!(timer.phase_at(now), Phase::Ready) {
            let previous = timer.seconds.clone();
            ui_kit::input_line(ui, "时长（秒）", &mut timer.seconds, "例如 60");
            if timer.seconds != previous {
                timer.error = None;
            }
        } else {
            ui_kit::output_block(ui, "时长（秒）", &mut timer.seconds, 1);
        }
        let mut view = timer.snapshot(now);
        ui_kit::output_block(ui, "剩余时间（时:分:秒）", &mut view.output, 1);
        ui_kit::status(ui, timer.error, &view.extra);
        if let Phase::Running(end) = timer.phase_at(now) {
            // 只在下一次显示秒数变化时请求重绘，不占用线程轮询。
            let nanos = (end - now).subsec_nanos();
            let delay = if nanos == 0 {
                Duration::from_secs(1)
            } else {
                Duration::from_nanos(nanos.into())
            };
            ui.request_repaint_after(delay);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator_precedence_and_left_associativity() {
        assert_eq!(calculate("2 + 3 * 4 - 8 / 2"), Ok(10.0));
        assert_eq!(calculate("20 / 5 / 2"), Ok(2.0));
        assert_eq!(calculate("9 - 3 - 2"), Ok(4.0));
    }

    #[test]
    fn calculator_signed_decimals_parentheses_and_whitespace() {
        assert_eq!(calculate(" \t-(1.5 + (.5 * 3))\n / -2 "), Ok(1.5));
        assert_eq!(calculate("+4 * (2 - 3.25)"), Ok(-5.0));
    }

    #[test]
    fn calculator_rejects_invalid_or_incomplete_input() {
        for input in [
            "", " ", "1 2", "2(3)", "()", "(1", "1)", "2+", "1..2", ".", "1e3", "1+字", "2^3",
            "4%2", "1+2!",
        ] {
            assert!(calculate(input).is_err(), "{input:?}");
        }
        assert!(calculate(&"9".repeat(400)).is_err());
        assert!(calculate(&format!("{}1{}", "(".repeat(129), ")".repeat(129))).is_err());
    }

    #[test]
    fn calculator_rejects_zero_divisors() {
        for input in ["1/0", "0 / -0.0", "3 / (2 - 2)"] {
            assert_eq!(calculate(input), Err("除数不能为零"));
        }
    }

    #[test]
    fn timer_preserves_fraction_on_pause_and_expires_without_frames() {
        let mut timer = Timer {
            seconds: "2".into(),
            ..Timer::default()
        };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        timer.toggle(start);
        timer.toggle(at(1250));
        assert_eq!(timer.snapshot(at(9000)).extra, "已暂停");
        assert_eq!(timer.snapshot(at(9000)).output, "00:00:01");
        timer.toggle(at(9000));
        assert_eq!(timer.snapshot(at(9749)).extra, "计时中");
        assert_eq!(timer.snapshot(at(9750)).output, "00:00:00");
        assert_eq!(timer.snapshot(at(12000)).extra, "倒计时结束");
        timer.toggle(at(12000));
        assert_eq!(timer.snapshot(at(12000)).output, "00:00:02");
        timer.reset();
        assert_eq!(timer.snapshot(at(15000)).extra, "未开始");
        assert_eq!(timer.snapshot(at(15000)).output, "00:00:02");
    }

    #[test]
    fn timer_rejects_invalid_seconds_and_recovers() {
        let mut timer = Timer::default();
        let now = Instant::now();
        for input in ["", "0", "-1", "1.5", "4294967296"] {
            timer.seconds = input.into();
            timer.toggle(now);
            assert!(timer.error.is_some());
            assert!(matches!(timer.phase, Phase::Ready));
        }
        timer.seconds = " 3661 ".into();
        timer.toggle(now);
        assert!(timer.error.is_none());
        assert_eq!(timer.snapshot(now).output, "01:01:01");
    }
}
