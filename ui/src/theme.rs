//! The UI's look, as data: colours by name (the painter's own among them: `background`, `surface`,
//! `hover`, `border`, `text`, `muted`, `faint`, `accent`, `accentHover`, `track`, `trackHover`),
//! each element kind's own style by tag and variant (`button`, `button.primary`, `input`, `window`,
//! and `title` for a window's title), and the fonts a style's `fontFamily` may name. `theme.json`
//! is the default; a game's theme ([`set_theme`]) lies over it, name by name.

use std::{cell::RefCell, collections::HashMap};

use egui::Color32;
use serde::Deserialize;

use crate::style::{self, Style};

const DEFAULT: &str = include_str!("theme.json");

#[derive(Default, Deserialize)]
struct Sheet {
    #[serde(default)]
    colors: HashMap<String, String>,
    #[serde(default)]
    elements: HashMap<String, Style>,
}

pub(crate) struct Theme {
    colors: HashMap<String, Color32>,
    elements: HashMap<String, Style>,
    /// Font families by name, beside Inter, `mono` and the icons.
    pub(crate) fonts: Vec<(String, &'static [u8])>,
}

impl Theme {
    fn over(mut self, json: &str) -> Result<Self, String> {
        let sheet: Sheet = serde_json::from_str(json).map_err(|error| format!("theme: {error}"))?;
        for (name, text) in sheet.colors {
            let color = style::hex(&text).ok_or_else(|| format!("theme: {name}'s colour {text:?} isn't #rgb, #rrggbb or #rrggbbaa"))?;
            self.colors.insert(name, color);
        }
        self.elements.extend(sheet.elements);
        Ok(self)
    }
}

thread_local! {
    static THEME: RefCell<Theme> = RefCell::new(default());
}

fn default() -> Theme {
    let empty = Theme { colors: HashMap::new(), elements: HashMap::new(), fonts: Vec::new() };
    empty.over(DEFAULT).expect("theme.json")
}

/// Sets the UI's look on this thread (the one that shows it): `json` (as `theme.json`) over the
/// default, and `fonts` (a family's name and its TTF or OTF) for styles' `fontFamily`.
pub fn set_theme(json: &str, fonts: &[(&str, &'static [u8])]) -> Result<(), String> {
    let mut theme = default().over(json)?;
    theme.fonts = fonts.iter().map(|(name, bytes)| ((*name).to_owned(), *bytes)).collect();
    THEME.set(theme);
    crate::relayout();
    Ok(())
}

/// A colour a style may give: CSS hex (`#rgb`, `#rrggbb`, `#rrggbbaa`), `transparent`, `white`,
/// `black`, or one of the theme's names.
pub fn color(name: &str) -> Option<Color32> {
    match name {
        "transparent" => Some(Color32::TRANSPARENT),
        "white" => Some(Color32::WHITE),
        "black" => Some(Color32::BLACK),
        _ => THEME.with_borrow(|theme| theme.colors.get(name).copied()).or_else(|| style::hex(name)),
    }
}

/// One of the painter's colours (`text`, `accent`…).
pub(crate) fn role(name: &str) -> Color32 {
    color(name).unwrap_or(Color32::MAGENTA)
}

/// An element kind's own style: its tag's, and its variant's over it.
pub(crate) fn element(tag: &str, variant: Option<&str>) -> Style {
    THEME.with_borrow(|theme| {
        let base = theme.elements.get(tag).cloned().unwrap_or_default();
        match variant.and_then(|variant| theme.elements.get(&format!("{tag}.{variant}"))) {
            Some(own) => base.over(own),
            None => base,
        }
    })
}

/// The theme's fonts, by name.
pub(crate) fn fonts() -> Vec<(String, &'static [u8])> {
    THEME.with_borrow(|theme| theme.fonts.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_games_theme_lies_over_the_default() {
        set_theme(r##"{ "colors": { "accent": "#c8a262", "rare": "#ffff77" }, "elements": { "button.primary": { "background": "#3b2e19", "borderColor": "accent" } } }"##, &[]).unwrap();
        assert_eq!(color("accent"), Some(Color32::from_rgb(200, 162, 98)));
        assert_eq!(color("rare"), Some(Color32::from_rgb(255, 255, 119)));
        assert_eq!(color("surface"), Some(Color32::from_rgb(32, 32, 36)));
        let primary = element("button", Some("primary"));
        assert_eq!(primary.background.as_deref(), Some("#3b2e19"));
        assert_eq!(primary.flex_direction.as_deref(), Some("row"), "the button's own style is under its variant's");
        assert!(set_theme(r#"{ "colors": { "accent": "red" } }"#, &[]).is_err());
        set_theme("{}", &[]).unwrap();
        assert_eq!(color("accent"), Some(Color32::from_rgb(212, 66, 75)));
    }
}
