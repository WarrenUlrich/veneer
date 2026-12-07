//! The UI's fonts, put into egui once: Inter (regular, and its medium and semibold weights as
//! families of their own: egui has no weights) for text, Lucide's icons by name, and the theme's
//! own fonts ([`crate::set_theme`]). See `fonts/README` for where they're from and their licences.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use egui::{FontData, FontDefinitions, FontFamily, FontId};

use crate::theme;

const REGULAR: &[u8] = include_bytes!("fonts/Inter-Regular.ttf");
const MEDIUM: &[u8] = include_bytes!("fonts/Inter-Medium.ttf");
const SEMIBOLD: &[u8] = include_bytes!("fonts/Inter-SemiBold.ttf");
const LUCIDE: &[u8] = include_bytes!("fonts/lucide.ttf");
/// Lucide's icon names and their codepoints (hex), a line each.
const LUCIDE_NAMES: &str = include_str!("fonts/lucide.txt");

/// Puts the fonts (the theme's too) into `context` when they aren't: whether they're in use already.
/// They are from the frame after (egui takes new fonts between frames).
pub fn install(context: &egui::Context) -> bool {
    let own = theme::fonts();
    let names: Vec<String> = own.iter().map(|(name, _)| name.clone()).collect();
    let key = egui::Id::unique("veneer-fonts");
    if context.data(|data| data.get_temp::<Vec<String>>(key)).as_ref() == Some(&names) {
        let families = context.fonts(|fonts| fonts.families());
        return families.contains(&FontFamily::Name("lucide".into())) && names.iter().all(|name| families.contains(&FontFamily::Name(name.as_str().into())));
    }
    let mut fonts = FontDefinitions::default();
    for (name, bytes) in [("Inter", REGULAR), ("Inter-Medium", MEDIUM), ("Inter-SemiBold", SEMIBOLD), ("lucide", LUCIDE)].into_iter().chain(own.iter().map(|(name, bytes)| (name.as_str(), *bytes))) {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    // Inter first, egui's own after it for what Inter lacks (symbols, emoji).
    let fallbacks = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let family = |first: &str| std::iter::once(first.to_owned()).chain(fallbacks.iter().cloned()).collect::<Vec<_>>();
    fonts.families.insert(FontFamily::Proportional, family("Inter"));
    fonts.families.insert(FontFamily::Name("medium".into()), family("Inter-Medium"));
    fonts.families.insert(FontFamily::Name("semibold".into()), family("Inter-SemiBold"));
    fonts.families.insert(FontFamily::Name("lucide".into()), vec!["lucide".to_owned()]);
    for name in &names {
        fonts.families.insert(FontFamily::Name(name.as_str().into()), family(name));
    }
    context.set_fonts(fonts);
    context.data_mut(|data| data.insert_temp(key, names));
    false
}

/// A style's `fontFamily`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Family {
    /// Inter, by weight.
    #[default]
    Text,
    Mono,
    /// The theme's font of that number.
    Theme(u8),
}

impl Family {
    /// `"mono"`, or one of the theme's fonts by name; else Inter.
    pub fn named(name: &str) -> Self {
        if name == "mono" {
            return Self::Mono;
        }
        theme::fonts().iter().position(|(own, _)| own == name).and_then(|index| u8::try_from(index).ok()).map_or(Self::Text, Self::Theme)
    }
}

/// The font for text `size` pixels high, of `weight` (400, 500, 600) in Inter, or of `family`.
pub fn text(size: f32, weight: u32, family: Family) -> FontId {
    let family = match (family, weight) {
        (Family::Mono, _) => return FontId::monospace(size),
        (Family::Theme(index), _) => match theme::fonts().get(usize::from(index)) {
            Some((name, _)) => FontFamily::Name(name.as_str().into()),
            None => FontFamily::Proportional,
        },
        (Family::Text, 0..=449) => FontFamily::Proportional,
        (Family::Text, 450..=549) => FontFamily::Name("medium".into()),
        (Family::Text, _) => FontFamily::Name("semibold".into()),
    };
    FontId::new(size, family)
}

/// The icon font, `size` pixels high.
pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("lucide".into()))
}

/// Lucide's icon `name` (`"play"`, `"settings"`, `"chevron-right"` …) as its character.
pub fn icon(name: &str) -> Option<char> {
    static NAMES: OnceLock<HashMap<&'static str, char>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        LUCIDE_NAMES
            .lines()
            .filter_map(|line| {
                let (name, code) = line.split_once(' ')?;
                Some((name, char::from_u32(u32::from_str_radix(code, 16).ok()?)?))
            })
            .collect()
    });
    names.get(name).copied()
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_are_found_by_name() {
        assert_eq!(super::icon("play"), Some('\u{e13f}'));
        assert_eq!(super::icon("no-such-icon"), None);
    }
}
