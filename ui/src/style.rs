//! Elements' styles, as JS gives them (`style={{ … }}`): CSS's flexbox and box model in camelCase,
//! lengths in pixels or as `"50%"` or `"auto"`, colours as CSS hex (`"#rgb"`, `"#rrggbb"`,
//! `"#rrggbbaa"`) or the theme's names ([`crate::theme`]), and `hover`, `active` and `disabled`
//! styles laid over the rest while the element is so. Each element starts from its kind's style in
//! the theme, which its own overrides property by property.

use egui::Color32;
use serde::Deserialize;

use crate::{fonts::Family, theme};

/// A length: pixels, or `"50%"`, or `"auto"`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Length {
    Pixels(f32),
    Text(String),
}

/// Padding or margin: all sides, `[vertical, horizontal]`, or `[top, right, bottom, left]`.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Sides {
    All(f32),
    Some(Vec<f32>),
}

impl Sides {
    /// Top, right, bottom, left.
    fn sides(&self) -> [f32; 4] {
        match self {
            Self::All(all) => [*all; 4],
            Self::Some(sides) => match sides[..] {
                [all] => [all; 4],
                [vertical, horizontal] => [vertical, horizontal, vertical, horizontal],
                [top, horizontal, bottom] => [top, horizontal, bottom, horizontal],
                [top, right, bottom, left, ..] => [top, right, bottom, left],
                [] => [0.0; 4],
            },
        }
    }
}

/// A font weight: 400, 500 or 600 and up (or `"normal"`, `"medium"`, `"bold"`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Weight {
    Number(f32),
    Text(String),
}

/// An element's style; every property optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Style {
    /// `"flex"` (the default) or `"none"`, which takes the element out.
    pub display: Option<String>,
    /// `"column"` (the default) or `"row"`.
    pub flex_direction: Option<String>,
    /// `"wrap"` lets a row's children go onto new lines.
    pub flex_wrap: Option<String>,
    /// Grows into the room left, as CSS's `flex: 1`.
    pub flex: Option<f32>,
    pub flex_grow: Option<f32>,
    pub flex_shrink: Option<f32>,
    pub flex_basis: Option<Length>,
    /// `"start"`, `"center"`, `"end"`, `"stretch"` (the default), `"baseline"`.
    pub align_items: Option<String>,
    pub align_self: Option<String>,
    /// `"start"`, `"center"`, `"end"`, `"between"`, `"around"`, `"evenly"`.
    pub justify_content: Option<String>,
    /// Room between children.
    pub gap: Option<f32>,
    pub padding: Option<Sides>,
    pub margin: Option<Sides>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub min_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_width: Option<Length>,
    pub max_height: Option<Length>,
    /// `"relative"` (the default) or `"absolute"`, placed by `top`, `right`, `bottom`, `left`.
    pub position: Option<String>,
    pub top: Option<Length>,
    pub right: Option<Length>,
    pub bottom: Option<Length>,
    pub left: Option<Length>,
    /// `"visible"` (the default), `"hidden"`, or `"scroll"` (the wheel scrolls it).
    pub overflow: Option<String>,
    pub background: Option<String>,
    /// Text's colour; children's text takes it too.
    pub color: Option<String>,
    /// Text's size in pixels; children's text takes it too.
    pub font_size: Option<f32>,
    pub font_weight: Option<Weight>,
    /// `"mono"` for monospaced text, or one of the theme's fonts; children's text takes it too.
    pub font_family: Option<String>,
    /// Room between letters, in pixels; children's text takes it too.
    pub letter_spacing: Option<f32>,
    pub border_radius: Option<f32>,
    pub border_width: Option<f32>,
    pub border_color: Option<String>,
    /// How much it and all in it show, 0 to 1.
    pub opacity: Option<f32>,
    /// A soft shadow under it.
    pub shadow: Option<bool>,
    /// `"none"`: a surface of a mounted tree the pointer goes through, to the game.
    pub pointer_events: Option<String>,
    /// While the pointer is over it.
    pub hover: Option<Box<Style>>,
    /// While it's pressed.
    pub active: Option<Box<Style>>,
    /// While it's `disabled`.
    pub disabled: Option<Box<Style>>,
}

macro_rules! over {
    ($base:expr, $top:expr, [$($field:ident),* $(,)?]) => {
        Style { $($field: $top.$field.clone().or_else(|| $base.$field.clone()),)* }
    };
}

impl Style {
    /// This style with `top`'s properties over it.
    pub fn over(&self, top: &Style) -> Style {
        over!(self, top, [
            display, flex_direction, flex_wrap, flex, flex_grow, flex_shrink, flex_basis, align_items, align_self,
            justify_content, gap, padding, margin, width, height, min_width, min_height, max_width, max_height,
            position, top, right, bottom, left, overflow, background, color, font_size, font_weight, font_family,
            letter_spacing, border_radius, border_width, border_color, opacity, shadow, pointer_events, hover, active, disabled,
        ])
    }

    /// The style while the element is hovered, pressed, disabled.
    pub fn state(&self, hovered: bool, pressed: bool, disabled: bool) -> Style {
        let mut style = self.clone();
        for (on, variant) in [(hovered && !disabled, &self.hover), (pressed && !disabled, &self.active), (disabled, &self.disabled)] {
            if let (true, Some(variant)) = (on, variant) {
                style = style.over(variant);
            }
        }
        style
    }

    pub fn hidden(&self) -> bool {
        self.display.as_deref() == Some("none")
    }

    pub fn scrolls(&self) -> bool {
        self.overflow.as_deref() == Some("scroll")
    }

    pub fn clips(&self) -> bool {
        matches!(self.overflow.as_deref(), Some("hidden" | "scroll"))
    }

    pub fn has_variants(&self) -> bool {
        self.hover.is_some() || self.active.is_some()
    }

    /// The padding's sides: top, right, bottom, left.
    pub fn padding(&self) -> [f32; 4] {
        self.padding.as_ref().map_or([0.0; 4], Sides::sides)
    }

    /// How much it and all in it show, 0 to 1: its paint, its children's, their text.
    pub fn opacity(&self) -> f32 {
        self.opacity.unwrap_or(1.0).clamp(0.0, 1.0)
    }

    /// The taffy style for its layout.
    pub fn layout(&self) -> taffy::Style {
        use taffy::prelude::*;
        let length = |length: &Option<Length>| match length {
            Some(Length::Pixels(pixels)) => Dimension::length(*pixels),
            Some(Length::Text(text)) => fraction(text).map_or_else(Dimension::auto, Dimension::percent),
            None => Dimension::auto(),
        };
        let bound = |length: &Option<Length>| match length {
            Some(Length::Pixels(pixels)) => LengthPercentageAuto::length(*pixels),
            Some(Length::Text(text)) => fraction(text).map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::percent),
            None => LengthPercentageAuto::auto(),
        };
        let [top, right, bottom, left] = self.padding();
        let margin = self.margin.as_ref().map_or([0.0; 4], Sides::sides);
        let align = |text: &Option<String>| -> Option<AlignItems> {
            Some(match text.as_deref()? {
                "start" | "flex-start" => AlignItems::FLEX_START,
                "center" => AlignItems::CENTER,
                "end" | "flex-end" => AlignItems::FLEX_END,
                "baseline" => AlignItems::BASELINE,
                _ => AlignItems::STRETCH,
            })
        };
        let gap = LengthPercentage::length(self.gap.unwrap_or(0.0));
        let row = self.flex_direction.as_deref() == Some("row");
        taffy::Style {
            display: if self.hidden() { Display::None } else { Display::Flex },
            flex_direction: if row { FlexDirection::Row } else { FlexDirection::Column },
            flex_wrap: if self.flex_wrap.as_deref() == Some("wrap") { FlexWrap::Wrap } else { FlexWrap::NoWrap },
            flex_grow: self.flex_grow.or(self.flex).unwrap_or(0.0),
            flex_shrink: self.flex_shrink.unwrap_or(1.0),
            flex_basis: match (self.flex, &self.flex_basis) {
                (_, Some(_)) => length(&self.flex_basis),
                (Some(_), None) => Dimension::length(0.0),
                (None, None) => Dimension::auto(),
            },
            align_items: align(&self.align_items).unwrap_or(AlignItems::STRETCH),
            align_self: align(&self.align_self),
            justify_content: match self.justify_content.as_deref() {
                Some("center") => JustifyContent::CENTER,
                Some("end" | "flex-end") => JustifyContent::FLEX_END,
                Some("between" | "space-between") => JustifyContent::SPACE_BETWEEN,
                Some("around" | "space-around") => JustifyContent::SPACE_AROUND,
                Some("evenly" | "space-evenly") => JustifyContent::SPACE_EVENLY,
                _ => JustifyContent::FLEX_START,
            },
            gap: Size { width: gap, height: gap },
            padding: Rect { top: LengthPercentage::length(top), right: LengthPercentage::length(right), bottom: LengthPercentage::length(bottom), left: LengthPercentage::length(left) },
            margin: Rect {
                top: LengthPercentageAuto::length(margin[0]),
                right: LengthPercentageAuto::length(margin[1]),
                bottom: LengthPercentageAuto::length(margin[2]),
                left: LengthPercentageAuto::length(margin[3]),
            },
            border: Rect::length(self.border_width.unwrap_or(0.0)),
            size: Size { width: length(&self.width), height: length(&self.height) },
            min_size: Size { width: bound(&self.min_width), height: bound(&self.min_height) },
            max_size: Size { width: bound(&self.max_width), height: bound(&self.max_height) },
            position: if self.position.as_deref() == Some("absolute") { Position::Absolute } else { Position::Relative },
            inset: Rect { top: bound(&self.top), right: bound(&self.right), bottom: bound(&self.bottom), left: bound(&self.left) },
            overflow: if self.clips() { taffy::Point { x: taffy::Overflow::Hidden, y: if self.scrolls() { taffy::Overflow::Scroll } else { taffy::Overflow::Hidden } } } else { taffy::Point { x: taffy::Overflow::Visible, y: taffy::Overflow::Visible } },
            scrollbar_width: 0.0,
            ..taffy::Style::default()
        }
    }

    /// What its paint needs (its opacity is the painter's: [`Style::opacity`]).
    pub fn look(&self, inherited: &Text) -> Look {
        Look {
            background: self.background.as_deref().and_then(theme::color),
            border: (self.border_width.unwrap_or(0.0), self.border_color.as_deref().and_then(theme::color).unwrap_or(Color32::TRANSPARENT)),
            radius: self.border_radius.unwrap_or(0.0),
            shadow: self.shadow.unwrap_or(false),
            text: self.text(inherited),
        }
    }

    /// Its text's look: its own, else what it inherits.
    pub fn text(&self, inherited: &Text) -> Text {
        Text {
            color: self.color.as_deref().and_then(theme::color).unwrap_or(inherited.color),
            size: self.font_size.unwrap_or(inherited.size),
            weight: self.font_weight.as_ref().map_or(inherited.weight, |weight| match weight {
                Weight::Number(number) => *number as u32,
                Weight::Text(text) => match text.as_str() {
                    "medium" => 500,
                    "bold" | "semibold" => 600,
                    _ => 400,
                },
            }),
            family: self.font_family.as_deref().map_or(inherited.family, Family::named),
            spacing: self.letter_spacing.unwrap_or(inherited.spacing),
        }
    }
}

/// The look of an element's own paint.
pub struct Look {
    pub background: Option<Color32>,
    pub border: (f32, Color32),
    pub radius: f32,
    pub shadow: bool,
    pub text: Text,
}

/// Text's look, which children inherit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Text {
    pub color: Color32,
    pub size: f32,
    pub weight: u32,
    pub family: Family,
    /// Room between letters.
    pub spacing: f32,
}

impl Default for Text {
    fn default() -> Self {
        Self { color: theme::role("text"), size: 13.0, weight: 400, family: Family::Text, spacing: 0.0 }
    }
}

fn fraction(text: &str) -> Option<f32> {
    text.strip_suffix('%')?.trim().parse::<f32>().ok().map(|percent| percent / 100.0)
}

/// A CSS hex colour: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
pub fn hex(text: &str) -> Option<Color32> {
    let digits = text.strip_prefix('#')?;
    let nibbles: Vec<u8> = digits.chars().map(|digit| digit.to_digit(16).map(|value| value as u8)).collect::<Option<_>>()?;
    let bytes: Vec<u8> = match nibbles.len() {
        3 | 4 => nibbles.iter().map(|nibble| nibble * 17).collect(),
        6 | 8 => nibbles.chunks(2).map(|pair| pair[0] * 16 + pair[1]).collect(),
        _ => return None,
    };
    Some(match bytes[..] {
        [r, g, b] => Color32::from_rgb(r, g, b),
        [r, g, b, a] => Color32::from_rgba_unmultiplied(r, g, b, a),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_read_from_json_and_lie_over_the_theme() {
        let style: Style = serde_json::from_str(r##"{"padding":[4,8],"width":"50%","background":"#ff000080","hover":{"background":"accent"},"fontWeight":"bold"}"##).unwrap();
        assert_eq!(style.padding(), [4.0, 8.0, 4.0, 8.0]);
        let look = style.state(true, false, false).look(&Text::default());
        assert_eq!(look.background, theme::color("accent"));
        assert_eq!(style.look(&Text::default()).background, Some(Color32::from_rgba_unmultiplied(255, 0, 0, 128)));
        assert_eq!(style.text(&Text::default()).weight, 600);
        let button = theme::element("button", Some("primary")).over(&style);
        assert_eq!(button.background.as_deref(), Some("#ff000080"));
        assert_eq!(button.flex_direction.as_deref(), Some("row"));
        assert_eq!(theme::color("#fff"), Some(Color32::WHITE));
        assert_eq!(theme::color("nope"), None);
    }
}
