use std::sync::OnceLock;

use ratatui::{Frame, layout::Rect, style::Color};

const SIDE: usize = 96;
type Texture = [[Color; SIDE]; SIDE];

// Original cover art. Draw a passage into a bright clearing, then cut strips out
// of the signal to give the darker stone a little color and texture.
fn signal_tunnel(x: usize, y: usize) -> Color {
    let scan = y.is_multiple_of(3);
    let noise = ((x * 37) ^ (y * 17) ^ (x * y * 13)) % 17;
    let shift = match y {
        19..=20 => 0.075,
        47..=49 => -0.07,
        68..=69 => 0.05,
        _ => 0.0,
    };
    let u = (x as f32 + 0.5) / SIDE as f32;
    let v = (y as f32 + 0.5) / SIDE as f32;
    let dx = u - 0.55 + shift;
    let dy = v - 0.46;
    let distance = dx.hypot(dy * 1.18);

    let mut color = match distance {
        0.0..0.155 => [146, 115, 191],
        0.155..0.17 => [179, 147, 222],
        0.17..0.20 => [80, 57, 123],
        0.20..0.22 => [53, 38, 84],
        0.22..0.23 => [106, 75, 151],
        0.23..0.29 => [41, 28, 65],
        0.29..0.305 => [71, 51, 105],
        0.305..0.37 => [27, 21, 43],
        0.37..0.385 => [53, 38, 82],
        _ => [15, 13, 26],
    };

    if dy > 0.14 && dx.abs() < dy * 1.8 {
        let seam = (dx.abs() / dy * 4.0).fract() < 0.09;
        color = if seam { [53, 38, 76] } else { [24, 19, 38] };
    }
    if (y == 19 && u < 0.68) || (y == 70 && u > 0.57) {
        color = [99, 34, 111];
    }
    if (y == 48 && (0.36..0.73).contains(&u)) || (y == 80 && (0.11..0.39).contains(&u)) {
        color = [46, 105, 121];
    }

    let person_x = u - 0.565;
    let head = person_x.hypot((v - 0.425) * 0.8) < 0.022;
    let coat = (0.448..0.57).contains(&v) && person_x.abs() < 0.028 + (v - 0.448) * 0.16;
    let boots = (0.57..0.626).contains(&v) && (0.008..0.032).contains(&person_x.abs());
    if head || coat || boots {
        color = [17, 13, 29];
    }

    let grain = noise as i16 - if scan { 13 } else { 6 };
    let [red, green, blue] = color.map(|channel| (channel + grain).clamp(0, 255) as u8);
    Color::Rgb(red, green, blue)
}

pub(super) fn draw(f: &mut Frame, area: Rect) {
    let area = area.intersection(f.area());
    if area.is_empty() {
        return;
    }

    static ART: OnceLock<Texture> = OnceLock::new();
    let texture =
        ART.get_or_init(|| std::array::from_fn(|y| std::array::from_fn(|x| signal_tunnel(x, y))));
    let width = usize::from(area.width);
    let height = usize::from(area.height) * 2;
    let buffer = f.buffer_mut();
    for y in 0..area.height {
        let row = usize::from(y) * 2;
        let top = &texture[row * SIDE / height];
        let bottom = &texture[(row + 1) * SIDE / height];
        for x in 0..area.width {
            let column = usize::from(x) * SIDE / width;
            if let Some(cell) = buffer.cell_mut((area.x + x, area.y + y)) {
                cell.set_symbol("▀")
                    .set_fg(top[column])
                    .set_bg(bottom[column]);
            }
        }
    }
}
