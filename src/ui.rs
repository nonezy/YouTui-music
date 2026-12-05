use crate::{
    APP_NAME,
    app::*,
    graphics::{Image, Placement},
    icons::{Icon, IconTone},
    model::*,
    session::Session,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use std::borrow::Cow;

mod ambience;
mod placeholder;
mod spectrum;

const BG: Color = Color::Rgb(13, 11, 22);
const PANEL: Color = Color::Rgb(26, 21, 39);
const RAISED: Color = Color::Rgb(51, 38, 75);
const TEXT: Color = Color::Rgb(238, 234, 247);
const MUTED: Color = Color::Rgb(166, 161, 186);
const ACC: Color = Color::Rgb(189, 153, 255);
const EDGE: Color = Color::Rgb(65, 53, 83);
const PLAYBACK: Color = Color::Rgb(122, 213, 229);
const ICON_LABEL_INSET: u16 = 4;
const ICON_BUTTON_END: u16 = 1;

fn r(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect::new(x, y, width, height)
}

fn fill(f: &mut Frame, area: Rect, color: Color) {
    f.render_widget(
        Block::default().style(Style::default().bg(color)),
        area.intersection(f.area()),
    );
}

fn write(f: &mut Frame, area: Rect, text: &str, foreground: Color, background: Color) {
    f.render_widget(
        Paragraph::new(text).style(Style::default().fg(foreground).bg(background)),
        area.intersection(f.area()),
    );
}

fn title(f: &mut Frame, area: Rect, text: &str, color: Color, background: Color) {
    let area = area.intersection(f.area());
    f.render_widget(
        Paragraph::new(truncate_cells(text, area.width).as_ref()).style(
            Style::default()
                .fg(color)
                .bg(background)
                .add_modifier(Modifier::BOLD),
        ),
        area,
    );
}

fn text(f: &mut Frame, x: u16, y: u16, width: u16, label: &str, color: Color) {
    write(f, r(x, y, width, 1), label, color, BG);
}

fn truncate_cells(text: &str, width: u16) -> Cow<'_, str> {
    let width = usize::from(width);
    let line = Line::raw(text);
    if line.width() <= width {
        return Cow::Borrowed(text);
    }
    if width == 0 {
        return Cow::Borrowed("");
    }
    let mut result = String::new();
    let mut cells = 0;
    for grapheme in line.styled_graphemes(Style::default()) {
        cells += Span::raw(grapheme.symbol).width();
        if cells >= width {
            break;
        }
        result.push_str(grapheme.symbol);
    }
    result.push('…');
    Cow::Owned(result)
}

fn label_with_suffix(label: &str, suffix: &str, width: u16) -> String {
    let suffix_width = Line::raw(suffix).width() as u16;
    format!(
        "{}{suffix}",
        truncate_cells(label, width.saturating_sub(suffix_width))
    )
}

fn button(f: &mut Frame, a: &mut App, control: Control, area: Rect, label: &str, base: Color) {
    let area = area.intersection(f.area());
    if area.is_empty() {
        return;
    }
    let focused = a.button_focused(&control);
    let foreground = if focused { BG } else { TEXT };
    let background = if focused { ACC } else { base };
    let inset = u16::from(area.width >= 3);
    let inner = r(area.x + inset, area.y, area.width - inset * 2, 1);
    fill(f, area, background);
    write(
        f,
        inner,
        &truncate_cells(label.trim(), inner.width),
        foreground,
        background,
    );
    a.hits.push((control, area, None));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconState {
    Secondary,
    Selected,
    Disabled,
}

fn icon_button(
    f: &mut Frame,
    a: &mut App,
    control: Control,
    area: Rect,
    icon: Icon,
    label: &str,
    state: IconState,
) {
    icon_button_on(f, a, control, area, icon, label, (state, BG));
}

fn icon_button_on(
    f: &mut Frame,
    a: &mut App,
    control: Control,
    area: Rect,
    icon: Icon,
    label: &str,
    (state, base): (IconState, Color),
) {
    let area = area.intersection(f.area());
    if area.width < ICON_LABEL_INSET || area.is_empty() {
        return;
    }
    let enabled = state != IconState::Disabled;
    let focused = enabled && a.button_focused(&control);
    // At compact widths the reaction mark occupies its own trailing cell.
    // The pictogram stays centred in the same button before and after a vote.
    let compact = label.is_empty() || label == "✓";
    let icon_x = if compact { (area.width - 2) / 2 } else { 1 };
    let icon_area = r(area.x + icon_x, area.y, 2, 1);
    let background = if focused { ACC } else { base };
    let (foreground, tone) = match (focused, state) {
        (true, _) => (BG, IconTone::Focused),
        (_, IconState::Selected) => (ACC, IconTone::Selected),
        (_, IconState::Secondary | IconState::Disabled) => (MUTED, IconTone::Normal),
    };
    fill(f, area, background);

    if a.native_art {
        a.art_placements.push(Placement {
            image: Image::Icon { icon, tone },
            area: icon_area,
        });
    } else {
        let glyph = icon.symbol();
        let width = Line::raw(glyph).width() as u16;
        let area = if compact || width >= icon_area.width {
            icon_area
        } else {
            r(icon_area.right() - width, icon_area.y, width, 1)
        };
        write(f, area, glyph, foreground, background);
    }
    if !label.is_empty() {
        let label_area = if compact {
            r(area.right() - 1, area.y, 1, 1)
        } else {
            r(
                area.x + ICON_LABEL_INSET,
                area.y,
                area.width
                    .saturating_sub(ICON_LABEL_INSET + ICON_BUTTON_END),
                1,
            )
        };
        write(
            f,
            label_area,
            &truncate_cells(label, label_area.width),
            foreground,
            background,
        );
    }
    if enabled {
        a.hits.push((control, area, None));
    }
}

fn labelled_icon_width(label: &str) -> u16 {
    ICON_LABEL_INSET + Line::raw(label).width() as u16 + ICON_BUTTON_END
}

fn artist_button(f: &mut Frame, a: &mut App, area: Rect, artist: &str, color: Color) {
    let area = area.intersection(f.area());
    if area.width < 3 || area.is_empty() || artist.is_empty() {
        return;
    }
    let label = label_with_suffix(artist, " ›", area.width);
    let width = Line::raw(&label).width() as u16;
    let area = r(area.x, area.y, width, 1);
    let (foreground, background) = if a.button_focused(&Control::Artist) {
        (BG, ACC)
    } else {
        (MUTED, color)
    };
    write(f, area, &label, foreground, background);
    a.hits.push((Control::Artist, area, None));
}

fn line(f: &mut Frame, area: Rect, color: Color) {
    write(f, area, &"─".repeat(area.width.into()), color, BG);
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

fn card_cover(a: &App, area: Rect) -> Rect {
    let mut cover = a.cell_size.square(area);
    cover.y = area.y;
    cover
}

fn art(f: &mut Frame, a: &mut App, area: Rect, item: Option<&Item>) {
    cover_art(f, a, a.cell_size.square(area), item, false, false);
}

fn cover_art(
    f: &mut Frame,
    a: &mut App,
    area: Rect,
    item: Option<&Item>,
    pixelated: bool,
    fitted: bool,
) {
    let area = area.intersection(f.area());
    if area.is_empty() {
        return;
    }
    let url = item.map_or("", |item| item.cover.as_str());
    a.art(url);
    let cover = a.arts.get(url).map(|artwork| artwork.image(fitted));
    if cover.is_some() && a.native_art {
        // Kitty places these beneath non-default cell backgrounds, so an opaque
        // modal covers the relevant region without replacing the other images.
        fill(f, area, Color::Reset);
        a.art_placements.push(Placement {
            image: Image::Cover {
                url: url.into(),
                pixelated,
                fitted,
            },
            area,
        });
        return;
    }
    if cover.is_none() && fitted {
        placeholder::draw(f, area);
        return;
    }
    let seed = item.map_or(0, |item| {
        item.id.bytes().fold(0u32, |seed, byte| {
            seed.wrapping_mul(31).wrapping_add(byte.into())
        })
    });
    let side = Artwork::SIZE;
    let sample = |x: usize, y: usize| -> Color {
        if let Some(cover) = cover {
            let width = usize::from(area.width);
            let height = usize::from(area.height) * 2;
            let [red, green, blue] = if pixelated {
                cover.pixels[(y * side / height) * side + x * side / width]
            } else {
                let left = x * side / width;
                let right = ((x + 1) * side / width).max(left + 1).min(side);
                let top = y * side / height;
                let bottom = ((y + 1) * side / height).max(top + 1).min(side);
                let mut sum = [0u32; 3];
                for row in top..bottom {
                    for pixel in &cover.pixels[row * side + left..row * side + right] {
                        for (total, value) in sum.iter_mut().zip(pixel) {
                            *total += u32::from(*value);
                        }
                    }
                }
                let count = ((right - left) * (bottom - top)) as u32;
                sum.map(|total| (total / count) as u8)
            };
            Color::Rgb(red, green, blue)
        } else {
            let x = x as f64 / f64::from(area.width);
            let y = y as f64 / (f64::from(area.height) * 2.0);
            let wave = ((x * 6.5 + (y * 5.0).sin() + (seed % 17) as f64).sin() * 0.5 + 0.5)
                * (1.0 - (y - 0.5).abs());
            Color::Rgb(
                27 + (wave * 62.0) as u8,
                19 + (wave * 33.0) as u8,
                40 + (wave * 71.0) as u8,
            )
        }
    };
    for y in 0..area.height {
        for x in 0..area.width {
            let top = sample(x.into(), usize::from(y) * 2);
            let bottom = sample(x.into(), usize::from(y) * 2 + 1);
            if let Some(cell) = f.buffer_mut().cell_mut((area.x + x, area.y + y)) {
                cell.set_symbol("▀")
                    .set_style(Style::default().fg(top).bg(bottom));
            }
        }
    }
    if cover.is_none() && area.width >= 10 && area.height >= 3 {
        let label = if url.is_empty() {
            "♫"
        } else if a.fetching.contains(url) {
            "···"
        } else {
            "♫"
        };
        let width = label.chars().count() as u16;
        write(
            f,
            r(
                area.x + (area.width - width) / 2,
                area.y + area.height / 2,
                width,
                1,
            ),
            label,
            ACC,
            RAISED,
        );
    }
}

fn kind(item: &Item, language: Language) -> &'static str {
    match item.kind.as_str() {
        "song" => language.text("Трек", "Track"),
        "album" => language.text("Альбом", "Album"),
        "artist" => language.text("Артист", "Artist"),
        "playlist" | "local" => language.text("Плейлист", "Playlist"),
        _ => "",
    }
}

fn subtitle(item: &Item, language: Language) -> &str {
    if item.artist.is_empty() {
        kind(item, language)
    } else {
        &item.artist
    }
}

fn draw_layout(f: &mut Frame, a: &mut App) {
    draw_base(f, a);
    if a.reconcile_focus() {
        draw_base(f, a);
    }
}

fn draw_motion(f: &mut Frame, a: &App) {
    if let Some(area) = a.spectrum_area {
        if a.expanded {
            let silence = [0; crate::spectrum::BARS];
            let levels = if a.playing && !a.paused {
                &a.spectrum
            } else {
                &silence
            };
            spectrum::draw(f, area, levels);
        } else if a.motion_enabled() {
            let occluded = a.dialog.as_ref().map(|_| modal_bounds(f.area()));
            ambience::draw(f, area, occluded, a);
        }
    }
}

pub fn render(
    f: &mut Frame,
    a: &mut App,
    scene: &mut Option<ratatui::buffer::Buffer>,
    dirty: bool,
) {
    if !a.motion_enabled() {
        *scene = None;
        draw(f, a);
        return;
    }
    // Motion frames reuse the composed cover, queue, hit regions and Kitty placements.
    if !dirty
        && let Some(base) = scene
        && base.area == f.area()
    {
        f.buffer_mut().clone_from(base);
    } else {
        draw_layout(f, a);
        if a.dialog.is_some() && f.area().width >= 46 && f.area().height >= 15 {
            modal(f, a);
        }
        scene
            .get_or_insert_with(Default::default)
            .clone_from(f.buffer_mut());
    }
    draw_motion(f, a);
}

pub fn draw(f: &mut Frame, a: &mut App) {
    draw_layout(f, a);
    draw_motion(f, a);
    if a.dialog.is_some() && f.area().width >= 46 && f.area().height >= 15 {
        modal(f, a);
    }
}

fn draw_base(f: &mut Frame, a: &mut App) {
    let area = f.area();
    let (w, h) = (area.width, area.height);
    a.hits.clear();
    a.dialog_hits.clear();
    a.art_placements.clear();
    a.visible_art.clear();
    a.spectrum_area = None;
    fill(f, area, BG);
    if w < 46 || h < 15 {
        text(
            f,
            0,
            0,
            w,
            a.t("Увеличьте окно до 46×15", "Resize the window to 46×15"),
            ACC,
        );
        return;
    }

    let settings = r(2, 1, 4, 1);
    let wave_x = (w - 10) / 2;
    let name_width = Line::raw(APP_NAME).width() as u16;
    let name_x = (settings.right() + 1).min(wave_x - name_width);
    title(f, r(name_x, 1, name_width, 1), APP_NAME, TEXT, BG);
    icon_button(
        f,
        a,
        Control::Settings,
        settings,
        Icon::Settings,
        "",
        IconState::Secondary,
    );
    icon_button(
        f,
        a,
        Control::Wave,
        r(wave_x, 1, 10, 1),
        Icon::AudioLines,
        a.t("Волна", "Wave"),
        IconState::Secondary,
    );
    if !a.expanded {
        let search = a.t("Поиск", "Search");
        let search_width = labelled_icon_width(search);
        icon_button(
            f,
            a,
            Control::Search,
            r(w - 2 - search_width, 1, search_width, 1),
            Icon::Search,
            search,
            IconState::Secondary,
        );
    }
    line(f, r(2, 2, w - 4, 1), EDGE);
    if !a.expanded {
        let mut x = 2;
        let tabs = [
            a.t("Главная", "Home"),
            a.t("Поиск", "Search"),
            a.t("Медиатека", "Library"),
            a.t("Загрузки", "Downloads"),
        ];
        for (i, label) in tabs.into_iter().enumerate() {
            let label = format!(" {label} ");
            let width = Line::raw(&label).width() as u16;
            button(
                f,
                a,
                Control::Tab(i),
                r(x, 3, width, 1),
                &label,
                if a.tab == i { RAISED } else { BG },
            );
            if a.tab == i {
                line(f, r(x + 1, 4, width - 2, 1), ACC);
            }
            x += width + 1;
        }
    }

    let bottom = if a.expanded {
        h - 2
    } else {
        h - 1 - (h / 5).clamp(if h >= 20 { 5 } else { 4 }, 9)
    };
    let top = if a.expanded && h <= 17 {
        3
    } else if a.expanded {
        4
    } else {
        5
    };
    let gap = u16::from(!a.expanded || h > 17);
    let body = r(2, top, w - 4, bottom.saturating_sub(top + gap));
    if !a.expanded && a.cfg.menu_effects && !body.is_empty() {
        a.spectrum_area = Some(body);
    }
    if a.expanded {
        player_view(f, a, body);
    } else if !a.pages.is_empty() || a.tab == 3 {
        collection_view(f, a, body);
    } else {
        match a.tab {
            0 => home(f, a, body),
            1 => search(f, a, body),
            _ => library(f, a, body),
        }
    }

    footer(f, a, bottom);
    let update_message;
    let message = if !a.notice.is_empty() {
        &a.notice
    } else if let Some(tag) = a.available_update() {
        update_message = format!(
            "{} {tag} · {}",
            a.t("Доступна версия", "New version"),
            a.t("s Настройки", "s Settings")
        );
        &update_message
    } else if w < 58 {
        a.t(
            "? Помощь · Tab Фокус · q Выход",
            "? Help · Tab Focus · q Quit",
        )
    } else {
        a.t(
            "? Справка   Tab Фокус   g Обложки   q Выход",
            "? Help   Tab Focus   g Artwork   q Quit",
        )
    };
    text(f, 2, h - 1, w - 4, message, MUTED);
    a.hits.retain_mut(|(_, hit, _)| {
        *hit = hit.intersection(area);
        !hit.is_empty()
    });
}

fn row_background(a: &App, index: usize) -> Color {
    if index == a.index() {
        if a.focus == Control::List {
            RAISED
        } else {
            PANEL
        }
    } else {
        BG
    }
}

fn row_text(f: &mut Frame, a: &App, area: Rect, item: &Item, index: usize, background: Color) {
    let focused = index == a.index() && a.focus == Control::List;
    let playing = !a.expanded
        && a.playing
        && a.lib
            .current
            .as_ref()
            .is_some_and(|current| current.id == item.id && item.kind == "song");
    let marker = if focused {
        "› "
    } else if playing {
        "♪ "
    } else {
        ""
    };
    title(
        f,
        r(area.x, area.y, area.width, 1),
        &format!("{marker}{}", a.item_title(item)),
        if focused || playing { ACC } else { TEXT },
        background,
    );
    if area.height > 1 {
        write(
            f,
            r(area.x, area.y + 1, area.width, 1),
            subtitle(item, a.cfg.language),
            MUTED,
            background,
        );
    }
}

fn media_row(
    f: &mut Frame,
    a: &mut App,
    area: Rect,
    item: &Item,
    index: usize,
    detail: Option<&str>,
) {
    let background = row_background(a, index);
    fill(f, area, background);
    let thumb = 2 * area.height.min(2);
    if area.width >= thumb + 8 {
        art(
            f,
            a,
            r(area.x, area.y, thumb, area.height.min(2)),
            Some(item),
        );
    }
    let offset = (thumb + 2).min(area.width);
    let detail = detail.filter(|label| !label.is_empty());
    let meta_width = detail.map_or(0, |label| {
        (label.chars().count() as u16 + 2).min((area.width / 3).min(18))
    });
    row_text(
        f,
        a,
        r(
            area.x + offset,
            area.y,
            area.width.saturating_sub(offset + meta_width),
            area.height,
        ),
        item,
        index,
        background,
    );
    if let Some(detail) = detail {
        write(
            f,
            r(
                area.right() - meta_width + 1,
                area.y,
                meta_width.saturating_sub(1),
                1,
            ),
            detail,
            MUTED,
            background,
        );
    }
    a.hits.push((Control::List, area, Some(index)));
}

fn show_rows(f: &mut Frame, a: &mut App, area: Rect, rows: &[Item], step: u16) {
    let capacity = usize::from(area.height / step);
    if capacity == 0 {
        return;
    }
    let first = (a.index() + 1).saturating_sub(capacity);
    for (index, item) in rows.iter().enumerate().skip(first).take(capacity) {
        let detail = if item.kind != "song" {
            kind(item, a.cfg.language).into()
        } else if item.seconds > 0 {
            clock(item.seconds as f64)
        } else {
            String::new()
        };
        media_row(
            f,
            a,
            r(
                area.x,
                area.y + (index - first) as u16 * step,
                area.width,
                2.min(step),
            ),
            item,
            index,
            Some(&detail),
        );
    }
}

fn home(f: &mut Frame, a: &mut App, body: Rect) {
    if body.height < 3 {
        return;
    }
    let rows = a.rows();
    let recent = a.lib.history.len().min(4);
    let roomy = body.height >= 17;
    let history_height = if roomy { 5 } else { 3 };
    title(
        f,
        r(body.x, body.y, body.width, 1),
        a.t("Продолжить слушать", "Continue listening"),
        TEXT,
        BG,
    );
    if recent == 0 {
        text(
            f,
            body.x,
            body.y + 1,
            body.width,
            a.t(
                "Здесь появятся сыгранные треки",
                "Played tracks will appear here",
            ),
            MUTED,
        );
    } else {
        let columns = if body.width >= 70 { 4 } else { 2 };
        let width = body.width / columns;
        let first = if a.index() < recent {
            (a.index() + 1).saturating_sub(columns as usize)
        } else {
            0
        };
        for (index, item) in rows
            .iter()
            .enumerate()
            .take(recent)
            .skip(first)
            .take(columns as usize)
        {
            media_row(
                f,
                a,
                r(
                    body.x + (index - first) as u16 * width,
                    body.y + 1,
                    width - 1,
                    2,
                ),
                item,
                index,
                None,
            );
        }
    }

    let y = body.y + history_height + 1;
    if y >= body.bottom() {
        return;
    }
    line(f, r(body.x, y - 1, body.width, 1), EDGE);
    let height = body.bottom() - y;
    let titles = a
        .home_titles()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let sidebar = (body.width / 3).clamp(14, 29);
    title(
        f,
        r(body.x, y, sidebar, 1),
        a.t("Подборки", "Recommendations"),
        TEXT,
        BG,
    );
    let highlighted = if let Control::HomeShelf(index) = a.focus {
        index
    } else {
        a.home_active.unwrap_or(0)
    };
    let visible = usize::from(height.saturating_sub(1));
    let first_section =
        (highlighted.min(titles.len().saturating_sub(1)) + 1).saturating_sub(visible);
    for (index, label) in titles.iter().enumerate().skip(first_section).take(visible) {
        let active = a.home_active == Some(index);
        let marker = if active { "▾" } else { "▸" };
        button(
            f,
            a,
            Control::HomeShelf(index),
            r(body.x, y + 1 + (index - first_section) as u16, sidebar, 1),
            &format!("{marker} {label}"),
            if active { RAISED } else { BG },
        );
    }
    let Some(active) = a.home_active else {
        return;
    };
    let Some(heading) = titles.get(active) else {
        return;
    };
    let content = r(body.x + sidebar + 2, y, body.width - sidebar - 2, height);
    title(
        f,
        r(content.x, content.y, content.width, 1),
        heading,
        ACC,
        BG,
    );
    if rows.len() == recent || content.height < 4 {
        let status = if a.home_state.is_empty() {
            a.t("Пока пусто", "Nothing here yet")
        } else {
            &a.home_state
        };
        message(
            f,
            r(
                content.x,
                content.y + 1,
                content.width,
                content.height.saturating_sub(1),
            ),
            status,
        );
        return;
    }
    let columns = (content.width / 16).clamp(1, 5);
    let height = content.height - 1;
    let rows_per_page = if height >= 16 { 2 } else { 1 };
    let card_height = height / rows_per_page;
    let capacity = usize::from(columns * rows_per_page);
    let first = recent + a.index().saturating_sub(recent) / capacity * capacity;
    let tile_width = content.width / columns;
    for (index, item) in rows.iter().enumerate().skip(first).take(capacity) {
        let offset = (index - first) as u16;
        cover_card(
            f,
            a,
            r(
                content.x + offset % columns * tile_width,
                content.y + 1 + offset / columns * card_height,
                tile_width - 2,
                card_height,
            ),
            item,
            index,
        );
    }
}

fn cover_card(f: &mut Frame, a: &mut App, card: Rect, item: &Item, index: usize) {
    let background = row_background(a, index);
    fill(f, card, background);
    let image = card_cover(
        a,
        r(card.x, card.y, card.width, card.height.saturating_sub(2)),
    );
    cover_art(f, a, image, Some(item), false, false);
    row_text(
        f,
        a,
        r(card.x, image.bottom(), card.width, 2),
        item,
        index,
        background,
    );
    a.hits.push((Control::List, card, Some(index)));
}

fn search(f: &mut Frame, a: &mut App, body: Rect) {
    if body.height < 3 {
        return;
    }
    let query = if a.query.is_empty() {
        a.t(
            " / Найти трек, альбом, артиста или плейлист",
            " / Find a track, album, artist or playlist",
        )
        .into()
    } else {
        format!(
            " / {} ▏",
            truncate_cells(&a.query, body.width.saturating_sub(6))
        )
    };
    button(
        f,
        a,
        Control::Search,
        r(body.x, body.y, body.width, 1),
        &query,
        PANEL,
    );
    let mut x = body.x;
    for (index, (ru, en)) in FILTERS.into_iter().enumerate() {
        let filter = a.t(ru, en);
        let label = format!(" {filter} ");
        let width = label.chars().count() as u16;
        if x + width > body.right() {
            break;
        }
        button(
            f,
            a,
            Control::Filter(index),
            r(x, body.y + 2, width, 1),
            &label,
            if a.filter == index { RAISED } else { BG },
        );
        x += width + 1;
    }
    let results = r(
        body.x,
        body.y + 4,
        body.width,
        body.height.saturating_sub(4),
    );
    let rows = a.rows();
    if rows.is_empty() {
        message(f, results, &a.search_state);
        return;
    }
    if body.width >= 100 && results.height >= 9 {
        let sidebar = (body.width / 3).min(38);
        let left = results.width - sidebar - 3;
        show_rows(
            f,
            a,
            r(results.x, results.y, left, results.height),
            &rows,
            3,
        );
        if let Some(item) = rows.get(a.index()) {
            let panel = r(results.x + left + 3, results.y, sidebar, results.height);
            fill(f, panel, PANEL);
            let cover = a.cell_size.square(r(
                panel.x + 1,
                panel.y + 1,
                panel.width - 2,
                panel.height.saturating_sub(5),
            ));
            cover_art(f, a, cover, Some(item), false, false);
            title(
                f,
                r(panel.x + 2, panel.bottom() - 3, panel.width - 4, 1),
                &item.title,
                TEXT,
                PANEL,
            );
            write(
                f,
                r(panel.x + 2, panel.bottom() - 2, panel.width - 4, 1),
                subtitle(item, a.cfg.language),
                MUTED,
                PANEL,
            );
        }
    } else {
        show_rows(f, a, results, &rows, 2);
    }
}

fn track_count(total: usize, language: Language) -> String {
    let ru = match (total % 10, total % 100) {
        (_, 11..=14) => "треков",
        (1, _) => "трек",
        (2..=4, _) => "трека",
        _ => "треков",
    };
    let en = if total == 1 { "track" } else { "tracks" };
    format!("{total} {}", language.text(ru, en))
}

fn library(f: &mut Frame, a: &mut App, body: Rect) {
    if body.height < 5 {
        return;
    }
    title(
        f,
        r(body.x, body.y, body.width, 1),
        a.t("Медиатека", "Library"),
        TEXT,
        BG,
    );
    let create_label = a.t("Новый плейлист", "New playlist");
    let create_width = labelled_icon_width(create_label);
    icon_button(
        f,
        a,
        Control::Create,
        r(body.right() - create_width, body.y, create_width, 1),
        Icon::Plus,
        create_label,
        IconState::Secondary,
    );
    let rows = a.rows();
    let cols = if body.width >= 100 {
        4
    } else if body.width >= 67 {
        3
    } else {
        2
    };
    if !a.library_state.is_empty() {
        text(f, body.x, body.y + 1, body.width, &a.library_state, MUTED);
    } else if a.cfg.authenticated() {
        text(
            f,
            body.x,
            body.y + 1,
            body.width,
            a.t(
                "i  Обновить плейлисты YouTube Music",
                "i  Refresh YouTube Music playlists",
            ),
            MUTED,
        );
    }
    let available = body.height - 2;
    let grid_rows = if available >= 16 { 2 } else { 1 };
    let capacity = usize::from(cols * grid_rows);
    let first = a.index() / capacity * capacity;
    let width = body.width / cols;
    let height = available / grid_rows;
    for (index, item) in rows.iter().enumerate().skip(first).take(capacity) {
        let offset = (index - first) as u16;
        let card = r(
            body.x + offset % cols * width,
            body.y + 2 + offset / cols * height,
            width - 2,
            height,
        );
        let tracks: Vec<&Item> = match item.kind.as_str() {
            "history" => a.lib.history.iter().collect(),
            "likes" => a
                .lib
                .reactions
                .values()
                .filter_map(|(vote, track)| (*vote == 1).then_some(track))
                .collect(),
            _ => a.lib.lists.get(&item.id).into_iter().flatten().collect(),
        };
        let total = tracks.len();
        let mut unique = std::collections::HashSet::new();
        let covers: Vec<_> = tracks
            .into_iter()
            .filter(|track| !track.cover.is_empty() && unique.insert(cover_identity(&track.cover)))
            .take(4)
            .cloned()
            .collect();
        let background = row_background(a, index);
        fill(f, card, background);
        let image = card_cover(a, r(card.x, card.y, card.width, card.height - 2));
        if item.kind == "playlist" || covers.is_empty() {
            cover_art(f, a, image, Some(item), false, false);
        } else {
            for (tile, track) in collage_tiles(image, covers.len()).into_iter().zip(&covers) {
                art(f, a, tile, Some(track));
            }
        }
        row_text(
            f,
            a,
            r(card.x, image.bottom(), card.width, 1),
            item,
            index,
            background,
        );
        write(
            f,
            r(card.x, image.bottom() + 1, card.width, 1),
            &if item.kind == "playlist" {
                "YouTube Music".into()
            } else {
                track_count(total, a.cfg.language)
            },
            MUTED,
            background,
        );
        a.hits.push((Control::List, card, Some(index)));
    }
}

fn cover_identity(url: &str) -> &str {
    let Some((host, path)) = url
        .split_once("://")
        .and_then(|(_, url)| url.split_once('/'))
    else {
        return url;
    };
    if host.ends_with(".googleusercontent.com") || host.ends_with(".ggpht.com") {
        let path = path.split('?').next().unwrap_or(path);
        if let Some((asset, parameters)) = path.rsplit_once('=')
            && parameters.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && parameters.starts_with(['w', 'h', 's'])
        {
            return asset;
        }
        return path;
    }
    if host.ends_with(".ytimg.com") {
        let mut parts = path.split('?').next().unwrap_or(path).split('/');
        if let (Some("vi" | "vi_webp"), Some(id), Some(image)) =
            (parts.next(), parts.next(), parts.next())
            && matches!(
                image.split('.').next(),
                Some(
                    "maxresdefault" | "sddefault" | "hqdefault" | "mqdefault" | "default" | "hq720"
                )
            )
        {
            return id;
        }
    }
    url
}

fn collage_tiles(area: Rect, count: usize) -> Vec<Rect> {
    if count == 1 {
        return vec![area];
    }
    let width = area.width / 2;
    let height = area.height / 2;
    match count {
        2 => vec![
            r(area.x, area.y, width, area.height),
            r(area.x + width, area.y, area.width - width, area.height),
        ],
        3 if area.height >= 2 => vec![
            r(area.x, area.y, width, height),
            r(area.x + width, area.y, area.width - width, height),
            r(
                area.x + width / 2,
                area.y + height,
                width,
                area.height - height,
            ),
        ],
        4 if area.height >= 2 => vec![
            r(area.x, area.y, width, height),
            r(area.x + width, area.y, area.width - width, height),
            r(area.x, area.y + height, width, area.height - height),
            r(
                area.x + width,
                area.y + height,
                area.width - width,
                area.height - height,
            ),
        ],
        _ => (0..count as u32)
            .map(|i| {
                let left = (i * u32::from(area.width) / count as u32) as u16;
                let right = ((i + 1) * u32::from(area.width) / count as u32) as u16;
                r(area.x + left, area.y, right - left, area.height)
            })
            .collect(),
    }
}

fn message(f: &mut Frame, area: Rect, label: &str) {
    f.render_widget(
        Paragraph::new(label)
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(MUTED)),
        area.intersection(f.area()),
    );
}

fn collection_view(f: &mut Frame, a: &mut App, body: Rect) {
    if body.height < 2 {
        return;
    }
    let mut y = body.y + 2;
    if let Some(page) = a.pages.last() {
        let item = page.item.clone();
        icon_button(
            f,
            a,
            Control::Back,
            r(body.x, body.y, 4, 1),
            Icon::Back,
            "",
            IconState::Secondary,
        );
        title(
            f,
            r(body.x + 5, body.y, body.width.saturating_sub(5), 1),
            a.item_title(&item),
            TEXT,
            BG,
        );
        if body.height >= 6 {
            art(f, a, r(body.x, y, 6, 3), Some(&item));
            let play = a.t("Воспроизвести", "Play all");
            let enqueue = a.t("В очередь", "Queue all");
            let play_area = r(body.x + 8, y, labelled_icon_width(play), 1);
            let enqueue_area = r(play_area.right() + 2, y, labelled_icon_width(enqueue), 1);
            icon_button(
                f,
                a,
                Control::PlayAll,
                play_area,
                Icon::Start,
                play,
                IconState::Secondary,
            );
            icon_button(
                f,
                a,
                Control::QueueAll,
                enqueue_area,
                Icon::ListPlus,
                enqueue,
                IconState::Secondary,
            );
            y += 4;
        }
    } else {
        title(
            f,
            r(body.x, body.y, body.width, 1),
            a.t("Загрузки", "Downloads"),
            TEXT,
            BG,
        );
    }
    let area = r(body.x, y, body.width, body.bottom().saturating_sub(y));
    let rows = a.rows();
    if rows.is_empty() {
        let label = if let Some(page) = a.pages.last() {
            if page.busy {
                a.t("Загрузка…", "Loading…")
            } else if page.error.is_empty() {
                a.t("Пока пусто", "Nothing here yet")
            } else {
                &page.error
            }
        } else {
            a.t("Сохранённых треков пока нет", "No downloaded tracks yet")
        };
        message(f, area, label);
        return;
    }
    if a.pages.is_empty() && a.tab == 3 {
        let capacity = usize::from(area.height / 2);
        let first = (a.index() + 1).saturating_sub(capacity);
        for (index, item) in rows.iter().enumerate().skip(first).take(capacity) {
            let job = &a.lib.jobs[index];
            let status = a.cfg.language.job_status(&job.status).to_owned();
            let mut item = item.clone();
            if !job.error.is_empty() {
                item.artist = a.cfg.language.job_status(&job.error).into();
            }
            media_row(
                f,
                a,
                r(area.x, area.y + (index - first) as u16 * 2, area.width, 2),
                &item,
                index,
                Some(&status),
            );
        }
    } else {
        show_rows(f, a, area, &rows, 2);
    }
}

const ACTION_WIDTH: u16 = 14;
const ACTION_GAP: u16 = 2;
const ACTION_COUNT: u16 = 4;
const LABELED_ACTION_WIDTH: u16 = ACTION_WIDTH * ACTION_COUNT + ACTION_GAP * (ACTION_COUNT - 1);

fn player_view(f: &mut Frame, a: &mut App, body: Rect) {
    let side_by_side = body.width >= 70 && body.height >= 14;
    let (cover, content) = if side_by_side {
        // Preserve room for the queue on narrow windows; let the image use
        // the full height on wide ones, including in terminals with tall cells.
        let width = (u32::from(body.width) * 55 / 100) as u16;
        let width = width.min(body.width - 40);
        let mut image = a.cell_size.square(r(body.x, body.y, width, body.height));
        image.x = body.x;
        image.y = body.y;
        let right = image.right() + 2;
        (
            Some(image),
            r(right, body.y, body.right() - right, body.height),
        )
    } else if body.height >= 23 {
        let cover_height = body.height - 15;
        let image = a
            .cell_size
            .square(r(body.x, body.y, body.width, cover_height));
        let y = image.bottom() + 1;
        (Some(image), r(body.x, y, body.width, body.bottom() - y))
    } else {
        (None, body)
    };
    let current = a.lib.current.clone();
    if let Some(image) = cover {
        cover_art(
            f,
            a,
            image,
            current.as_ref(),
            a.cfg.cover_mode == CoverMode::Pixel,
            true,
        );
    }

    let roomy = content.height >= 12;
    let inside = if roomy {
        player_panel(f, content);
        r(
            content.x + 2,
            content.y + 1,
            content.width - 4,
            content.height - 2,
        )
    } else {
        fill(f, content, PANEL);
        r(content.x + 1, content.y, content.width - 2, content.height)
    };
    let meta_height = if roomy { 4 } else { 2 };
    let footer_volume = expanded_volume_area(f.area().width, f.area().bottom() - 2);
    let footer_actions = side_by_side && footer_volume.x >= body.x + LABELED_ACTION_WIDTH + 2;
    let controls_height = if inside.height >= 17 {
        6
    } else if inside.height >= 13 {
        5
    } else {
        3
    } - u16::from(footer_actions);
    player_metadata(
        f,
        a,
        r(inside.x, inside.y, inside.width, meta_height),
        current.as_ref(),
        cover.is_none(),
    );
    let controls = r(
        inside.x,
        inside.y + meta_height,
        inside.width,
        controls_height,
    );
    let (actions, surface) = if footer_actions {
        (r(body.x, footer_volume.y, LABELED_ACTION_WIDTH, 1), BG)
    } else {
        (
            r(controls.x, controls.bottom() - 1, controls.width, 1),
            PANEL,
        )
    };
    let transport = r(
        controls.x,
        controls.y,
        controls.width,
        controls.height - u16::from(!footer_actions),
    );
    player_controls(f, a, transport);
    player_actions(f, a, actions, current.as_ref(), surface);
    let mut queue_y = inside.y + meta_height + controls_height;
    let below_cover = cover.filter(|_| side_by_side).and_then(|image| {
        let top = image.bottom() + 1;
        let rows = body.bottom().saturating_sub(top).min(5);
        (rows >= 3).then(|| r(image.x, top, image.width, rows))
    });
    let chart = below_cover.or_else(|| {
        // When the cover fills its column, tuck the spectrum above the queue.
        let spare = inside.bottom().saturating_sub(queue_y);
        if side_by_side && spare >= 12 {
            let rows = (spare / 4).min(4);
            let area = r(inside.x, queue_y + 1, inside.width, rows);
            queue_y = area.bottom();
            Some(area)
        } else {
            None
        }
    });
    a.spectrum_area = chart;
    player_queue(
        f,
        a,
        r(inside.x, queue_y, inside.width, inside.bottom() - queue_y),
    );
}

fn player_panel(f: &mut Frame, area: Rect) {
    f.render_widget(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(EDGE))
            .style(Style::default().bg(PANEL)),
        area,
    );
}

fn player_metadata(
    f: &mut Frame,
    a: &mut App,
    area: Rect,
    current: Option<&Item>,
    thumbnail: bool,
) {
    let mut x = area.x;
    let mut y = area.y;
    if area.height >= 4 {
        let (status, color) = if a.pending {
            (a.t("Загрузка трека", "Loading track"), ACC)
        } else if a.playing && a.paused {
            (a.t("Ⅱ  На паузе", "Ⅱ  Paused"), MUTED)
        } else if a.playing {
            (a.t("▶  Сейчас играет", "▶  Now playing"), PLAYBACK)
        } else {
            (a.t("Текущий трек", "Current track"), MUTED)
        };
        write(f, r(x, y, area.width, 1), status, color, PANEL);
        y += 1;
    }
    if thumbnail {
        art(f, a, r(x, y, 4, 2), current);
        x += 6;
    } else if area.height < 4 && a.playing && !a.paused {
        write(f, r(x, y, 2, 1), "▶", PLAYBACK, PANEL);
        x += 2;
    }
    let width = area.right() - x;
    let label = current.map_or(
        a.t("Трек не выбран", "No track selected"),
        |item| item.title.as_str(),
    );
    title(f, r(x, y, width, 1), label, TEXT, PANEL);
    if let Some(item) = current {
        artist_button(f, a, r(x, y + 1, width, 1), &item.artist, PANEL);
    }
}

fn player_queue(f: &mut Frame, a: &mut App, area: Rect) {
    let total = a.lib.queue.len();
    let step = if area.height >= 8 { 2 } else { 1 };
    let divider = u16::from(area.height >= 5);
    if divider > 0 {
        write(
            f,
            r(area.x, area.y, area.width, 1),
            &"─".repeat(usize::from(area.width)),
            EDGE,
            PANEL,
        );
    }
    let heading_y = area.y + divider;
    title(
        f,
        r(area.x, heading_y, area.width, 1),
        a.t("Далее в очереди", "Up next"),
        TEXT,
        PANEL,
    );
    let count = total.to_string();
    let count_width = count.len() as u16;
    write(
        f,
        r(area.right() - count_width - 1, heading_y, count_width, 1),
        &count,
        MUTED,
        PANEL,
    );
    let list_y = heading_y + 1;
    if total == 0 {
        write(
            f,
            r(area.x, list_y, area.width, 1),
            a.t(
                "Очередь пуста · e добавить трек",
                "Queue is empty · e to add a track",
            ),
            MUTED,
            PANEL,
        );
        return;
    }

    let capacity = usize::from((area.bottom() - list_y) / step);
    let first = (a.index() + 1).saturating_sub(capacity);
    let thumbs = step == 2 && area.width >= 40;
    for index in first..total.min(first + capacity) {
        let item = a.lib.queue[index].track.clone();
        let y = list_y + (index - first) as u16 * step;
        let row = r(area.x, y, area.width, step);
        let selected = a.index() == index;
        let focused = selected && a.focus == Control::List;
        let background = if focused { RAISED } else { PANEL };
        fill(f, row, background);
        if focused {
            write(f, r(row.x, y, 1, 1), "▍", ACC, background);
            if step == 2 {
                write(f, r(row.x, y + 1, 1, 1), "▍", ACC, background);
            }
        }
        let mut x = row.x + 2;
        if thumbs {
            art(f, a, r(x, y, 4, 2), Some(&item));
            x += 6;
        }
        let duration = if item.seconds > 0 {
            clock(item.seconds as f64)
        } else {
            String::new()
        };
        let duration_width = duration.len() as u16;
        let title_width = row.right() - x - duration_width - 3;
        title(
            f,
            r(x, y, title_width, 1),
            a.item_title(&item),
            TEXT,
            background,
        );
        if duration_width > 0 {
            write(
                f,
                r(row.right() - duration_width - 1, y, duration_width, 1),
                &duration,
                MUTED,
                background,
            );
        }
        if step == 2 {
            write(
                f,
                r(x, y + 1, title_width, 1),
                subtitle(&item, a.cfg.language),
                MUTED,
                background,
            );
        }
        a.hits.push((Control::List, row, Some(index)));
    }
}

fn player_controls(f: &mut Frame, a: &mut App, area: Rect) {
    playback_seek(f, a, r(area.x, area.y, area.width, 1), PANEL);
    let height = (area.height - 1).min(3);
    let y = area.y + 1 + (area.height - 1 - height) / 2;
    transport_row(f, a, r(area.x, y, area.width, height), PANEL);
}

fn player_actions(f: &mut Frame, a: &mut App, area: Rect, current: Option<&Item>, surface: Color) {
    let status = current
        .and_then(|track| {
            a.lib
                .jobs
                .iter()
                .find(|job| job.track.id == track.id && job.format == a.cfg.format)
        })
        .map(|job| job.status.as_str());
    let (download, download_label, download_state) = match status {
        Some("Готово") => (Icon::Check, a.t("Скачано", "Saved"), IconState::Disabled),
        Some("Ожидает" | "Загружается") => (
            Icon::Loader,
            a.t("Загрузка", "Fetching"),
            IconState::Disabled,
        ),
        _ => (
            Icon::Download,
            a.t("Скачать", "Download"),
            IconState::Secondary,
        ),
    };
    let vote = current
        .and_then(|track| a.lib.reactions.get(&track.id))
        .map(|entry| entry.0);
    let buttons = [
        (Control::Download, download, download_label, download_state),
        (
            Control::Like,
            Icon::ThumbsUp,
            a.t("Лайк", "Like"),
            if vote == Some(1) {
                IconState::Selected
            } else {
                IconState::Secondary
            },
        ),
        (
            Control::Dislike,
            Icon::ThumbsDown,
            a.t("Дизлайк", "Dislike"),
            if vote == Some(-1) {
                IconState::Selected
            } else {
                IconState::Secondary
            },
        ),
        (
            Control::Add,
            Icon::ListPlus,
            a.t("В список", "Add to"),
            IconState::Secondary,
        ),
    ];
    let gaps = ACTION_GAP * (ACTION_COUNT - 1);
    let width = (area.width.saturating_sub(gaps) / ACTION_COUNT).min(ACTION_WIDTH);
    let x = area.x + area.width.saturating_sub(width * ACTION_COUNT + gaps) / 2;
    for (index, (control, icon, description, state)) in buttons.into_iter().enumerate() {
        let button_area = r(x + index as u16 * (width + ACTION_GAP), area.y, width, 1);
        let label = match (width == ACTION_WIDTH, state) {
            (false, IconState::Selected) => Cow::Borrowed("✓"),
            (false, _) => Cow::Borrowed(""),
            (true, IconState::Selected) => Cow::Owned(format!("{description} ✓")),
            (true, _) => Cow::Borrowed(description),
        };
        let state = if current.is_some() {
            state
        } else {
            IconState::Disabled
        };
        icon_button_on(f, a, control, button_area, icon, &label, (state, surface));
    }
}

const QUEUE_BUTTON_WIDTH: u16 = 13;

fn expanded_volume_area(width: u16, y: u16) -> Rect {
    let volume_width = (width / 5).clamp(15, 26);
    r(
        width - 2 - QUEUE_BUTTON_WIDTH - 3 - volume_width,
        y,
        volume_width,
        1,
    )
}

fn footer(f: &mut Frame, a: &mut App, y: u16) {
    let w = f.area().width;
    let (icon, label) = if a.expanded {
        (Icon::ChevronDown, a.t("Свернуть", "Collapse"))
    } else {
        (Icon::ChevronUp, a.t("Очередь", "Queue"))
    };
    let right = w - 2;
    let volume_width = (w / 5).clamp(15, 26);
    let rail = if a.expanded {
        expanded_volume_area(w, y)
    } else {
        let height = f.area().height - 1 - y;
        mini_player(f, a, r(2, y, w - 4, height), volume_width);
        let offset = if w >= 100 { (height - 2) / 2 } else { 0 };
        r(right - volume_width, y + offset + 1, volume_width, 1)
    };
    let queue_y = if a.expanded { y } else { rail.y - 1 };
    icon_button(
        f,
        a,
        Control::Expand,
        r(right - QUEUE_BUTTON_WIDTH, queue_y, QUEUE_BUTTON_WIDTH, 1),
        icon,
        label,
        IconState::Secondary,
    );
    volume_control(f, a, rail);
}

fn mini_player(f: &mut Frame, a: &mut App, area: Rect, volume_width: u16) {
    let wide = f.area().width >= 100;
    let mut image = a
        .cell_size
        .square(r(area.x, area.y, (area.width / 4).min(22), area.height));
    image.x = area.x;
    let current = a.lib.current.clone();
    art(f, a, image, current.as_ref());
    let x = image.right() + 2;
    let right = area.right() - volume_width - 2;
    let (metadata, seek) = if wide {
        let meta_width = ((right - x) / 3).clamp(17, 40);
        let seek_x = x + meta_width + 2;
        let top = area.y + (area.height - 4) / 2;
        (
            r(x, top + 1, meta_width, 2),
            r(seek_x, top, right - seek_x, 1),
        )
    } else {
        (
            r(x, area.y, right - x, 2),
            r(x, area.y + 2, area.right() - x, 1),
        )
    };
    let track_title = current.as_ref().map_or(
        a.t("Трек не выбран", "No track selected"),
        |item| item.title.as_str(),
    );
    title(
        f,
        r(metadata.x, metadata.y, metadata.width, 1),
        track_title,
        TEXT,
        BG,
    );
    if let Some(item) = &current {
        artist_button(
            f,
            a,
            r(metadata.x, metadata.y + 1, metadata.width, 1),
            &item.artist,
            BG,
        );
    }
    playback_seek(f, a, seek, BG);
    let buttons_y = seek.y + 1;
    let height = (area.bottom() - buttons_y).min(3);
    transport_row(f, a, r(seek.x, buttons_y, seek.width, height), BG);
}

fn volume_control(f: &mut Frame, a: &mut App, area: Rect) {
    if area.width < 8 || area.is_empty() {
        return;
    }
    let volume = a.cfg.volume.min(100);
    slider(
        f,
        a,
        Control::Volume,
        r(area.x, area.y, area.width - 5, 1),
        Some(f64::from(volume) / 100.),
        BG,
    );
    text(
        f,
        area.right() - 4,
        area.y,
        4,
        &format!("{volume:>3}%"),
        MUTED,
    );
}

fn playback_seek(f: &mut Frame, a: &mut App, area: Rect, surface: Color) {
    if area.width < 18 || area.is_empty() {
        return;
    }
    let position = a.playhead();
    let elapsed = clock(position);
    let duration = clock(a.duration);
    let time_width = (elapsed.len().max(duration.len()).max(4) as u16).min((area.width - 10) / 2);
    write(
        f,
        r(area.x, area.y, time_width, 1),
        &truncate_cells(&elapsed, time_width),
        TEXT,
        surface,
    );
    let duration = truncate_cells(&duration, time_width);
    let duration_width = Line::raw(duration.as_ref()).width() as u16;
    write(
        f,
        r(area.right() - duration_width, area.y, duration_width, 1),
        &duration,
        MUTED,
        surface,
    );

    let rail = r(
        area.x + time_width + 1,
        area.y,
        area.width - 2 * (time_width + 1),
        1,
    );
    let ratio = (a.duration > 0.).then(|| position / a.duration);
    slider(f, a, Control::Seek, rail, ratio, surface);
}

fn slider(
    f: &mut Frame,
    a: &mut App,
    control: Control,
    rail: Rect,
    ratio: Option<f64>,
    surface: Color,
) {
    let focused = a.button_focused(&control);
    let background = if focused { RAISED } else { surface };
    let remaining = if focused { ACC } else { EDGE };
    write(
        f,
        rail,
        &"─".repeat(usize::from(rail.width)),
        remaining,
        background,
    );
    if let Some(ratio) = ratio {
        let position = (ratio.clamp(0., 1.) * f64::from(rail.width - 1)).round() as u16;
        write(
            f,
            r(rail.x, rail.y, position + 1, 1),
            &format!("{}●", "─".repeat(usize::from(position))),
            PLAYBACK,
            background,
        );
    }
    a.hits.push((control, rail, None));
}

fn transport_row(f: &mut Frame, a: &mut App, area: Rect, surface: Color) {
    let (side, play, gap) = if area.height >= 3 {
        (6, 8, 2)
    } else {
        (5, 7, 2)
    };
    let width = 2 * (side + gap) + play;
    if area.width < width || area.is_empty() {
        return;
    }
    let x = area.x + (area.width - width) / 2;
    let toggle = if a.playing && !a.paused {
        Icon::Pause
    } else {
        Icon::Play
    };
    for (offset, width, control, icon) in [
        (0, side, Control::Prev, Icon::SkipBack),
        (side + gap, play, Control::Pause, toggle),
        (
            side + play + 2 * gap,
            side,
            Control::Next,
            Icon::SkipForward,
        ),
    ] {
        transport_button(
            f,
            a,
            control,
            r(x + offset, area.y, width, area.height),
            icon,
            surface,
        );
    }
}

fn transport_button(
    f: &mut Frame,
    a: &mut App,
    control: Control,
    area: Rect,
    icon: Icon,
    surface: Color,
) {
    let focused = a.button_focused(&control);
    let primary = control == Control::Pause;
    if a.native_art && area.height >= 2 {
        let width = match (primary, area.height) {
            (true, 2) => 5,
            (true, _) => 8,
            (false, _) => 4,
        };
        a.art_placements.push(Placement {
            image: Image::Icon {
                icon,
                tone: if focused {
                    IconTone::Focused
                } else {
                    IconTone::Normal
                },
            },
            area: r(
                area.x + (area.width - width) / 2,
                area.y,
                width,
                area.height,
            ),
        });
    } else {
        let y = area.y + area.height / 2;
        let glyph = icon.symbol();
        let glyph_width = Line::raw(glyph).width() as u16;
        if !primary {
            let x = area.x + (area.width - glyph_width) / 2;
            let color = if focused { PLAYBACK } else { TEXT };
            if focused {
                write(f, r(area.x, y, 1, 1), "‹", color, surface);
                write(f, r(area.right() - 1, y, 1, 1), "›", color, surface);
            }
            write(f, r(x, y, glyph_width, 1), glyph, color, surface);
            a.hits.push((control, area, None));
            return;
        }
        let shape_width = area.width - 1;
        let x = area.x + (area.width - shape_width) / 2;
        let background = if focused { PLAYBACK } else { TEXT };
        let foreground = BG;
        write(f, r(x, y, 1, 1), "▐", background, surface);
        fill(f, r(x + 1, y, shape_width - 2, 1), background);
        write(
            f,
            r(x + (shape_width - glyph_width) / 2, y, glyph_width, 1),
            glyph,
            foreground,
            background,
        );
        write(f, r(x + shape_width - 1, y, 1, 1), "▌", background, surface);
        if area.height >= 2 {
            let core = usize::from(shape_width - 2);
            write(
                f,
                r(x + 1, y - 1, shape_width - 2, 1),
                &"▄".repeat(core),
                background,
                surface,
            );
            if area.height == 3 {
                write(
                    f,
                    r(x + 1, y + 1, shape_width - 2, 1),
                    &"▀".repeat(core),
                    background,
                    surface,
                );
            }
        }
    }
    a.hits.push((control, area, None));
}

fn modal_bounds(screen: Rect) -> Rect {
    let w = screen.width.saturating_sub(6).min(66);
    let h = screen.height.saturating_sub(4).min(17);
    r(
        screen.x + (screen.width - w) / 2,
        screen.y + (screen.height - h) / 2,
        w,
        h,
    )
}

fn modal(f: &mut Frame, a: &mut App) {
    let rect = modal_bounds(f.area());
    let (w, h) = (rect.width, rect.height);
    a.art_placements.retain(|placement| {
        !matches!(placement.image, Image::Icon { .. })
            || placement.area.intersection(rect).is_empty()
    });
    let content = r(rect.x + 2, rect.y + 2, w - 4, h - 3);
    let mut rows = Vec::new();
    let mut settings_status = None;
    let (title, body) = match a.dialog.as_ref().unwrap() {
        Dialog::Help => (
            a.t("Клавиши", "Keyboard shortcuts"),
            [
                a.t(
                    "1–4  вкладки       / поиск        f фильтр",
                    "1–4  tabs       / search       f filter",
                ),
                a.t(
                    "Tab / Shift+Tab  фокус     Enter  действие",
                    "Tab / Shift+Tab  focus     Enter  activate",
                ),
                a.t(
                    "Стрелки  выбор    ← → на полосе  ±10 секунд",
                    "Arrows  select    ← → on seek bar  ±10 seconds",
                ),
                a.t(
                    "Space  пауза      p  плеер       n / b  треки",
                    "Space  pause      p  player    n / b  skip tracks",
                ),
                a.t(
                    "+ / −  громкость    g  HD / Pixelation    i  импорт",
                    "+ / −  volume     g  HD / Pixelation    i  import",
                ),
                a.t(
                    "e  в очередь      J / K  сдвинуть в очереди",
                    "e  queue track    J / K  move in queue",
                ),
                a.t(
                    "x  удалить из списка / отменить загрузку",
                    "x  remove from list / cancel download",
                ),
                a.t(
                    "d  скачать        l / u  лайк / дизлайк",
                    "d  download       l / u  like / dislike",
                ),
                a.t(
                    "a  в плейлист     c  создать     r  переименовать",
                    "a  add to playlist   c  create    r  rename",
                ),
                a.t(
                    "w  Волна          s  настройки   r  повтор",
                    "w  Wave           s  settings   r  retry",
                ),
                a.t("Esc  назад        q  выход", "Esc  back         q  quit"),
            ]
            .join("\n"),
        ),
        Dialog::Text(input @ TextInput::Proxy(..), s) => (
            input.label(a.cfg.language),
            format!(
                "› {s}▏\n\n{}",
                a.t(
                    "Enter  сохранить поле\nCtrl+U  очистить     Esc  назад",
                    "Enter  save field\nCtrl+U  clear       Esc  back",
                )
            ),
        ),
        Dialog::Text(input @ TextInput::CookieFile, s) => (
            input.label(a.cfg.language),
            format!(
                "› {s}▏\n\n{}",
                a.t(
                    "Абсолютный путь к файлу Netscape\nEnter  войти    Ctrl+U  очистить",
                    "Absolute path to a Netscape file\nEnter  sign in    Ctrl+U  clear",
                )
            ),
        ),
        Dialog::Text(input, s) => (
            input.label(a.cfg.language),
            format!(
                "› {s}▏\n\n{}",
                a.t(
                    "Enter  подтвердить     Esc  закрыть",
                    "Enter  confirm      Esc  close"
                )
            ),
        ),
        Dialog::Choose(_, n, checked) => {
            let hint = if a.lib.lists.is_empty() {
                a.t(
                    "Создайте плейлист в медиатеке клавишей c",
                    "Press c in Library to create a playlist",
                )
            } else {
                let count = usize::from(content.height - 2);
                let start = ((*n).min(a.lib.lists.len() - 1) + 1).saturating_sub(count);
                for (index, name) in a.lib.lists.keys().enumerate().skip(start).take(count) {
                    let check = if checked.contains(name) { "✓" } else { " " };
                    rows.push((
                        DialogAction::Row(index),
                        1 + (index - start) as u16,
                        format!("[{check}] {name}"),
                        index == *n,
                    ));
                }
                rows.push((
                    DialogAction::Apply,
                    content.height - 1,
                    a.t("Добавить  ↵", "Add  ↵").into(),
                    false,
                ));
                a.t("Пробел / щелчок — отметить", "Space / click to select")
            };
            (a.t("Добавить в…", "Add to…"), hint.into())
        }
        Dialog::AudioDevices(devices, selected) => {
            let count = usize::from(content.height - 1);
            let first = (selected + 1).saturating_sub(count);
            for (i, device) in devices.iter().enumerate().skip(first).take(count) {
                let name = if device.name == "auto" {
                    a.t("Системный выход", "System default")
                } else {
                    &device.description
                };
                let active = if device.name == a.cfg.audio_device {
                    " ✓"
                } else {
                    ""
                };
                rows.push((
                    DialogAction::Row(i),
                    1 + (i - first) as u16,
                    format!("{name}{active}"),
                    i == *selected,
                ));
            }
            let hint = if devices.is_empty() {
                a.t(
                    "Запрашиваем устройства mpv…",
                    "Looking up mpv audio devices…",
                )
            } else {
                a.t("↑ ↓ Выбрать   Enter Применить", "↑ ↓ Select   Enter Apply")
            };
            (a.t("Аудиовыход", "Audio output"), hint.into())
        }
        Dialog::Account(selected) => {
            let active = match a.cfg.session() {
                Session::Guest => 0,
                Session::Firefox => 1,
                Session::CookieFile(_) => 2,
            };
            for (i, label) in [
                a.t("Гостевой режим", "Guest mode"),
                a.t("Войти через Firefox", "Sign in with Firefox"),
                a.t("Открыть файл cookies", "Open a cookie file"),
            ]
            .into_iter()
            .enumerate()
            {
                let marker = if i == active { " ✓" } else { "" };
                rows.push((
                    DialogAction::Row(i),
                    i as u16 + 1,
                    format!("{label}{marker}"),
                    i == *selected,
                ));
            }
            let hint = if a.logging_in() {
                a.t("Проверяем аккаунт…", "Checking the account…")
            } else {
                a.t("Вход в YouTube Music", "YouTube Music sign-in")
            };
            (a.t("Аккаунт", "Account"), hint.into())
        }
        Dialog::Proxy(editor) => {
            let config = editor.config;
            let entries = [
                format!(
                    "{}  {}",
                    a.t("Прокси", "Proxy"),
                    if config.enabled {
                        a.t("Вкл.", "On")
                    } else {
                        a.t("Выкл.", "Off")
                    }
                ),
                format!(
                    "{}  {}",
                    a.t("Протокол", "Protocol"),
                    config.protocol.label()
                ),
                format!("{}  {}", a.t("IP-адрес", "IP address"), config.ip),
                format!("{}  {}", a.t("Порт", "Port"), config.port),
                a.t("Сохранить", "Save").into(),
            ];
            rows.extend(entries.into_iter().enumerate().map(|(i, entry)| {
                (
                    DialogAction::Row(i),
                    i as u16 + 1,
                    entry,
                    i == editor.selected,
                )
            }));
            let hint = if std::env::var_os("MUSIC_UI_PROXY").is_some() {
                a.t(
                    "Маршрут задаёт MUSIC_UI_PROXY",
                    "MUSIC_UI_PROXY overrides this setting",
                )
            } else {
                a.t("Применяется при следующем запуске", "Applies after restart")
            };
            (a.t("Прокси", "Proxy"), hint.into())
        }
        Dialog::Settings => {
            let cover_mode = a.cfg.cover_mode.label();
            let entries = [
                format!("{}  {}", a.t("Папка", "Folder"), a.cfg.dir.display()),
                format!("{}  {}", a.t("Формат", "Format"), a.cfg.format),
                format!("{}  {cover_mode}", a.t("Обложки", "Artwork")),
                a.t("Проверить зависимости", "Check dependencies").into(),
                format!(
                    "{}  {}",
                    a.t("Аккаунт", "Account"),
                    a.cfg.session().label(a.cfg.language)
                ),
                format!(
                    "{}  {}",
                    a.t("Аудиовыход", "Audio output"),
                    if a.cfg.audio_device == "auto" {
                        a.t("Системный", "System default")
                    } else {
                        &a.cfg.audio_device
                    }
                ),
                format!(
                    "{}  {}",
                    a.t("Прокси", "Proxy"),
                    if a.cfg.proxy.enabled {
                        a.t("Вкл.", "On")
                    } else {
                        a.t("Выкл.", "Off")
                    }
                ),
                a.t("Язык / Language  Русский", "Language  English").into(),
                a.t("Проверить обновления", "Check for updates").into(),
                a.t("Установить обновление", "Install update").into(),
                a.t("Обновить лаунчер", "Update launcher").into(),
                format!(
                    "{}  {}",
                    a.t("Фон под музыку", "Music-reactive background"),
                    if a.cfg.menu_effects {
                        a.t("Вкл.", "On")
                    } else {
                        a.t("Выкл.", "Off")
                    }
                ),
            ];
            let show_status = usize::from(content.height) >= entries.len() + 2
                || (CHECK_UPDATE_SETTING..=UPDATE_LAUNCHER_SETTING).contains(&a.setting);
            let reserved = if show_status { 2 } else { 0 };
            let visible = usize::from(content.height - reserved).min(entries.len());
            let start = (a.setting + 1).saturating_sub(visible);
            rows.extend(
                entries
                    .into_iter()
                    .enumerate()
                    .skip(start)
                    .take(visible)
                    .map(|(i, entry)| {
                        (
                            DialogAction::Row(i),
                            (i - start) as u16,
                            entry,
                            i == a.setting,
                        )
                    }),
            );
            if show_status {
                let action = if a.setting == INSTALL_UPDATE_SETTING {
                    a.install_message()
                } else {
                    a.launcher_message()
                };
                settings_status = Some((a.release_message(), action));
            }
            (a.t("Настройки", "Settings"), String::new())
        }
        Dialog::Deps(s) => (a.t("Зависимости", "Dependencies"), s.clone()),
    };
    f.render_widget(Clear, rect);
    let block = Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ACC))
        .style(Style::default().bg(PANEL));
    f.render_widget(block, rect);
    f.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(TEXT).bg(PANEL)),
        content,
    );
    for (action, offset, label, selected) in rows {
        let width = if action == DialogAction::Apply {
            14
        } else {
            content.width
        };
        let line = r(content.x, content.y + offset, width, 1);
        let (prefix, foreground, background) = if selected {
            (
                "› ",
                ACC,
                if a.dialog_row_focused() {
                    RAISED
                } else {
                    PANEL
                },
            )
        } else if action == DialogAction::Apply {
            ("  ", ACC, RAISED)
        } else {
            ("  ", TEXT, PANEL)
        };
        write(f, line, &format!("{prefix}{label}"), foreground, background);
        a.dialog_hits.push((action, line));
    }
    if let Some((release, action)) = settings_status {
        text(
            f,
            content.x,
            content.bottom() - 2,
            content.width,
            &release,
            MUTED,
        );
        text(
            f,
            content.x,
            content.bottom() - 1,
            content.width,
            action,
            MUTED,
        );
    }
    let dismiss = r(rect.right() - 4, rect.y, 3, 1);
    write(f, dismiss, " × ", ACC, PANEL);
    a.dialog_hits.push((DialogAction::Dismiss, dismiss));
}

#[cfg(test)]
mod action_layout_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent};
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::{Arc, atomic::AtomicU64, mpsc};

    #[test]
    fn action_positions_and_reactions_are_stable_across_input_and_renderers() -> anyhow::Result<()>
    {
        let track = Item::group("song", "track", "Track");
        for (columns, rows, native) in [
            (80, 24, true),
            (120, 36, true),
            (80, 24, false),
            (120, 36, false),
        ] {
            let mut app = App::new(
                Library::default(),
                Config::default(),
                mpsc::channel().0,
                mpsc::channel().0,
                mpsc::channel().0,
                Arc::new(AtomicU64::new(0)),
            );
            app.lib.current = Some(track.clone());
            app.expanded = true;
            app.native_art = native;
            let mut terminal = Terminal::new(TestBackend::new(columns, rows))?;
            terminal.draw(|frame| draw(frame, &mut app))?;
            let hit = |app: &App, target| {
                app.hits
                    .iter()
                    .find(|(control, _, _)| *control == target)
                    .unwrap()
                    .1
            };
            let controls = [
                Control::Download,
                Control::Like,
                Control::Dislike,
                Control::Add,
            ];
            let [download, like, dislike, add] = controls.clone().map(|control| hit(&app, control));
            let surface = if like.y == rows - 2 { BG } else { PANEL };
            for (left, right) in [(download, like), (like, dislike), (dislike, add)] {
                assert_eq!(left.y, right.y);
                assert_eq!(left.width, right.width);
                assert_eq!(left.right() + ACTION_GAP, right.x);
            }
            app.click(like.right(), like.y);
            assert!(app.lib.reactions.is_empty());
            app.click(like.x + 1, like.y);
            assert_eq!(app.lib.reactions[&track.id].0, 1);
            app.click(like.x + ICON_LABEL_INSET - 1, like.y);
            assert!(app.lib.reactions.is_empty());
            app.click(like.x + ICON_LABEL_INSET, like.y);
            assert_eq!(app.lib.reactions[&track.id].0, 1);
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            assert!((like.x..like.right()).all(|x| buffer[(x, like.y)].bg == surface));
            if native {
                assert!(app.art_placements.iter().any(|placement| {
                    placement.image
                        == Image::Icon {
                            icon: Icon::ThumbsUp,
                            tone: IconTone::Selected,
                        }
                }));
            }
            app.key(KeyEvent::from(KeyCode::Tab));
            assert_eq!(app.focus, Control::Dislike);
            terminal.draw(|frame| draw(frame, &mut app))?;
            let row = |area: Rect| {
                (area.x..area.right())
                    .map(|column| terminal.backend().buffer()[(column, area.y)].symbol())
                    .collect::<String>()
            };
            assert!(row(like).contains('✓'));
            if columns >= 120 {
                assert!(row(like).contains("Лайк ✓"));
            }
            assert!(!row(dislike).contains('✓'));
            let buffer = terminal.backend().buffer();
            assert!((dislike.x..dislike.right()).all(|x| buffer[(x, dislike.y)].bg == ACC));
            assert_eq!(buffer[(dislike.right(), dislike.y)].bg, surface);
            app.key(KeyEvent::from(KeyCode::Enter));
            assert_eq!(app.lib.reactions[&track.id].0, -1);
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            assert!((dislike.x..dislike.right()).all(|x| buffer[(x, dislike.y)].bg == surface));
            app.key(KeyEvent::from(KeyCode::Tab));
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            let dislike_label: String = (dislike.x..dislike.right())
                .map(|column| buffer[(column, dislike.y)].symbol())
                .collect();
            assert!(dislike_label.contains('✓'));
            if columns >= 120 {
                assert!(dislike_label.contains("Дизлайк ✓"));
            }
            app.click(dislike.x + ICON_LABEL_INSET, dislike.y);
            assert!(app.lib.reactions.is_empty());
            assert_eq!(
                controls.map(|control| hit(&app, control)),
                [download, like, dislike, add]
            );
            app.lib.jobs.push(Job {
                track: track.clone(),
                format: app.cfg.format.clone(),
                dir: app.cfg.dir.clone(),
                status: "Загружается".into(),
                path: None,
                error: String::new(),
            });
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            let download_label: String = (download.x..download.right())
                .map(|column| buffer[(column, download.y)].symbol())
                .collect();
            if columns >= 120 {
                assert!(download_label.contains("Загрузка"));
            } else if native {
                assert!(app.art_placements.iter().any(|placement| {
                    placement.image
                        == Image::Icon {
                            icon: Icon::Loader,
                            tone: IconTone::Normal,
                        }
                        && placement.area.intersection(download) == placement.area
                }));
            } else {
                assert!(download_label.contains(Icon::Loader.symbol()));
            }
            assert!(
                app.hits
                    .iter()
                    .all(|(control, _, _)| *control != Control::Download)
            );
            assert_eq!(
                [Control::Like, Control::Dislike, Control::Add].map(|control| hit(&app, control)),
                [like, dislike, add]
            );
        }
        Ok(())
    }

    #[test]
    fn truncated_labels_keep_their_final_marker() {
        assert_eq!(label_with_suffix("猫猫猫", " ›", 5), "猫… ›");
        assert_eq!(label_with_suffix("Дизлайк", " ✓", 5), "Ди… ✓");
    }
}

#[cfg(test)]
mod artwork_layout_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::{Arc, atomic::AtomicU64, mpsc};

    #[test]
    fn collage_places_one_tile_per_unique_cover_in_order() -> anyhow::Result<()> {
        let mut app = App::new(
            Library::default(),
            Config::default(),
            mpsc::channel().0,
            mpsc::channel().0,
            mpsc::channel().0,
            Arc::new(AtomicU64::new(0)),
        );
        let covers = [
            "https://lh3.googleusercontent.com/one=w160-h160-l90-rj",
            "https://lh3.googleusercontent.com/two=s160",
            "https://i.ytimg.com/vi/three/hqdefault.jpg",
            "https://example.test/four.png",
        ];
        let duplicate = "https://lh3.googleusercontent.com/one=s320";
        assert_eq!(cover_identity(covers[0]), cover_identity(duplicate));
        assert_eq!(
            cover_identity(covers[2]),
            cover_identity("https://i.ytimg.com/vi_webp/three/maxresdefault.webp")
        );
        for url in covers.into_iter().chain([duplicate]) {
            app.arts.insert(
                url.into(),
                Artwork {
                    thumbnail: ArtworkImage {
                        png: "aA==".into(),
                        pixel_png: "aQ==".into(),
                        pixels: vec![[10, 20, 30]; Artwork::SIZE * Artwork::SIZE],
                    },
                    fit: None,
                },
            );
        }
        app.native_art = true;
        app.tab = 2;
        let mut terminal = Terminal::new(TestBackend::new(120, 36))?;
        for count in 1..=4 {
            let tracks = [covers[0], duplicate]
                .into_iter()
                .chain(covers[1..count].iter().copied())
                .map(|url| {
                    let mut item = Item::group("song", url, "Track");
                    item.cover = url.into();
                    item
                })
                .collect();
            app.lib.lists.insert("Fixture".into(), tracks);
            terminal.draw(|f| draw(f, &mut app))?;
            let tiles: Vec<_> = app
                .art_placements
                .iter()
                .filter_map(|placement| Some((placement.cover_url()?, placement.area)))
                .collect();
            assert!(
                tiles
                    .iter()
                    .map(|(url, _)| *url)
                    .eq(covers[..count].iter().copied())
            );
            for (index, (_, area)) in tiles.iter().enumerate() {
                assert!(
                    tiles[..index]
                        .iter()
                        .all(|(_, earlier)| area.intersection(*earlier).is_empty())
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::{Arc, atomic::AtomicU64, mpsc};

    #[test]
    fn terminal_width_preserves_graphemes() {
        assert_eq!(truncate_cells("Трек", 4), "Трек");
        assert_eq!(truncate_cells("👩‍👩‍👧‍👦猫AB", 5), "👩‍👩‍👧‍👦猫…");
        assert_eq!(truncate_cells("音楽", 2), "…");
        assert_eq!(clock(42.), "0:42");
        assert_eq!(clock(307.), "5:07");
    }

    #[test]
    fn expanded_spectrum_fits_next_to_or_below_the_artwork() -> anyhow::Result<()> {
        let mut app = App::new(
            Library::default(),
            Config::default(),
            mpsc::channel().0,
            mpsc::channel().0,
            mpsc::channel().0,
            Arc::new(AtomicU64::new(0)),
        );
        app.expanded = true;
        app.playing = true;
        app.spectrum[0] = 100;
        for (columns, rows) in [(220, 46), (120, 36), (100, 54)] {
            let mut terminal = Terminal::new(TestBackend::new(columns, rows))?;
            terminal.draw(|frame| draw(frame, &mut app))?;
            let chart = app.spectrum_area.expect("room for spectrum");
            assert!((3..=5).contains(&chart.height));
            assert!(chart.bottom() < rows - 2);
            assert!(
                app.hits
                    .iter()
                    .all(|(_, hit, _)| hit.intersection(chart).is_empty())
            );
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(chart.x, chart.y)].fg, PLAYBACK);
            app.paused = true;
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(chart.x, chart.bottom() - 1)].symbol(), "▁");
            assert_eq!(buffer[(chart.x, chart.bottom() - 1)].fg, EDGE);
            app.paused = false;
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| draw(frame, &mut app))?;
        assert!(app.spectrum_area.is_none());
        Ok(())
    }

    #[test]
    fn expanded_player_keeps_queue_and_controls_at_all_supported_sizes() -> anyhow::Result<()> {
        let mut app = App::new(
            Library::default(),
            Config::default(),
            mpsc::channel().0,
            mpsc::channel().0,
            mpsc::channel().0,
            Arc::new(AtomicU64::new(0)),
        );
        let mut track = Item::group("song", "track", &"Длинное название ".repeat(7));
        track.artist = "Исполнитель с очень длинным именем ".repeat(5);
        app.lib.current = Some(track.clone());
        app.lib.enqueue(track.clone());
        app.lib.react(track, 1);
        app.expanded = true;
        app.position = 42.;
        app.duration = 307.;

        let mut metadata_95 = 0;
        for (width, height) in [(46, 15), (46, 20), (80, 24), (95, 24), (96, 24), (120, 36)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| draw(frame, &mut app))?;
            let buffer = terminal.backend().buffer();
            let footer_y = height - 2;
            let controls: Vec<_> = app
                .hits
                .iter()
                .filter(|(c, _, _)| *c == Control::Expand)
                .collect();
            assert_eq!(controls.len(), 1);
            assert_eq!(controls[0].1.y, footer_y);
            assert!(app.hits.iter().any(|(control, area, index)| {
                *control == Control::List && *index == Some(0) && area.bottom() <= footer_y
            }));
            let (_, artist, _) = app
                .hits
                .iter()
                .find(|(control, _, _)| *control == Control::Artist)
                .unwrap();
            assert!(artist.width >= 28 && artist.y < footer_y);
            if width == 95 {
                metadata_95 = artist.width;
            }
            if width == 96 {
                assert!(artist.width >= metadata_95);
            }
            assert_eq!(buffer[(artist.right() - 1, artist.y)].symbol(), "›");
            let hit = |target| {
                app.hits
                    .iter()
                    .find(|(control, _, _)| *control == target)
                    .unwrap()
                    .1
            };
            let (seek, prev, play, next) = (
                hit(Control::Seek),
                hit(Control::Prev),
                hit(Control::Pause),
                hit(Control::Next),
            );
            assert!(seek.width >= 8);
            assert_eq!(seek.height, 1);
            assert!(artist.y < seek.y && seek.y < play.y && play.bottom() < footer_y);
            assert_eq!(prev.width, next.width);
            assert_eq!(prev.y, play.y);
            assert_eq!(next.y, play.y);
            assert_eq!(play.x - prev.right(), next.x - play.right());
            let row = |start, end| -> String {
                (start..end).map(|x| buffer[(x, seek.y)].symbol()).collect()
            };
            assert_eq!(row(seek.x - 5, seek.x - 1), "0:42");
            assert_eq!(row(seek.right() + 1, seek.right() + 5), "5:07");
            assert!((seek.x..seek.right()).any(|x| {
                buffer[(x, seek.y)].symbol() == "●" && buffer[(x, seek.y)].fg == PLAYBACK
            }));
            let queue = app
                .hits
                .iter()
                .find(|(control, _, _)| *control == Control::List)
                .unwrap()
                .1;
            assert!(queue.y > play.y);
            assert_eq!(buffer[(queue.x, queue.y)].fg, ACC);
            assert!(buffer.content().iter().any(|cell| cell.symbol() == "✓"));
        }
        Ok(())
    }

    #[test]
    fn play_and_pause_keep_the_native_circle_and_focus_in_place() -> anyhow::Result<()> {
        let mut app = App::new(
            Library::default(),
            Config::default(),
            mpsc::channel().0,
            mpsc::channel().0,
            mpsc::channel().0,
            Arc::new(AtomicU64::new(0)),
        );
        app.native_art = true;
        app.focus = Control::Pause;
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        let mut circle = None;
        for (playing, expected) in [(false, Icon::Play), (true, Icon::Pause)] {
            app.playing = playing;
            terminal.draw(|frame| draw(frame, &mut app))?;
            let placement = app
                .art_placements
                .iter()
                .find(|p| {
                    p.image
                        == Image::Icon {
                            icon: expected,
                            tone: IconTone::Focused,
                        }
                })
                .unwrap();
            let hit = app
                .hits
                .iter()
                .find(|(control, _, _)| *control == Control::Pause)
                .unwrap()
                .1;
            assert_eq!(placement.area.intersection(hit), placement.area);
            if let Some(previous) = circle {
                assert_eq!(placement.area, previous);
            }
            circle = Some(placement.area);
        }
        let seek = app
            .hits
            .iter()
            .find(|(control, _, _)| *control == Control::Seek)
            .unwrap()
            .1;
        app.click(seek.x, seek.y);
        terminal.draw(|frame| draw(frame, &mut app))?;
        assert_eq!(
            terminal.backend().buffer()[(seek.right() - 1, seek.y)].bg,
            BG
        );
        assert!(app.art_placements.iter().any(|placement| {
            placement.image
                == Image::Icon {
                    icon: Icon::Pause,
                    tone: IconTone::Normal,
                }
        }));
        Ok(())
    }
}
