//! Minecraft text colors and styles. Port of `mcdreforged/minecraft/rtext/style.py`.

const RESET_ALL: &str = "\x1b[0m";

struct ClassicColor {
    color: RColor,
    name: &'static str,
    rgb: u32,
    mc_code: &'static str,
    console_code: &'static str,
}

/// Minecraft text colors: the 16 classic colors, `reset`, and RGB colors (Minecraft 1.16+)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RColor {
    Black,
    DarkBlue,
    DarkGreen,
    DarkAqua,
    DarkRed,
    DarkPurple,
    Gold,
    Gray,
    DarkGray,
    Blue,
    Green,
    Aqua,
    Red,
    LightPurple,
    Yellow,
    White,
    Reset,
    /// A color in 0xRRGGBB format
    Rgb(u32),
}

/// In upstream registration order. The console codes are the colorama ones upstream uses
const CLASSIC_COLORS: [ClassicColor; 17] = {
    const fn c(color: RColor, name: &'static str, rgb: u32, mc_code: &'static str, console_code: &'static str) -> ClassicColor {
        ClassicColor { color, name, rgb, mc_code, console_code }
    }
    [
        c(RColor::Black, "black", 0x000000, "§0", "\x1b[30m"),
        c(RColor::DarkBlue, "dark_blue", 0x0000AA, "§1", "\x1b[34m"),
        c(RColor::DarkGreen, "dark_green", 0x00AA00, "§2", "\x1b[32m"),
        c(RColor::DarkAqua, "dark_aqua", 0x00AAAA, "§3", "\x1b[36m"),
        c(RColor::DarkRed, "dark_red", 0xAA0000, "§4", "\x1b[31m"),
        c(RColor::DarkPurple, "dark_purple", 0xAA00AA, "§5", "\x1b[35m"),
        c(RColor::Gold, "gold", 0xFFAA00, "§6", "\x1b[33m"),
        c(RColor::Gray, "gray", 0xAAAAAA, "§7", "\x1b[37m\x1b[2m"),
        c(RColor::DarkGray, "dark_gray", 0x555555, "§8", "\x1b[37m\x1b[2m"),
        c(RColor::Blue, "blue", 0x5555FF, "§9", "\x1b[94m"),
        c(RColor::Green, "green", 0x55FF55, "§a", "\x1b[92m"),
        c(RColor::Aqua, "aqua", 0x55FFFF, "§b", "\x1b[96m"),
        c(RColor::Red, "red", 0xFF5555, "§c", "\x1b[91m"),
        c(RColor::LightPurple, "light_purple", 0xFF55FF, "§d", "\x1b[95m"),
        c(RColor::Yellow, "yellow", 0xFFFF55, "§e", "\x1b[93m"),
        c(RColor::White, "white", 0xFFFFFF, "§f", "\x1b[37m"),
        // default text color is white, so use 0xFFFFFF
        c(RColor::Reset, "reset", 0xFFFFFF, "§r", RESET_ALL),
    ]
};

impl RColor {
    fn classic(self) -> Option<&'static ClassicColor> {
        CLASSIC_COLORS.iter().find(|c| c.color == self)
    }

    /// All classic colors, `reset` included
    pub fn classic_colors() -> impl Iterator<Item = RColor> {
        CLASSIC_COLORS.iter().map(|c| c.color)
    }

    pub fn is_classic(self) -> bool {
        !matches!(self, Self::Rgb(_))
    }

    /// Its value in Minecraft text component, e.g. `"red"`, `"#00AAFF"`
    pub fn name(self) -> String {
        match self {
            Self::Rgb(code) => format!("#{code:06X}"),
            _ => self.classic().unwrap().name.to_string(),
        }
    }

    /// Create a color from the `color` field in Minecraft text component, e.g. `"red"`, `"blue"`, `"#00AAFF"`
    pub fn from_mc_value(value: &str) -> Result<Self, String> {
        match CLASSIC_COLORS.iter().find(|c| c.name == value) {
            Some(c) => Ok(c.color),
            None => Self::from_code(value),
        }
    }

    /// Create an RGB color from a str like `"RRGGBB"`, `"0xRRGGBB"` or `"#RRGGBB"`
    pub fn from_code(rgb_code: &str) -> Result<Self, String> {
        let hex = rgb_code.strip_prefix("0x").unwrap_or(rgb_code);
        let hex = hex.strip_prefix('#').unwrap_or(hex);
        u32::from_str_radix(hex, 16).map(Self::Rgb).map_err(|_| format!("Invalid rgb code {rgb_code:?}"))
    }

    pub fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self::Rgb(((red as u32) << 16) | ((green as u32) << 8) | blue as u32)
    }

    /// The color in 0xRRGGBB format
    pub fn rgb_code(self) -> u32 {
        match self {
            Self::Rgb(code) => code,
            _ => self.classic().unwrap().rgb,
        }
    }

    pub fn r(self) -> u32 {
        (self.rgb_code() >> 16) & 0xFF
    }

    pub fn g(self) -> u32 {
        (self.rgb_code() >> 8) & 0xFF
    }

    pub fn b(self) -> u32 {
        self.rgb_code() & 0xFF
    }

    /// Converts to the RGB color with the exact same color
    pub fn to_rgb(self) -> Self {
        Self::Rgb(self.rgb_code())
    }

    /// Converts to the classic color with the closest Euclidean distance in the RGB color space (`reset` is never chosen)
    pub fn to_classic(self) -> Self {
        if self.is_classic() {
            return self;
        }
        let distance = |c: &&ClassicColor| {
            let d = |a: u32, b: u32| (a as i64 - b as i64).pow(2);
            let other = RColor::Rgb(c.rgb);
            d(self.r(), other.r()) + d(self.g(), other.g()) + d(self.b(), other.b())
        };
        // min_by_key returns the first minimum, like upstream's strict "<" scan
        CLASSIC_COLORS.iter().filter(|c| c.color != Self::Reset).min_by_key(distance).unwrap().color
    }

    /// Its "§"-prefixed formatting code in Minecraft. RGB colors use the closest classic color
    pub fn mc_code(self) -> &'static str {
        self.to_classic().classic().unwrap().mc_code
    }

    /// Its ANSI escape code in console. RGB colors use the closest classic color
    pub fn console_code(self) -> &'static str {
        self.to_classic().classic().unwrap().console_code
    }
}

/// Minecraft text styles
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RStyle {
    Bold,
    Italic,
    Underlined,
    Strikethrough,
    Obfuscated,
}

impl RStyle {
    pub const ALL: [RStyle; 5] = [Self::Bold, Self::Italic, Self::Underlined, Self::Strikethrough, Self::Obfuscated];

    pub fn name(self) -> &'static str {
        match self {
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underlined => "underlined",
            Self::Strikethrough => "strikethrough",
            Self::Obfuscated => "obfuscated",
        }
    }

    pub fn mc_code(self) -> &'static str {
        match self {
            Self::Bold => "§l",
            Self::Italic => "§o",
            Self::Underlined => "§n",
            Self::Strikethrough => "§m",
            Self::Obfuscated => "§k",
        }
    }

    /// Might be an empty str if there's no appropriate code
    pub fn console_code(self) -> &'static str {
        match self {
            Self::Bold => "\x1b[1m",
            _ => "",
        }
    }
}

pub(crate) const CONSOLE_RESET_ALL: &str = RESET_ALL;

/// Port of `tests/rtext/test_rstyle.py`
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_create() {
        assert_eq!(RColor::Blue, RColor::from_mc_value("blue").unwrap());
        assert_eq!(RColor::Yellow, RColor::from_mc_value("yellow").unwrap());
        assert_eq!(RColor::Reset, RColor::from_mc_value("reset").unwrap());
        assert_eq!(RColor::Rgb(0x1579AF), RColor::from_mc_value("#1579AF").unwrap());
        assert_eq!(RColor::Rgb(0x1579AF), RColor::from_mc_value("1579AF").unwrap());
        assert!(RColor::from_mc_value("not_a_color").is_err());
    }

    #[test]
    fn rgb_value() {
        let color = RColor::Blue; // blue rgb hex: 0x5555FF
        assert!(color.is_classic());
        assert_eq!((0x55, 0x55, 0xFF), (color.r(), color.g(), color.b()));

        let color = RColor::from_mc_value("#1234FC").unwrap();
        assert!(!color.is_classic());
        assert_eq!((0x12, 0x34, 0xFC), (color.r(), color.g(), color.b()));
        assert_eq!("#1234FC", color.name());
    }

    #[test]
    fn rgb_convert() {
        let color = RColor::from_mc_value("#545454").unwrap();
        assert_eq!(RColor::DarkGray, color.to_classic());
        assert_eq!(RColor::Rgb(0x555555), RColor::DarkGray.to_rgb());
    }

    #[test]
    fn classic_fields() {
        assert_eq!("blue", RColor::Blue.name());
        assert!(RColor::Blue.mc_code().starts_with('§'));
        assert!(RColor::Blue.console_code().starts_with('\x1b'));

        assert_eq!("bold", RStyle::Bold.name());
        assert!(RStyle::Bold.mc_code().starts_with('§'));
        assert!(RStyle::Bold.console_code().starts_with('\x1b'));
    }
}
