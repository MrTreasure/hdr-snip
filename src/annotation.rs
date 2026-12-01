use std::collections::BTreeSet;

use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, Ellipse, FillRect, GetStockObject,
    IntersectClipRect, Polyline, Rectangle, RestoreDC, SaveDC, SelectObject, SetBkMode,
    SetTextColor, DT_EDITCONTROL, DT_NOPREFIX, HDC, NULL_BRUSH, PS_SOLID, TRANSPARENT,
};

use crate::capture::CapturedScreen;
use crate::overlay::create_ui_font;
use crate::ui_draw::Rgba;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Rectangle,
    Ellipse,
    Arrow,
    Pen,
    Mosaic,
    Text,
}

impl Tool {
    pub const ALL: [(Self, &'static str); 7] = [
        (Self::Select, "选区"),
        (Self::Rectangle, "矩形"),
        (Self::Ellipse, "椭圆"),
        (Self::Arrow, "箭头"),
        (Self::Pen, "画笔"),
        (Self::Mosaic, "马赛克"),
        (Self::Text, "文字"),
    ];
}

pub const COLORS: [Rgba; 7] = [
    Rgba::rgb(247, 64, 59),
    Rgba::rgb(250, 157, 24),
    Rgba::rgb(251, 220, 48),
    Rgba::rgb(26, 194, 101),
    Rgba::rgb(75, 151, 255),
    Rgba::rgb(255, 255, 255),
    Rgba::rgb(20, 21, 26),
];

#[derive(Clone, Copy)]
pub(crate) struct Style {
    pub color: Rgba,
    pub pixels: i32,
}

enum Mark {
    Shape {
        tool: Tool,
        start: POINT,
        end: POINT,
        style: Style,
    },
    Pen {
        points: Vec<POINT>,
        style: Style,
    },
    Mosaic {
        cells: BTreeSet<(i32, i32)>,
        block: i32,
        last: POINT,
    },
    Text {
        position: POINT,
        text: Vec<u16>,
        style: Style,
    },
}

#[derive(Default)]
pub struct Editor {
    pub tool: Tool,
    pub color: usize,
    pub size: usize,
    marks: Vec<Mark>,
    undone: Vec<Mark>,
    draft: Option<Mark>,
}

impl Editor {
    pub fn can_undo(&self) -> bool {
        !self.marks.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }
    pub fn is_drawing(&self) -> bool {
        self.draft.is_some()
    }
    pub fn cancel_stroke(&mut self) {
        self.draft = None;
    }

    pub fn clear(&mut self) {
        self.marks.clear();
        self.undone.clear();
        self.draft = None;
        self.tool = Tool::Select;
    }

    pub fn undo(&mut self) {
        if let Some(mark) = self.marks.pop() {
            self.undone.push(mark);
        }
    }

    pub fn redo(&mut self) {
        if let Some(mark) = self.undone.pop() {
            self.marks.push(mark);
        }
    }

    fn push(&mut self, mark: Mark) {
        self.marks.push(mark);
        self.undone.clear();
    }

    pub fn begin(&mut self, start: POINT, scale: f32) {
        let scale_px = |px: f32| (px * scale).round().max(1.0) as i32;
        let style = Style {
            color: COLORS[self.color],
            pixels: scale_px([2.0, 4.0, 7.0][self.size]),
        };
        self.draft = match self.tool {
            Tool::Rectangle | Tool::Ellipse | Tool::Arrow => Some(Mark::Shape {
                tool: self.tool,
                start,
                end: start,
                style,
            }),
            Tool::Pen => Some(Mark::Pen {
                points: vec![start],
                style,
            }),
            Tool::Mosaic => {
                let block = scale_px([9.0, 14.0, 21.0][self.size]);
                let mut cells = BTreeSet::new();
                add_mosaic_point(&mut cells, start, block);
                Some(Mark::Mosaic {
                    cells,
                    block,
                    last: start,
                })
            }
            Tool::Select | Tool::Text => None,
        };
    }

    pub fn update(&mut self, at: POINT) {
        match self.draft.as_mut() {
            Some(Mark::Shape { end, .. }) => *end = at,
            Some(Mark::Pen { points, .. }) if points.last() != Some(&at) => points.push(at),
            Some(Mark::Mosaic { cells, block, last }) => {
                let dx = at.x - last.x;
                let dy = at.y - last.y;
                let spacing = (*block / 2).max(1);
                let distance = dx.abs().max(dy.abs());
                let steps = ((distance + spacing - 1) / spacing).max(1);
                for i in 1..=steps {
                    add_mosaic_point(
                        cells,
                        POINT {
                            x: last.x + dx * i / steps,
                            y: last.y + dy * i / steps,
                        },
                        *block,
                    );
                }
                *last = at;
            }
            _ => {}
        }
    }

    pub fn finish(&mut self, at: POINT) {
        self.update(at);
        if let Some(mark) = self.draft.take() {
            if matches!(mark, Mark::Shape { start, end, .. } if start == end) {
                return;
            }
            self.push(mark);
        }
    }

    pub fn text_style(&self, scale: f32) -> Style {
        Style {
            color: COLORS[self.color],
            pixels: ([18.0, 26.0, 36.0][self.size] * scale).round().max(1.0) as i32,
        }
    }

    pub fn text(&mut self, position: POINT, text: &str, style: Style) {
        if !text.trim().is_empty() {
            self.push(Mark::Text {
                position,
                text: text.encode_utf16().collect(),
                style,
            });
        }
    }

    pub fn draw(
        &self,
        dc: HDC,
        screen: &CapturedScreen,
        selection: RECT,
        origin: POINT,
        preview: bool,
    ) {
        if self.marks.is_empty() && !(preview && self.draft.is_some()) {
            return;
        }
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return;
            }
            let clip = translate_rect(selection, origin);
            IntersectClipRect(dc, clip.left, clip.top, clip.right, clip.bottom);
            SetBkMode(dc, TRANSPARENT);
            SelectObject(dc, GetStockObject(NULL_BRUSH));
            for mark in &self.marks {
                draw_mark(dc, mark, screen, selection, origin);
            }
            if let Some(draft) = self.draft.as_ref().filter(|_| preview) {
                draw_mark(dc, draft, screen, selection, origin);
            }
            let _ = RestoreDC(dc, saved);
        }
    }
}

fn add_mosaic_point(cells: &mut BTreeSet<(i32, i32)>, point: POINT, block: i32) {
    let x = point.x.div_euclid(block);
    let y = point.y.div_euclid(block);
    for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
        cells.insert((x + dx, y + dy));
    }
}

pub(crate) fn color_ref(color: Rgba) -> COLORREF {
    COLORREF(color.r as u32 | (color.g as u32) << 8 | (color.b as u32) << 16)
}

fn translate(point: POINT, origin: POINT) -> POINT {
    POINT {
        x: point.x - origin.x,
        y: point.y - origin.y,
    }
}

fn translate_rect(rect: RECT, origin: POINT) -> RECT {
    RECT {
        left: rect.left - origin.x,
        top: rect.top - origin.y,
        right: rect.right - origin.x,
        bottom: rect.bottom - origin.y,
    }
}

unsafe fn with_pen(dc: HDC, style: Style, draw: impl FnOnce()) {
    let pen = CreatePen(PS_SOLID, style.pixels, color_ref(style.color));
    if !pen.is_invalid() {
        let old = SelectObject(dc, pen);
        draw();
        SelectObject(dc, old);
        let _ = DeleteObject(pen);
    }
}

unsafe fn fill(dc: HDC, rect: RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    if !brush.is_invalid() {
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush);
    }
}

unsafe fn draw_mark(dc: HDC, mark: &Mark, screen: &CapturedScreen, selection: RECT, origin: POINT) {
    match mark {
        Mark::Shape {
            tool,
            start,
            end,
            style,
        } => {
            let a = translate(*start, origin);
            let b = translate(*end, origin);
            let x = a.x.min(b.x);
            let y = a.y.min(b.y);
            let right = a.x.max(b.x) + 1;
            let bottom = a.y.max(b.y) + 1;
            with_pen(dc, *style, || match tool {
                Tool::Rectangle => {
                    let _ = Rectangle(dc, x, y, right, bottom);
                }
                Tool::Ellipse => {
                    let _ = Ellipse(dc, x, y, right, bottom);
                }
                Tool::Arrow => {
                    let dx = (b.x - a.x) as f32;
                    let dy = (b.y - a.y) as f32;
                    let length = dx.hypot(dy);
                    if length > 0.0 {
                        let head = (style.pixels as f32 * 3.6 + 7.0).min(length * 0.55);
                        let back_x = b.x as f32 - dx / length * head;
                        let back_y = b.y as f32 - dy / length * head;
                        let wing_x = dy / length * head * 0.49;
                        let wing_y = dx / length * head * 0.49;
                        let left = POINT {
                            x: (back_x + wing_x).round() as i32,
                            y: (back_y - wing_y).round() as i32,
                        };
                        let right = POINT {
                            x: (back_x - wing_x).round() as i32,
                            y: (back_y + wing_y).round() as i32,
                        };
                        let _ = Polyline(dc, &[a, b]);
                        let _ = Polyline(dc, &[left, b, right]);
                    }
                }
                _ => {}
            });
        }
        Mark::Pen { points, style } => {
            if points.len() == 1 {
                let point = translate(points[0], origin);
                let radius = style.pixels / 2;
                fill(
                    dc,
                    RECT {
                        left: point.x - radius,
                        top: point.y - radius,
                        right: point.x - radius + style.pixels,
                        bottom: point.y - radius + style.pixels,
                    },
                    color_ref(style.color),
                );
            } else {
                let points: Vec<_> = points.iter().map(|p| translate(*p, origin)).collect();
                with_pen(dc, *style, || {
                    let _ = Polyline(dc, &points);
                });
            }
        }
        Mark::Mosaic { cells, block, .. } => {
            for &(x, y) in cells {
                let rect = RECT {
                    left: (x * block).max(selection.left),
                    top: (y * block).max(selection.top),
                    right: ((x + 1) * block).min(selection.right),
                    bottom: ((y + 1) * block).min(selection.bottom),
                };
                if rect.left < rect.right && rect.top < rect.bottom {
                    fill(
                        dc,
                        translate_rect(rect, origin),
                        average_color(screen, rect),
                    );
                }
            }
        }
        Mark::Text {
            position,
            text,
            style,
        } => {
            let font = text_font(style.pixels);
            let old = SelectObject(dc, font);
            let mut bounds = translate_rect(
                RECT {
                    left: position.x,
                    top: position.y,
                    right: selection.right,
                    bottom: selection.bottom,
                },
                origin,
            );
            SetTextColor(dc, color_ref(style.color));
            let mut text = text.clone();
            DrawTextW(dc, &mut text, &mut bounds, DT_NOPREFIX | DT_EDITCONTROL);
            SelectObject(dc, old);
            let _ = DeleteObject(font);
        }
    }
}

fn average_color(screen: &CapturedScreen, rect: RECT) -> COLORREF {
    let mut sums = [0u32; 3];
    for y in rect.top..rect.bottom {
        let start = (y as usize * screen.width as usize + rect.left as usize) * 4;
        let end = start + (rect.right - rect.left) as usize * 4;
        for pixel in screen.bgra.pixels()[start..end].chunks_exact(4) {
            sums[0] += pixel[0] as u32;
            sums[1] += pixel[1] as u32;
            sums[2] += pixel[2] as u32;
        }
    }
    let count = ((rect.right - rect.left) * (rect.bottom - rect.top)) as u32;
    COLORREF((sums[2] / count) | (sums[1] / count) << 8 | (sums[0] / count) << 16)
}

pub(crate) fn text_font(pixels: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    create_ui_font("Microsoft YaHei UI", pixels, 600, false)
}
