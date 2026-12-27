//! All coordinates are relative to the central work area. Keep preferences
//! separate from the resolved frame so a temporary constraint is reversible.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::shell) enum Dock {
    #[default]
    Bottom,
    Left,
    Right,
    Floating,
    Window,
}

impl Dock {
    pub const ALL: [Self; 5] = [
        Self::Bottom,
        Self::Left,
        Self::Right,
        Self::Floating,
        Self::Window,
    ];
    pub const DOCKED: [Self; 4] = [Self::Bottom, Self::Left, Self::Right, Self::Floating];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Floating => "Floating",
            Self::Window => "Separate window",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Area {
    pub width: f32,
    pub height: f32,
    pub document_min: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(self) -> f32 {
        self.x + self.width
    }
    pub fn bottom(self) -> f32 {
        self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Layout {
    pub dock: Dock,
    last_dock: Dock,
    bottom: f32,
    left: f32,
    right: f32,
    // x and y are fractions of the free space on each axis.
    floating: Rect,
    pub window: Option<crate::desktop::Frame>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            dock: Dock::Bottom,
            last_dock: Dock::Bottom,
            bottom: 0.4,
            left: 0.5,
            right: 0.5,
            floating: Rect {
                x: 0.5,
                y: 0.5,
                width: 0.78,
                height: 0.52,
            },
            window: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Handle {
    Move,
    Edge(i8, i8),
}

impl Area {
    pub const MIN_WIDTH: f32 = 360.;
    pub const MIN_HEIGHT: f32 = 160.;
    pub fn sides(self) -> bool {
        self.width - self.document_min >= Self::MIN_WIDTH
    }
    pub fn effective(self, dock: Dock) -> Dock {
        if !self.sides() && matches!(dock, Dock::Left | Dock::Right) {
            Dock::Bottom
        } else {
            dock
        }
    }
    pub fn target(self, x: f32, y: f32) -> Dock {
        let edge = (self.width * 0.18).min(120.);
        if y > self.height - (self.height * 0.2).min(110.) {
            Dock::Bottom
        } else if self.sides() && x < edge {
            Dock::Left
        } else if self.sides() && x > self.width - edge {
            Dock::Right
        } else {
            Dock::Floating
        }
    }
}

impl Layout {
    pub fn frame(self, area: Area) -> Rect {
        let Area {
            width: w,
            height: h,
            document_min,
        } = area;
        match area.effective(self.dock) {
            Dock::Bottom => {
                let height = (h * self.bottom.clamp(0.25, 0.75))
                    .max(Area::MIN_HEIGHT)
                    .min((h - 168.).max(100.))
                    .min(h);
                Rect {
                    x: 0.,
                    y: h - height,
                    width: w,
                    height,
                }
            }
            dock @ (Dock::Left | Dock::Right) => {
                let left = dock == Dock::Left;
                let width = (w * if left { self.left } else { self.right })
                    .clamp(Area::MIN_WIDTH, w - document_min);
                Rect {
                    x: if left { 0. } else { w - width },
                    y: 0.,
                    width,
                    height: h,
                }
            }
            Dock::Floating => {
                let f = self.floating;
                let width = (w * f.width).max(Area::MIN_WIDTH).min(w);
                let height = (h * f.height).max(Area::MIN_HEIGHT).min(h);
                Rect {
                    x: f.x.clamp(0., 1.) * (w - width),
                    y: f.y.clamp(0., 1.) * (h - height),
                    width,
                    height,
                }
            }
            Dock::Window => Rect {
                x: 0.,
                y: 0.,
                width: w,
                height: h,
            },
        }
    }

    pub fn set_dock(&mut self, dock: Dock) {
        if self.dock != Dock::Window {
            self.last_dock = self.dock;
        }
        if dock != Dock::Window {
            self.last_dock = dock;
        }
        self.dock = dock;
    }

    pub fn last_dock(self) -> Dock {
        if self.last_dock == Dock::Window {
            Dock::Bottom
        } else {
            self.last_dock
        }
    }

    pub fn reset(&mut self, area: Area) {
        let defaults = Self::default();
        match area.effective(self.dock) {
            Dock::Bottom => self.bottom = defaults.bottom,
            Dock::Left => self.left = defaults.left,
            Dock::Right => self.right = defaults.right,
            Dock::Floating => self.floating = defaults.floating,
            Dock::Window => self.window = None,
        }
    }

    pub fn step(&mut self, area: Area, delta: f32) {
        let r = self.frame(area);
        match area.effective(self.dock) {
            Dock::Bottom => self.bottom = (r.height / area.height + delta).clamp(0.25, 0.75),
            Dock::Left => self.left = (r.width / area.width + delta).clamp(0., 1.),
            Dock::Right => self.right = (r.width / area.width + delta).clamp(0., 1.),
            Dock::Floating => {
                self.floating.width = (r.width / area.width + delta).clamp(0., 1.);
                self.floating.height = (r.height / area.height + delta).clamp(0., 1.);
            }
            Dock::Window => {}
        }
    }

    pub fn move_to(&mut self, area: Area, x: f32, y: f32) {
        self.set_dock(Dock::Floating);
        let r = self.frame(area);
        self.floating.x = (x / (area.width - r.width).max(1.)).clamp(0., 1.);
        self.floating.y = (y / (area.height - r.height).max(1.)).clamp(0., 1.);
    }

    pub fn resize(&mut self, area: Area, handle: Handle, dx: f32, dy: f32) {
        let Handle::Edge(h, v) = handle else {
            return;
        };
        let r = self.frame(area);
        match area.effective(self.dock) {
            Dock::Bottom => self.bottom = ((r.height - dy) / area.height).clamp(0.25, 0.75),
            Dock::Left => self.left = ((r.width + dx) / area.width).clamp(0., 1.),
            Dock::Right => self.right = ((r.width - dx) / area.width).clamp(0., 1.),
            Dock::Floating => {
                let mut x = r.x;
                let mut y = r.y;
                let mut right = r.right();
                let mut bottom = r.bottom();
                if h < 0 {
                    x = (x + dx).clamp(0., (right - Area::MIN_WIDTH).max(0.));
                }
                if h > 0 {
                    right = (right + dx).clamp((x + Area::MIN_WIDTH).min(area.width), area.width);
                }
                if v < 0 {
                    y = (y + dy).clamp(0., (bottom - Area::MIN_HEIGHT).max(0.));
                }
                if v > 0 {
                    bottom =
                        (bottom + dy).clamp((y + Area::MIN_HEIGHT).min(area.height), area.height);
                }
                if h != 0 {
                    self.floating.width = (right - x) / area.width;
                }
                if v != 0 {
                    self.floating.height = (bottom - y) / area.height;
                }
                self.move_to(area, x, y);
            }
            Dock::Window => {}
        }
    }
}

impl Layout {
    pub(super) fn apply_profile(&mut self, profile: Self) {
        self.set_dock(profile.dock);
        match profile.dock {
            Dock::Left => self.left = profile.left,
            Dock::Right => self.right = profile.right,
            Dock::Bottom => self.bottom = profile.bottom,
            Dock::Floating => self.floating = profile.floating,
            Dock::Window => {
                if profile.window.is_some() {
                    self.window = profile.window;
                }
            }
        }
    }
}
