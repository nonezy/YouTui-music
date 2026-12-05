use super::{ACC, EDGE, PLAYBACK, r};
use crate::spectrum::BARS;
use ratatui::{Frame, layout::Rect, style::Color};

const BAR_BASE: Color = Color::Rgb(115, 86, 165);
const BLOCKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

#[derive(Clone, Copy)]
pub(super) enum BarTone {
    Idle,
    Base,
    Body,
    Peak,
}

// Both views use identical frequency bins, one-cell gutters and eighth-cell heights.
pub(super) fn bar_rows(
    plot: Rect,
    levels: &[u8; BARS],
    mut paint: impl FnMut(Rect, &'static str, BarTone),
) {
    if plot.is_empty() {
        return;
    }
    let columns = usize::from(plot.width);
    let bars = (columns / 2).min(levels.len());
    let range = u32::from(plot.height) * 8;
    for band in 0..bars {
        let start = band * levels.len() / bars;
        let end = (band + 1) * levels.len() / bars;
        let level = *levels[start..end].iter().max().unwrap_or(&0);
        let height = (range * u32::from(level.min(100)) / 100).max(1);
        let rows = height.div_ceil(8) as u16;
        let left = (band * columns / bars) as u16;
        let right = ((band + 1) * columns / bars) as u16 - 1;

        for row in 0..rows {
            let part = (height - u32::from(row) * 8).min(8);
            let tone = if level == 0 {
                BarTone::Idle
            } else if row == rows - 1 && level >= 60 {
                BarTone::Peak
            } else if row < plot.height / 3 && row < rows - 1 {
                BarTone::Base
            } else {
                BarTone::Body
            };
            let strip = r(plot.x + left, plot.bottom() - row - 1, right - left, 1);
            paint(strip, BLOCKS[(part - 1) as usize], tone);
        }
    }
}

pub(super) fn draw(f: &mut Frame, plot: Rect, levels: &[u8; BARS]) {
    let buffer = f.buffer_mut();
    bar_rows(plot, levels, |strip, block, tone| {
        let color = match tone {
            BarTone::Idle => EDGE,
            BarTone::Base => BAR_BASE,
            BarTone::Body => ACC,
            BarTone::Peak => PLAYBACK,
        };
        for x in strip.x..strip.right() {
            buffer[(x, strip.y)].set_symbol(block).set_fg(color);
        }
    });
}
