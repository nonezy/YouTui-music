use super::{App, BG, Control, r, spectrum};
use ratatui::{Frame, layout::Rect, style::Color, text::Span};

pub(super) fn draw(f: &mut Frame, area: Rect, occluded: Option<Rect>, app: &App) {
    if area.is_empty() || app.spectrum.iter().all(|&level| level == 0) {
        return;
    }
    let height = area.height.div_ceil(2).min(16);
    let plot = r(area.x, area.bottom() - height, area.width, height);

    // Transparent Kitty icons and button padding can occupy otherwise empty cells.
    let width = usize::from(plot.width);
    let mut occupied = vec![false; width * usize::from(height)];
    for rect in app
        .hits
        .iter()
        .filter(|(control, _, _)| *control != Control::List)
        .map(|(_, rect, _)| *rect)
        .chain(app.art_placements.iter().map(|image| image.area))
        .chain(occluded)
    {
        let rect = plot.intersection(rect);
        if rect.is_empty() {
            continue;
        }
        for y in rect.y..rect.bottom() {
            let offset = usize::from(y - plot.y) * width + usize::from(rect.x - plot.x);
            occupied[offset..offset + usize::from(rect.width)].fill(true);
        }
    }

    let buffer = f.buffer_mut();
    // Paragraphs style their entire rectangle and list hit targets span whole
    // rows. Reserve the actual glyphs (including wide tails) and their spacing.
    for y in plot.y..plot.bottom() {
        let row = usize::from(y - plot.y) * width;
        for x in buffer.area.x..plot.right() {
            let symbol = buffer[(x, y)].symbol();
            if symbol == " " {
                continue;
            }
            let left = x.saturating_sub(1).max(plot.x);
            let right = (usize::from(x) + Span::raw(symbol).width() + 1)
                .min(usize::from(plot.right())) as u16;
            if left < right {
                occupied[row + usize::from(left - plot.x)..row + usize::from(right - plot.x)]
                    .fill(true);
            }
        }
    }
    spectrum::bar_rows(plot, &app.spectrum, |strip, block, tone| {
        let color = match tone {
            spectrum::BarTone::Idle => return,
            spectrum::BarTone::Base => Color::Rgb(54, 41, 77),
            spectrum::BarTone::Body => Color::Rgb(77, 58, 105),
            spectrum::BarTone::Peak => Color::Rgb(72, 103, 120),
        };
        let row = usize::from(strip.y - plot.y) * width;
        for x in strip.x..strip.right() {
            let cell = &mut buffer[(x, strip.y)];
            if !occupied[row + usize::from(x - plot.x)]
                && cell.bg == BG
                && cell.symbol() == " "
                && !cell.skip
            {
                cell.set_symbol(block).set_fg(color);
            }
        }
    });
}
