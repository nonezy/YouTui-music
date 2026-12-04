use crate::{
    icons::{Icon, IconTone},
    model::Artwork,
};
use crossterm::{
    cursor::MoveTo,
    queue,
    terminal::{self, WindowSize},
};
use ratatui::layout::Rect;
use std::{
    collections::HashMap,
    env,
    io::{self, Write},
};

#[derive(Clone, PartialEq, Eq)]
pub enum Image {
    Cover {
        url: String,
        pixelated: bool,
        fitted: bool,
    },
    Icon {
        icon: Icon,
        tone: IconTone,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Placement {
    pub image: Image,
    pub area: Rect,
}

#[cfg(test)]
impl Placement {
    pub fn cover_url(&self) -> Option<&str> {
        match &self.image {
            Image::Cover { url, .. } => Some(url),
            Image::Icon { .. } => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct CellSize {
    width: u32,
    height: u32,
}

impl Default for CellSize {
    fn default() -> Self {
        Self {
            width: 1,
            height: 2,
        }
    }
}

impl CellSize {
    pub fn detect() -> Self {
        terminal::window_size()
            .ok()
            .and_then(Self::from_window)
            .unwrap_or_default()
    }

    fn from_window(size: WindowSize) -> Option<Self> {
        let width = u32::from(size.width).checked_div(size.columns.into())?;
        let height = u32::from(size.height).checked_div(size.rows.into())?;
        (width > 0 && height > 0).then_some(Self { width, height })
    }

    pub fn square(self, area: Rect) -> Rect {
        if area.is_empty() {
            return area;
        }
        let pixels = (u32::from(area.width) * self.width).min(u32::from(area.height) * self.height);
        let width = ((pixels + self.width / 2) / self.width).max(1) as u16;
        let height = ((pixels + self.height / 2) / self.height).max(1) as u16;
        Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        )
    }

    fn icon_grid(self, area: Rect) -> Grid {
        let mut grid = Grid::from(area);
        let width = u32::from(area.width) * self.width;
        let height = u32::from(area.height) * self.height;
        // One explicit dimension lets Kitty scale a square source without stretching it.
        if width <= height {
            let offset = (height - width) / 2;
            grid.y += (offset / self.height) as u16;
            grid.dy = offset % self.height;
            grid.rows = 0;
        } else {
            let offset = (width - height) / 2;
            grid.x += (offset / self.width) as u16;
            grid.dx = offset % self.width;
            grid.columns = 0;
        }
        grid
    }
}

struct Grid {
    x: u16,
    y: u16,
    columns: u16,
    rows: u16,
    dx: u32,
    dy: u32,
}

impl From<Rect> for Grid {
    fn from(area: Rect) -> Self {
        Self {
            x: area.x,
            y: area.y,
            columns: area.width,
            rows: area.height,
            dx: 0,
            dy: 0,
        }
    }
}

pub struct Graphics {
    pub enabled: bool,
    next_id: u32,
    shown: Vec<(Placement, u32)>,
}

impl Graphics {
    pub fn detect() -> Self {
        let enabled = env::var("TERM").is_ok_and(|term| term == "xterm-kitty")
            && env::var_os("TMUX").is_none()
            && env::var_os("STY").is_none();
        Self {
            enabled,
            next_id: std::process::id().wrapping_mul(1_024).max(1),
            shown: Vec::new(),
        }
    }

    pub fn sync(
        &mut self,
        mut out: impl Write,
        placements: &[Placement],
        artwork: &HashMap<String, Artwork>,
        cell_size: CellSize,
    ) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if self
            .shown
            .iter()
            .map(|(placement, _)| placement)
            .eq(placements.iter())
        {
            return Ok(());
        }
        for index in (0..self.shown.len()).rev() {
            if !placements.contains(&self.shown[index].0) {
                let (_, id) = self.shown.remove(index);
                delete(&mut out, id)?;
            }
        }
        for placement in placements {
            if self.shown.iter().any(|(shown, _)| shown == placement) {
                continue;
            }
            let (png, grid, z) = match &placement.image {
                Image::Cover {
                    url,
                    pixelated,
                    fitted,
                } => {
                    let Some(cover) = artwork.get(url) else {
                        continue;
                    };
                    let cover = cover.image(*fitted);
                    let png = if *pixelated {
                        &cover.pixel_png
                    } else {
                        &cover.png
                    };
                    (png.as_str(), Grid::from(placement.area), i32::MIN)
                }
                Image::Icon { icon, tone } => (
                    icon.png_tinted(*tone),
                    cell_size.icon_grid(placement.area),
                    -1,
                ),
            };
            let id = self.next_id;
            self.next_id = id.wrapping_add(1).max(1);
            self.shown.push((placement.clone(), id));
            transmit(&mut out, id, grid, png, z)?;
        }
        out.flush()
    }

    pub fn clear(&mut self, mut out: impl Write) -> io::Result<()> {
        if self.shown.is_empty() {
            return Ok(());
        }
        for (_, id) in self.shown.drain(..) {
            delete(&mut out, id)?;
        }
        out.flush()
    }
}

fn delete(out: &mut impl Write, id: u32) -> io::Result<()> {
    write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

fn transmit(out: &mut impl Write, id: u32, grid: Grid, png: &str, z: i32) -> io::Result<()> {
    queue!(out, MoveTo(grid.x, grid.y))?;
    let mut chunks = png.as_bytes().chunks(4096).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(out, "\x1b_Ga=T,f=100,i={id},")?;
            if grid.columns > 0 {
                write!(out, "c={},", grid.columns)?;
            }
            if grid.rows > 0 {
                write!(out, "r={},", grid.rows)?;
            }
            if grid.dx > 0 || grid.dy > 0 {
                write!(out, "X={},Y={},", grid.dx, grid.dy)?;
            }
            write!(out, "z={z},C=1,q=2,m={more};")?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more};")?;
        }
        out.write_all(chunk)?;
        out.write_all(b"\x1b\\")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_uses_the_reported_cell_shape() {
        let area = Rect::new(2, 3, 50, 18);
        for (width, height) in [(9, 20), (11, 18)] {
            let size = CellSize::from_window(WindowSize {
                rows: 30,
                columns: 100,
                width: width * 100,
                height: height * 30,
            })
            .unwrap();
            let square = size.square(area);
            assert_eq!(square.intersection(area), square);
            assert!(
                (square.width * width).abs_diff(square.height * height) <= width.max(height) / 2
            );
        }
    }

    #[test]
    fn icon_grid_uses_one_scale_dimension_and_centers_the_image() -> io::Result<()> {
        let area = Rect::new(6, 9, 4, 2);
        for (size, command) in [
            (
                CellSize {
                    width: 10,
                    height: 24,
                },
                "c=4,X=0,Y=4,z=-1,",
            ),
            (
                CellSize {
                    width: 12,
                    height: 20,
                },
                "r=2,X=4,Y=0,z=-1,",
            ),
        ] {
            let mut output = Vec::new();
            transmit(&mut output, 13, size.icon_grid(area), "AAAA", -1)?;
            assert!(String::from_utf8_lossy(&output).contains(command));
        }
        Ok(())
    }

    #[test]
    fn chunks_png_and_deletes_only_owned_image() -> io::Result<()> {
        let mut output = Vec::new();
        transmit(
            &mut output,
            13,
            Rect::new(2, 3, 20, 10).into(),
            &"A".repeat(4100),
            i32::MIN,
        )?;
        delete(&mut output, 13)?;
        let data = String::from_utf8(output).unwrap();
        assert!(data.contains("a=T,f=100,i=13,c=20,r=10,z=-2147483648,C=1,q=2,m=1;"));
        assert!(data.contains("\x1b_Gm=0;AAAA\x1b\\"));
        assert!(data.ends_with("\x1b_Ga=d,d=I,i=13,q=2\x1b\\"));
        Ok(())
    }
}
