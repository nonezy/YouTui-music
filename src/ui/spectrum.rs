use super::{ACC, EDGE, PLAYBACK, player_panel, r};
use crate::spectrum::BARS;
use ratatui::{Frame, layout::Rect, style::Color};

const BAR_BASE: Color = Color::Rgb(115, 86, 165);
const MAX_ROWS: u16 = 14;
const MIN_ROWS: u16 = 5;
const BLOCKS: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

pub(super) fn below(cover: Rect, bottom: u16) -> Option<Rect> {
    let top = cover.bottom().saturating_add(1);
    let height = bottom.saturating_sub(top).min(MAX_ROWS);
    (height >= MIN_ROWS).then(|| r(cover.x, top, cover.width, height))
}

pub(super) fn draw(f: &mut Frame, area: Rect, levels: &[u8; BARS]) {
    player_panel(f, area);
    let plot = r(area.x + 2, area.y + 1, area.width - 4, area.height - 2);
    let columns = usize::from(plot.width);
    let bars = (columns / 2).min(levels.len());
    let range = plot.height * 8;
    let buffer = f.buffer_mut();

    for band in 0..bars {
        let start = band * levels.len() / bars;
        let end = (band + 1) * levels.len() / bars;
        let level = *levels[start..end].iter().max().unwrap_or(&0);
        let height = (range * u16::from(level.min(100)) / 100).max(1);
        let rows = height.div_ceil(8);
        let left = band * columns / bars;
        let right = (band + 1) * columns / bars - 1;

        for row in 0..rows {
            let part = (height - row * 8).min(8);
            let color = if level == 0 {
                EDGE
            } else if row == rows - 1 && level >= 60 {
                PLAYBACK
            } else if row < plot.height / 3 && row < rows - 1 {
                BAR_BASE
            } else {
                ACC
            };
            let y = plot.bottom() - row - 1;
            for column in left..right {
                if let Some(cell) = buffer.cell_mut((plot.x + column as u16, y)) {
                    cell.set_symbol(BLOCKS[usize::from(part - 1)]).set_fg(color);
                }
            }
        }
    }
}
