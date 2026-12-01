use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, HDC, HFONT, TRANSPARENT,
};

use crate::annotation::{Editor, Tool, COLORS};
use crate::ui_draw::{Canvas, Rgba};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Tool(Tool),
    Undo,
    Redo,
    Color(usize),
    Size(usize),
}

impl Action {
    fn enabled(self, editor: &Editor) -> bool {
        match self {
            Self::Undo => editor.can_undo(),
            Self::Redo => editor.can_redo(),
            _ => true,
        }
    }

    fn selected(self, editor: &Editor) -> bool {
        match self {
            Self::Tool(tool) => tool == editor.tool,
            Self::Color(index) => index == editor.color,
            Self::Size(index) => index == editor.size,
            _ => false,
        }
    }

    pub fn apply(self, editor: &mut Editor) {
        match self {
            Self::Tool(tool) => editor.tool = tool,
            Self::Undo => editor.undo(),
            Self::Redo => editor.redo(),
            Self::Color(index) => editor.color = index,
            Self::Size(index) => editor.size = index,
        }
    }
}

struct Button {
    action: Action,
    label: &'static str,
    bounds: RECT,
}

#[derive(Default)]
pub struct EditBar {
    bounds: RECT,
    buttons: Vec<Button>,
    hovered: Option<Action>,
    focused: Option<usize>,
}

impl EditBar {
    pub fn height(scale: f32) -> i32 {
        px(scale, 36) * 2 + px(scale, 15)
    }

    pub fn layout(&mut self, screen_width: i32, right: i32, top: i32, scale: f32) {
        let pad = px(scale, 5);
        let gap = px(scale, 3);
        let height = px(scale, 36);
        let width = px(scale, 52).min(((screen_width - pad * 4 - gap * 8) / 9).max(1));
        let total = pad * 2 + 9 * width + 8 * gap;
        let left = (right - total).clamp(pad, (screen_width - total - pad).max(pad));
        self.bounds = RECT {
            left,
            top,
            right: left + total,
            bottom: top + Self::height(scale),
        };
        self.buttons.clear();
        let mut x = left + pad;
        for (action, label) in Tool::ALL
            .into_iter()
            .map(|(tool, label)| (Action::Tool(tool), label))
            .chain([(Action::Undo, "撤销"), (Action::Redo, "重做")])
        {
            self.buttons.push(Button {
                action,
                label,
                bounds: rect(x, top + pad, width, height),
            });
            x += width + gap;
        }
        let y = top + pad + height + px(scale, 5);
        let small = px(scale, 32).min(((total - pad * 2 - gap * 10) / 10).max(1));
        let mut x = left + pad;
        for color in 0..COLORS.len() {
            self.buttons.push(Button {
                action: Action::Color(color),
                label: "",
                bounds: rect(x, y, small, height),
            });
            x += small + gap;
        }
        x += gap;
        for (index, label) in ["细", "中", "粗"].into_iter().enumerate() {
            self.buttons.push(Button {
                action: Action::Size(index),
                label,
                bounds: rect(x, y, small, height),
            });
            x += small + gap;
        }
        self.hovered = None;
        self.focused = None;
    }

    pub fn hide(&mut self) {
        self.buttons.clear();
        self.hovered = None;
        self.focused = None;
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Action> {
        self.buttons
            .iter()
            .find(|button| contains(button.bounds, x, y))
            .map(|button| button.action)
    }

    pub fn covers(&self, x: i32, y: i32) -> bool {
        !self.buttons.is_empty() && contains(self.bounds, x, y)
    }

    pub fn hover(&mut self, x: i32, y: i32) -> bool {
        let hover = self.hit(x, y);
        if hover == self.hovered {
            return false;
        }
        self.hovered = hover;
        true
    }

    pub fn clear_focus(&mut self) {
        self.focused = None;
    }

    pub fn focus_next(&mut self, backwards: bool, editor: &Editor) {
        let len = self.buttons.len();
        if len == 0 {
            return;
        }
        let direction = if backwards { len - 1 } else { 1 };
        let start = self.focused.unwrap_or(if backwards { 0 } else { len - 1 });
        self.focused = (1..=len)
            .map(|step| (start + step * direction) % len)
            .find(|&index| self.buttons[index].action.enabled(editor));
    }

    pub fn focused_action(&self, editor: &Editor) -> Option<Action> {
        let action = self.buttons.get(self.focused?)?.action;
        action.enabled(editor).then_some(action)
    }

    pub fn paint(&self, canvas: &mut Canvas<'_>, editor: &Editor, scale: f32) {
        if self.buttons.is_empty() {
            return;
        }
        let bounds = self.bounds;
        let panel = (
            (bounds.right - bounds.left) as f32,
            (bounds.bottom - bounds.top) as f32,
        );
        let radius = 9.0 * scale;
        let x = bounds.left as f32;
        let y = bounds.top as f32;
        canvas.draw_soft_shadow(
            x,
            y,
            panel.0,
            panel.1,
            radius,
            3.0 * scale,
            8.0 * scale,
            0.45,
        );
        canvas.fill_round_rect(x, y, panel.0, panel.1, radius, Rgba::rgb(22, 25, 30));
        canvas.stroke_round_rect(x, y, panel.0, panel.1, radius, 1.0, Rgba::rgb(64, 70, 79));
        for (index, button) in self.buttons.iter().enumerate() {
            let r = button.bounds;
            let (x, y, w, h) = (
                r.left as f32,
                r.top as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
            );
            let selected = button.action.selected(editor);
            let focused = self.focused == Some(index);
            if selected || (button.action.enabled(editor) && self.hovered == Some(button.action)) {
                let bg = if selected {
                    Rgba::rgb(21, 76, 57)
                } else {
                    Rgba::rgb(55, 60, 70)
                };
                canvas.fill_round_rect(x, y, w, h, 5.0 * scale, bg);
            }
            if selected || focused {
                let border = if focused {
                    Rgba::rgb(235, 244, 255)
                } else {
                    Rgba::rgb(80, 211, 151)
                };
                canvas.stroke_round_rect(
                    x + 1.0,
                    y + 1.0,
                    w - 2.0,
                    h - 2.0,
                    5.0 * scale,
                    1.3 * scale,
                    border,
                );
            }
            if let Action::Color(color) = button.action {
                let r = (7.0 * scale).min(w * 0.32);
                canvas.fill_circle(x + w * 0.5, y + h * 0.5, r + 1.0, Rgba::rgb(132, 140, 152));
                canvas.fill_circle(x + w * 0.5, y + h * 0.5, r, COLORS[color]);
            }
        }
    }

    pub fn draw_labels(&self, dc: HDC, font: HFONT, editor: &Editor) {
        if self.buttons.is_empty() {
            return;
        }
        unsafe {
            let old = SelectObject(dc, font);
            SetBkMode(dc, TRANSPARENT);
            for button in self
                .buttons
                .iter()
                .filter(|button| !button.label.is_empty())
            {
                let mut text: Vec<_> = button.label.encode_utf16().collect();
                let mut bounds = button.bounds;
                SetTextColor(
                    dc,
                    if button.action.enabled(editor) {
                        COLORREF(0x00f6f6f7)
                    } else {
                        COLORREF(0x0092939b)
                    },
                );
                DrawTextW(
                    dc,
                    &mut text,
                    &mut bounds,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            SelectObject(dc, old);
        }
    }
}

fn px(scale: f32, value: i32) -> i32 {
    (scale * value as f32).round().max(1.0) as i32
}

fn rect(left: i32, top: i32, w: i32, h: i32) -> RECT {
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

fn contains(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}
