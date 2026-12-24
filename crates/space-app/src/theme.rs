use gpui::{Hsla, Rgba, rgb, rgba};
use space_core::layout::ItemKind;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug)]
pub struct AppleTheme {
    pub spacing: f32,
    pub mode: ThemeMode,
    pub window_bg: Rgba,
    pub sidebar_bg: Rgba,
    pub toolbar_bg: Rgba,
    pub card_bg: Rgba,
    pub card_muted: Rgba,
    pub button_bg: Rgba,
    pub primary_bg: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub text_tertiary: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub success: Rgba,
    pub success_soft: Rgba,
    pub warning: Rgba,
    pub warning_soft: Rgba,
    pub danger: Rgba,
    pub danger_soft: Rgba,
}

impl AppleTheme {
    pub fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            spacing: 5.,
            window_bg: rgb(0xffffff),
            sidebar_bg: rgb(0xf5f5f7),
            toolbar_bg: rgb(0xfbfbfd),
            card_bg: rgb(0xffffff),
            card_muted: rgb(0xf0f0f4),
            button_bg: rgb(0xededf2),
            primary_bg: rgb(0x0071e3),
            border: rgba(0x00000010),
            border_strong: rgba(0x0000001c),
            text: rgb(0x1d1d1f),
            text_secondary: rgb(0x636366),
            text_tertiary: rgb(0x8e8e93),
            accent: rgb(0x0071e3),
            accent_soft: rgba(0x0071e318),
            success: rgb(0x248a3d),
            success_soft: rgba(0x34c75920),
            warning: rgb(0xb25000),
            warning_soft: rgba(0xff950020),
            danger: rgb(0xd70015),
            danger_soft: rgba(0xff3b301c),
        }
    }

    pub fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            spacing: 5.,
            window_bg: rgb(0x1c1c1e),
            sidebar_bg: rgb(0x232326),
            toolbar_bg: rgb(0x202023),
            card_bg: rgb(0x2c2c2e),
            card_muted: rgb(0x36363a),
            button_bg: rgb(0x36363a),
            primary_bg: rgb(0x0a84ff),
            border: rgba(0xffffff12),
            border_strong: rgba(0xffffff22),
            text: rgb(0xf5f5f7),
            text_secondary: rgb(0xaeaeb2),
            text_tertiary: rgb(0x8e8e93),
            accent: rgb(0x409cff),
            accent_soft: rgba(0x0a84ff2c),
            success: rgb(0x30d158),
            success_soft: rgba(0x30d15826),
            warning: rgb(0xff9f0a),
            warning_soft: rgba(0xff9f0a26),
            danger: rgb(0xff453a),
            danger_soft: rgba(0xff453a26),
        }
    }

    pub fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    pub fn quota_health_color(&self, ratio: Option<f32>) -> Rgba {
        match ratio {
            Some(r) if r < 0.10 => self.danger,
            Some(r) if r < 0.30 => self.warning,
            Some(_) => self.success,
            None => self.text_tertiary,
        }
    }

    /// DaisyDisk / Apple Storage inspired soft, low-fatigue treemap colors.
    pub fn treemap_fill(&self, kind: ItemKind, section: u16, depth: u16) -> Hsla {
        match kind {
            ItemKind::Free => match self.mode {
                ThemeMode::Light => Hsla {
                    h: 0.40,
                    s: 0.28,
                    l: 0.91,
                    a: 1.0,
                },
                ThemeMode::Dark => Hsla {
                    h: 0.40,
                    s: 0.22,
                    l: 0.22,
                    a: 1.0,
                },
            },
            ItemKind::Unknown => match self.mode {
                ThemeMode::Light => Hsla {
                    h: 0.62,
                    s: 0.08,
                    l: 0.87,
                    a: 1.0,
                },
                ThemeMode::Dark => Hsla {
                    h: 0.62,
                    s: 0.08,
                    l: 0.25,
                    a: 1.0,
                },
            },
            ItemKind::Group => match self.mode {
                ThemeMode::Light => Hsla {
                    h: 0.60,
                    s: 0.06,
                    l: 0.90,
                    a: 1.0,
                },
                ThemeMode::Dark => Hsla {
                    h: 0.60,
                    s: 0.06,
                    l: 0.27,
                    a: 1.0,
                },
            },
            ItemKind::DirOpen | ItemKind::DirClosed | ItemKind::File => {
                // 8 harmonious Apple-inspired hues (blue, teal, indigo, mint, amber, coral, purple, cyan)
                const HUES: [f32; 8] = [0.59, 0.51, 0.67, 0.43, 0.09, 0.98, 0.77, 0.55];
                let h = HUES[(section as usize) % HUES.len()];
                let d = (depth.saturating_sub(1) as f32).min(5.0);
                match (self.mode, kind) {
                    (ThemeMode::Light, ItemKind::DirOpen) => Hsla {
                        h,
                        s: (0.42 - d * 0.04).max(0.18),
                        l: (0.93 - d * 0.025).max(0.80),
                        a: 1.0,
                    },
                    (ThemeMode::Light, ItemKind::DirClosed) => Hsla {
                        h,
                        s: 0.48,
                        l: (0.85 - d * 0.02).max(0.74),
                        a: 1.0,
                    },
                    (ThemeMode::Light, ItemKind::File) => Hsla {
                        h,
                        s: 0.54,
                        l: (0.80 - d * 0.02).max(0.68),
                        a: 1.0,
                    },
                    (ThemeMode::Dark, ItemKind::DirOpen) => Hsla {
                        h,
                        s: (0.34 - d * 0.03).max(0.16),
                        l: (0.21 + d * 0.025).min(0.33),
                        a: 1.0,
                    },
                    (ThemeMode::Dark, ItemKind::DirClosed) => Hsla {
                        h,
                        s: 0.42,
                        l: (0.29 + d * 0.02).min(0.40),
                        a: 1.0,
                    },
                    (ThemeMode::Dark, ItemKind::File) => Hsla {
                        h,
                        s: 0.48,
                        l: (0.34 + d * 0.02).min(0.45),
                        a: 1.0,
                    },
                    _ => unreachable!(),
                }
            }
        }
    }

    pub fn treemap_border(&self, kind: ItemKind) -> Hsla {
        match (self.mode, kind) {
            (ThemeMode::Light, ItemKind::DirOpen) => Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.0,
                a: 0.11,
            },
            (ThemeMode::Light, _) => Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.0,
                a: 0.08,
            },
            (ThemeMode::Dark, ItemKind::DirOpen) => Hsla {
                h: 0.0,
                s: 0.0,
                l: 1.0,
                a: 0.14,
            },
            (ThemeMode::Dark, _) => Hsla {
                h: 0.0,
                s: 0.0,
                l: 1.0,
                a: 0.09,
            },
        }
    }

    pub fn treemap_label_color(&self, kind: ItemKind) -> Hsla {
        match (self.mode, kind) {
            (ThemeMode::Light, ItemKind::Free | ItemKind::Unknown | ItemKind::Group) => {
                self.text_secondary.into()
            }
            (ThemeMode::Light, _) => self.text.into(),
            (ThemeMode::Dark, ItemKind::Free | ItemKind::Unknown | ItemKind::Group) => {
                self.text_secondary.into()
            }
            (ThemeMode::Dark, _) => self.text.into(),
        }
    }
}
