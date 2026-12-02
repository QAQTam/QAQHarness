use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSupport {
    TrueColor,
    Ansi256,
    Ansi16,
}

impl ColorSupport {
    pub fn detect() -> Self {
        if let Ok(value) = std::env::var("QAQH_COLOR") {
            match value.trim().to_ascii_lowercase().as_str() {
                "truecolor" | "24bit" => return Self::TrueColor,
                "256" => return Self::Ansi256,
                "16" | "basic" => return Self::Ansi16,
                _ => {}
            }
        }
        if std::env::var_os("NO_COLOR").is_some() {
            return Self::Ansi16;
        }
        match std::env::var("COLORTERM")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "truecolor" | "24bit" => return Self::TrueColor,
            _ => {}
        }
        if std::env::var("TERM_PROGRAM")
            .map(|value| value.contains("Windows_Terminal") || value.contains("vscode"))
            .unwrap_or(false)
        {
            return Self::TrueColor;
        }
        if cfg!(windows) {
            Self::TrueColor
        } else {
            Self::Ansi256
        }
    }

    fn resolve(self, rgb: (u8, u8, u8), ansi256: u8, ansi16: Color) -> Color {
        match self {
            Self::TrueColor => Color::Rgb(rgb.0, rgb.1, rgb.2),
            Self::Ansi256 => Color::Indexed(ansi256),
            Self::Ansi16 => ansi16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub base: Color,
    pub panel: Color,
    pub border: Color,
    pub border_active: Color,
    pub text: Color,
    pub text_dim: Color,
    pub user: Color,
    pub assistant: Color,
    pub thinking: Color,
    pub tool: Color,
    pub system: Color,
    pub error: Color,
    pub success: Color,
    pub running: Color,
    pub warning: Color,
    pub composer_bg: Color,
    pub selection: Color,
    pub code: Color,
}

impl Theme {
    pub fn dark(support: ColorSupport) -> Self {
        Self {
            base: support.resolve((11, 13, 16), 232, Color::Black),
            panel: support.resolve((21, 25, 34), 234, Color::Black),
            border: support.resolve((46, 52, 64), 236, Color::DarkGray),
            border_active: support.resolve((76, 86, 106), 240, Color::Gray),
            text: support.resolve((230, 233, 239), 255, Color::White),
            text_dim: support.resolve((123, 132, 148), 244, Color::DarkGray),
            user: support.resolve((216, 222, 233), 253, Color::White),
            assistant: support.resolve((180, 142, 173), 139, Color::Magenta),
            thinking: support.resolve((140, 146, 168), 103, Color::DarkGray),
            tool: support.resolve((143, 188, 187), 109, Color::Cyan),
            system: support.resolve((129, 161, 193), 110, Color::Blue),
            error: support.resolve((191, 97, 106), 131, Color::Red),
            success: support.resolve((163, 190, 140), 108, Color::Green),
            running: support.resolve((136, 192, 208), 110, Color::Cyan),
            warning: support.resolve((235, 203, 139), 180, Color::Yellow),
            composer_bg: support.resolve((32, 30, 26), 235, Color::Black),
            selection: support.resolve((59, 66, 82), 237, Color::DarkGray),
            code: support.resolve((229, 192, 123), 180, Color::Yellow),
        }
    }

    pub fn light(support: ColorSupport) -> Self {
        Self {
            base: support.resolve((247, 248, 250), 255, Color::White),
            panel: support.resolve((238, 241, 245), 254, Color::White),
            border: support.resolve((203, 213, 225), 250, Color::Gray),
            border_active: support.resolve((148, 163, 184), 246, Color::DarkGray),
            text: support.resolve((31, 41, 55), 234, Color::Black),
            text_dim: support.resolve((107, 114, 128), 243, Color::DarkGray),
            user: support.resolve((17, 24, 39), 232, Color::Black),
            assistant: support.resolve((124, 58, 237), 92, Color::Magenta),
            thinking: support.resolve((109, 114, 128), 243, Color::DarkGray),
            tool: support.resolve((15, 118, 110), 30, Color::Cyan),
            system: support.resolve((37, 99, 235), 26, Color::Blue),
            error: support.resolve((220, 38, 38), 160, Color::Red),
            success: support.resolve((22, 163, 74), 34, Color::Green),
            running: support.resolve((8, 145, 178), 31, Color::Cyan),
            warning: support.resolve((180, 83, 9), 130, Color::Yellow),
            composer_bg: support.resolve((233, 237, 242), 253, Color::White),
            selection: support.resolve((221, 227, 235), 252, Color::Gray),
            code: support.resolve((161, 98, 7), 94, Color::Yellow),
        }
    }

    pub fn resolve() -> Self {
        let support = ColorSupport::detect();
        match std::env::var("QAQH_THEME")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "day" | "light" | "qaqh-day" => Self::light(support),
            _ => Self::dark(support),
        }
    }

    pub fn label_style(&self) -> Style {
        Style::default().fg(self.text_dim).add_modifier(Modifier::BOLD)
    }

    pub fn frame_style(&self) -> Style {
        Style::default().fg(self.border)
    }
}