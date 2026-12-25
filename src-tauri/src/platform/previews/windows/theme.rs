use windows::Win32::Foundation::COLORREF;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

#[derive(Clone, Copy)]
pub(super) struct Theme {
    pub surface: COLORREF,
    pub border: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub selected: COLORREF,
    pub selected_border: COLORREF,
    pub hover: COLORREF,
    pub hover_border: COLORREF,
    pub chevron: COLORREF,
    pub scrollbar_thumb: COLORREF,
    pub scrollbar_hover: COLORREF,
    pub scrollbar_active: COLORREF,
    pub scrollbar_btn_hover: COLORREF,
}

impl Theme {
    pub(super) fn for_preview(background: Option<COLORREF>, text: Option<COLORREF>) -> Self {
        let background = background.unwrap_or(color(255, 255, 255));
        // Explorer can supply a white host background even in dark app mode.
        let dark = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
            .map(|light| light == 0)
            .unwrap_or_else(|_| is_dark_color(background));
        let mut theme = Self::from_dark(dark || is_dark_color(background));
        if !dark {
            theme.surface = background;
        }
        if let Some(text) = text.filter(|text| is_dark_color(*text) != is_dark_color(theme.surface))
        {
            theme.text = text;
        }
        theme
    }

    pub(super) fn from_dark(dark: bool) -> Self {
        if dark {
            Self {
                surface: color(32, 32, 32),
                border: color(50, 50, 50),
                text: color(240, 240, 240),
                muted: color(150, 150, 150),
                selected: color(38, 50, 66),
                selected_border: color(65, 85, 115),
                hover: color(45, 48, 52),
                hover_border: color(60, 64, 70),
                chevron: color(160, 160, 160),
                scrollbar_thumb: color(85, 85, 85),
                scrollbar_hover: color(110, 110, 110),
                scrollbar_active: color(140, 140, 140),
                scrollbar_btn_hover: color(56, 56, 56),
            }
        } else {
            Self {
                surface: color(255, 255, 255),
                border: color(229, 229, 229),
                text: color(26, 26, 26),
                muted: color(112, 112, 112),
                selected: color(204, 232, 255),
                selected_border: color(153, 209, 255),
                hover: color(232, 243, 253),
                hover_border: color(205, 228, 247),
                chevron: color(112, 112, 112),
                scrollbar_thumb: color(195, 195, 195),
                scrollbar_hover: color(165, 165, 165),
                scrollbar_active: color(135, 135, 135),
                scrollbar_btn_hover: color(225, 225, 225),
            }
        }
    }
}

pub(super) const fn color(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | ((green as u32) << 8) | ((blue as u32) << 16))
}

pub(super) fn is_dark_color(color: COLORREF) -> bool {
    (color.0 & 0xff) + ((color.0 >> 8) & 0xff) + ((color.0 >> 16) & 0xff) < 384
}

pub(super) fn css_color(color: COLORREF) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        color.0 & 0xff,
        (color.0 >> 8) & 0xff,
        (color.0 >> 16) & 0xff
    )
}

pub(super) fn rgba(color: COLORREF) -> (u8, u8, u8, u8) {
    (
        (color.0 & 0xff) as u8,
        ((color.0 >> 8) & 0xff) as u8,
        ((color.0 >> 16) & 0xff) as u8,
        255,
    )
}

pub(super) fn foreground(color: COLORREF) -> &'static str {
    if is_dark_color(color) {
        "#eeeeee"
    } else {
        "#202020"
    }
}

pub(super) fn foreground_colorref(color: COLORREF) -> COLORREF {
    if is_dark_color(color) {
        self::color(0xee, 0xee, 0xee)
    } else {
        self::color(0x20, 0x20, 0x20)
    }
}
