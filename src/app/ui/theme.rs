use egui::Color32;

// Separate bright foreground details from filled controls with white text.
const LIME: Color32 = Color32::from_rgb(0x76, 0xf2, 0x42);

#[derive(Clone, Copy)]
pub struct Theme {
    pub background: Color32,
    pub accent: Color32,
    pub highlight: Color32,
    pub text: Color32,
    pub text_bright: Color32,
}

impl Theme {
    pub(crate) fn dark() -> Self {
        Self {
            background: Color32::from_rgb(0x0b, 0x12, 0x10),
            accent: Color32::from_rgb(0x18, 0x70, 0x32),
            highlight: LIME,
            text: Color32::from_rgb(0xd8, 0xd8, 0xdd),
            text_bright: Color32::from_rgb(0xf7, 0xf7, 0xf9),
        }
    }

    pub(crate) fn error() -> Self {
        Self {
            background: Color32::from_rgb(0x21, 0x0c, 0x0f),
            accent: Color32::from_rgb(0xa2, 0x30, 0x27),
            highlight: Color32::from_rgb(0xff, 0x87, 0x79),
            text: Color32::from_rgb(0xea, 0xbc, 0xb7),
            text_bright: Color32::from_rgb(0xff, 0xea, 0xe0),
        }
    }
}
