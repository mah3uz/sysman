use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui::{
    App, Background, FontFeatures, FontWeight, Global, Hsla, Pixels, Rems, SharedString, Styled, WindowAppearance, px,
    relative, rems, rgb,
};
use gpui_component::ThemeMode;
use serde::{Deserialize, Serialize};

use crate::data::prefs::prefs;

/// Every text size of the app, changed only here: the other text sizes and all that holds text follow from these.
pub mod sizes {
    pub const FIGURE: f32 = 34.;
    pub const LARGE: f32 = 22.;
    pub const PAGE_TITLE: f32 = 17.;
    pub const CARD_VALUE: f32 = 17.;
    pub const PANEL_TITLE: f32 = 15.;
    pub const TABLE: f32 = 14.;
    pub const READING: f32 = 14.;
    pub const BODY: f32 = 13.;
    pub const CAPTION: f32 = 12.;
    pub const SMALL_CAPTION: f32 = 11.;
    pub const CARD_LABEL: f32 = 11.;
    pub const AXIS: f32 = 11.;

    /// The height of one line of text of this size, where lines stand close.
    pub const fn line(size: f32) -> f32 {
        (size * 1.3).round()
    }
}

/// How large and heavy text is drawn; the whole layout scales with it so its proportions hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextSize {
    #[default]
    Regular,
    Bold,
    Bigger,
}

impl TextSize {
    pub const ALL: [TextSize; 3] = [Self::Regular, Self::Bold, Self::Bigger];
    const KEY: &str = "display.text_size";

    pub fn label(self) -> &'static str {
        match self {
            Self::Regular => "Regular",
            Self::Bold => "Bold",
            Self::Bigger => "Bigger",
        }
    }

    /// The window's root rem size, which every theme token and every [`rem_px`] size derives from.
    pub fn rem_size(self) -> Pixels {
        match self {
            Self::Regular => px(16.),
            // about one pixel more at the 11–13 px most text uses
            Self::Bold => px(17.25),
            Self::Bigger => px(18.4),
        }
    }

    /// What is `v` at [`TextSize::Regular`].
    fn scaled(self, v: f32) -> Pixels {
        self.rem_size() * (v / 16.)
    }

    /// Added to every font weight.
    fn weight_step(self) -> f32 {
        match self {
            Self::Bold => 100.,
            Self::Regular | Self::Bigger => 0.,
        }
    }

    pub fn load() -> Self {
        prefs().lock().ok().and_then(|p| p.get(Self::KEY)).unwrap_or_default()
    }

    fn save(self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(Self::KEY, &self);
        }
    }
}

/// Light, dark, or whichever the desktop prefers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Self::System, Self::Light, Self::Dark];
    const KEY: &str = "display.appearance";

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The palette to draw with; dark, the app's own look, while the desktop has not said.
    pub fn resolve(self, desktop: Option<ThemeMode>) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System => desktop.unwrap_or(ThemeMode::Dark),
        }
    }

    pub fn load() -> Self {
        prefs().lock().ok().and_then(|p| p.get(Self::KEY)).unwrap_or_default()
    }

    fn save(self) {
        if let Ok(mut p) = prefs().lock() {
            p.set(Self::KEY, &self);
        }
    }
}

const RAIL_SHARE: f32 = 0.3;
const ROW_HOVER: f32 = 0.08;

/// A size given in pixels at the regular text size; it follows the text size setting like the theme's tokens.
pub const fn rem_px(px: f32) -> Rems {
    rems(px / 16.)
}

/// Every visual token in one place, in a dark and a light palette.
pub struct Theme {
    pub mode: ThemeMode,
    pub window: Hsla,
    pub panel: Hsla,
    pub card: Hsla,
    pub card_hover: Hsla,
    pub hairline: Hsla,
    pub hairline_width: Pixels,
    pub tooltip: Hsla,
    pub selection: Hsla,
    /// A selected table row, tinted so it stands apart from the zebra and hover washes.
    pub row_selected: Hsla,
    /// The title bar's tab strip and its raised active segment.
    pub strip: Hsla,
    pub strip_border: Hsla,
    pub strip_active: Hsla,
    /// Bordered round controls such as the refresh pill.
    pub control: Hsla,
    pub control_border: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    /// Decoration, disabled controls and marks that are named elsewhere; too weak for anything that is read.
    pub faint: Hsla,
    /// Lightens on dark and darkens on light; drawn at a low opacity for stripes, washes and outlines.
    pub wash: Hsla,
    /// Dims the window behind a dialog or sheet.
    pub scrim: Hsla,

    pub green: Hsla,
    pub orange: Hsla,
    pub red: Hsla,
    pub blue: Hsla,
    pub teal: Hsla,
    pub purple: Hsla,
    pub pink: Hsla,
    pub indigo: Hsla,

    pub green_text: Hsla,
    pub orange_text: Hsla,
    pub red_text: Hsla,
    pub blue_text: Hsla,
    pub teal_text: Hsla,
    pub purple_text: Hsla,
    pub pink_text: Hsla,
    pub indigo_text: Hsla,

    pub font: SharedString,
    pub mono: SharedString,
    /// Tabular digits, for every number so columns and live values do not jitter.
    pub numbers: FontFeatures,
    /// The one number a screen is about.
    pub figure: Pixels,
    /// What a page of details is about, and figures that stand alone in a panel.
    pub large: Pixels,
    pub page_title: Pixels,
    pub card_value: Pixels,
    pub panel_title: Pixels,
    /// Rows of tables and of lists that look like one.
    pub table: Pixels,
    /// Conversations and answers, read as whole paragraphs. Code in them is `body`.
    pub reading: Pixels,
    /// Rows of facts, sidebar items, legends and short sentences.
    pub body: Pixels,
    /// Explanations, notes and the second line under a name.
    pub caption: Pixels,
    /// Counts, badges and small headings.
    pub small_caption: Pixels,
    pub card_label: Pixels,
    pub axis: Pixels,

    pub page_padding: Pixels,
    pub gap: Pixels,
    pub panel_padding: Pixels,
    pub card_padding_y: Pixels,
    pub card_padding_x: Pixels,
    pub rail_width: Pixels,
    pub rail_max_width: Pixels,

    pub panel_radius: Pixels,
    pub card_radius: Pixels,
    pub sub_radius: Pixels,

    pub text_size: TextSize,
    /// Body text and the medium and semibold accents; one step heavier at the bold text size.
    pub weight_body: FontWeight,
    pub weight_medium: FontWeight,
    pub weight_semibold: FontWeight,
}

impl Global for Theme {}

/// The desktop's default sans and monospace families, as fontconfig resolves them.
fn system_fonts() -> &'static (SharedString, SharedString) {
    static FONTS: OnceLock<(SharedString, SharedString)> = OnceLock::new();
    FONTS.get_or_init(|| (fontconfig_family("sans-serif"), fontconfig_family("monospace")))
}

// gpui maps its own system-font name to a fixed family on Linux, so ask fontconfig for the user's choice
fn fontconfig_family(generic: &str) -> SharedString {
    Command::new("fc-match")
        .args(["--format=%{family[0]}", generic])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .filter(|family| !family.trim().is_empty())
        .map_or_else(|| ".SystemUIFont".into(), |family| family.trim().to_owned().into())
}

fn white(alpha: f32) -> Hsla {
    gpui::white().opacity(alpha)
}

fn black(alpha: f32) -> Hsla {
    gpui::black().opacity(alpha)
}

impl Theme {
    /// Five things told apart by hue and by lightness or pattern, then what all the others add up to.
    pub fn series(&self) -> [Background; 6] {
        [
            self.blue.into(),
            self.teal.into(),
            gpui::pattern_slash(self.purple, 2., 2.),
            gpui::checkerboard(self.pink, 3.),
            gpui::checkerboard(self.indigo, 2.),
            self.faint.opacity(0.35).into(),
        ]
    }

    fn accents(&self) -> [(Hsla, Hsla); 8] {
        [
            (self.green, self.green_text),
            (self.orange, self.orange_text),
            (self.red, self.red_text),
            (self.blue, self.blue_text),
            (self.teal, self.teal_text),
            (self.purple, self.purple_text),
            (self.pink, self.pink_text),
            (self.indigo, self.indigo_text),
        ]
    }

    /// `colour` as text, which is the readable form of the accent nearest to it in hue; greys come back as they are.
    pub fn ink(&self, colour: Hsla) -> Hsla {
        if colour.s == 0. {
            return colour;
        }
        let apart = |fill: Hsla| {
            let turn = (fill.h - colour.h).abs();
            turn.min(1. - turn)
        };
        let accents = self.accents().into_iter();
        accents
            .min_by(|a, b| apart(a.0).total_cmp(&apart(b.0)))
            .map_or(colour, |(_, text)| text)
    }

    /// Sizes a screen's right rail with its gutters: a share of the row it ends, between `rail_width` and
    /// `rail_max_width` wide inside the gutters.
    pub fn rail<E: Styled>(&self, rail: E) -> E {
        let gutters = self.gap + self.page_padding;
        rail.w(relative(RAIL_SHARE))
            .min_w(self.rail_width + gutters)
            .max_w(self.rail_max_width + gutters)
    }

    /// For what is painted, which has no rems: `v` at the text size in use.
    pub fn scaled(&self, v: f32) -> Pixels {
        self.text_size.scaled(v)
    }

    pub fn dark() -> Self {
        Self::dark_at(TextSize::Regular)
    }

    pub fn at(mode: ThemeMode, text_size: TextSize) -> Self {
        match mode {
            ThemeMode::Dark => Self::dark_at(text_size),
            ThemeMode::Light => Self::light_at(text_size),
        }
    }

    /// Sizes are written at the regular text size and scaled with the root rem size.
    pub fn dark_at(text_size: TextSize) -> Self {
        let sz = |v: f32| text_size.scaled(v);
        let weight = |w: FontWeight| FontWeight((w.0 + text_size.weight_step()).min(900.));
        Self {
            mode: ThemeMode::Dark,
            window: rgb(0x21232F).into(),
            panel: white(0.05),
            card: white(0.05),
            card_hover: white(0.08),
            hairline: white(0.08),
            hairline_width: px(0.5),
            tooltip: rgb(0x2D2F3B).into(),
            selection: white(0.10),
            row_selected: Hsla::from(rgb(0x0A5AD0)).opacity(0.34),
            strip: white(0.06),
            strip_border: white(0.10),
            strip_active: white(0.14),
            control: white(0.04),
            control_border: white(0.12),
            text: white(0.92),
            text_secondary: white(0.72),
            text_tertiary: white(0.58),
            faint: white(0.38),
            wash: gpui::white(),
            scrim: black(0.5),

            green: rgb(0x30D158).into(),
            orange: rgb(0xFF9F0A).into(),
            red: rgb(0xFF453A).into(),
            blue: rgb(0x0A84FF).into(),
            teal: rgb(0x40C8E0).into(),
            purple: rgb(0xBF5AF2).into(),
            pink: rgb(0xFF375F).into(),
            indigo: rgb(0x5E5CE6).into(),

            green_text: rgb(0x41D565).into(),
            orange_text: rgb(0xFFA922).into(),
            red_text: rgb(0xFF9382).into(),
            blue_text: rgb(0x7BBDFF).into(),
            teal_text: rgb(0x50CDE3).into(),
            purple_text: rgb(0xD899F7).into(),
            pink_text: rgb(0xFF8EA4).into(),
            indigo_text: rgb(0xAAA9F2).into(),

            font: system_fonts().0.clone(),
            mono: system_fonts().1.clone(),
            numbers: FontFeatures(Arc::new(vec![("tnum".into(), 1)])),
            figure: sz(sizes::FIGURE),
            large: sz(sizes::LARGE),
            page_title: sz(sizes::PAGE_TITLE),
            card_value: sz(sizes::CARD_VALUE),
            panel_title: sz(sizes::PANEL_TITLE),
            table: sz(sizes::TABLE),
            reading: sz(sizes::READING),
            body: sz(sizes::BODY),
            caption: sz(sizes::CAPTION),
            small_caption: sz(sizes::SMALL_CAPTION),
            card_label: sz(sizes::CARD_LABEL),
            axis: sz(sizes::AXIS),

            page_padding: sz(20.),
            gap: sz(16.),
            panel_padding: sz(16.),
            card_padding_y: sz(11.),
            card_padding_x: sz(12.),
            rail_width: sz(300.),
            rail_max_width: sz(440.),

            panel_radius: sz(12.),
            card_radius: sz(10.),
            sub_radius: sz(8.),

            text_size,
            weight_body: weight(FontWeight::NORMAL),
            weight_medium: weight(FontWeight::MEDIUM),
            weight_semibold: weight(FontWeight::SEMIBOLD),
        }
    }

    /// White surfaces on a cool grey window; accents a shade deeper than on dark so they stand out on white.
    pub fn light_at(text_size: TextSize) -> Self {
        Self {
            mode: ThemeMode::Light,
            window: rgb(0xF0F1F5).into(),
            panel: rgb(0xFFFFFF).into(),
            card: black(0.035),
            card_hover: black(0.06),
            hairline: black(0.10),
            tooltip: rgb(0xFFFFFF).into(),
            selection: black(0.08),
            row_selected: Hsla::from(rgb(0x0A6CF0)).opacity(0.16),
            strip: black(0.05),
            strip_border: black(0.06),
            strip_active: rgb(0xFFFFFF).into(),
            control: rgb(0xFFFFFF).into(),
            control_border: black(0.12),
            text: black(0.88),
            text_secondary: black(0.68),
            text_tertiary: black(0.57),
            faint: black(0.42),
            wash: gpui::black(),
            scrim: black(0.3),

            green: rgb(0x24A148).into(),
            orange: rgb(0xE07400).into(),
            red: rgb(0xE0352B).into(),
            blue: rgb(0x0A6CF0).into(),
            teal: rgb(0x1A9BB5).into(),
            purple: rgb(0xA44CD8).into(),
            pink: rgb(0xE5306A).into(),
            indigo: rgb(0x5552D9).into(),

            green_text: rgb(0x196E31).into(),
            orange_text: rgb(0x934C00).into(),
            red_text: rgb(0xB7231B).into(),
            blue_text: rgb(0x074FB0).into(),
            teal_text: rgb(0x12697A).into(),
            purple_text: rgb(0x8E2BC8).into(),
            pink_text: rgb(0xB9174B).into(),
            indigo_text: rgb(0x4E4AD7).into(),
            ..Self::dark_at(text_size)
        }
    }
}

pub fn theme(cx: &App) -> &Theme {
    cx.global::<Theme>()
}

/// The appearance setting and the desktop's preference, from which the palette is resolved.
#[derive(Default)]
struct Look {
    appearance: Appearance,
    desktop: Option<ThemeMode>,
    /// What the window last reported.
    window: Option<ThemeMode>,
}

impl Global for Look {}

/// Reads the desktop's preference and installs the saved appearance and text size, before any window opens.
pub fn init(cx: &mut App) {
    cx.set_global(Look {
        desktop: portal_preference(),
        ..Look::default()
    });
    install(Appearance::load(), TextSize::load(), cx);
}

/// Applies a palette and text size here and in gpui-component, and redraws every open window.
pub fn install(appearance: Appearance, size: TextSize, cx: &mut App) {
    let look = cx.default_global::<Look>();
    look.appearance = appearance;
    let mode = appearance.resolve(look.desktop);
    let theme = Theme::at(mode, size);
    gpui_component::Theme::change(mode, None, cx);
    let component = gpui_component::Theme::global_mut(cx);
    // gpui-component applies its root rem size to each window every frame
    component.font_size = size.rem_size();
    component.font_family = theme.font.clone();
    component.mono_font_family = theme.mono.clone();
    macro_rules! component_colour {
        ($($field:ident = $value:expr),*) => {$(
            component.colors.$field = $value;
            component.tokens.$field = $value.into();
        )*};
    }
    let clear = gpui::transparent_black();
    component_colour!(
        table = clear,
        table_head = clear,
        table_row_border = clear,
        table_even = theme.wash.opacity(0.03),
        table_hover = theme.wash.opacity(ROW_HOVER),
        table_active = theme.row_selected,
        ring = theme.blue,
        // the default dialog backdrop is too faint to read as dimmed
        overlay = theme.scrim,
        muted_foreground = theme.text_tertiary
    );
    cx.set_global(theme);
    crate::ui::widgets::prose::install(cx);
    cx.refresh_windows();
}

pub fn appearance(cx: &App) -> Appearance {
    cx.try_global::<Look>().map(|l| l.appearance).unwrap_or_default()
}

/// Applies an appearance to every open window, and remembers it.
pub fn set_appearance(appearance: Appearance, cx: &mut App) {
    appearance.save();
    install(appearance, theme(cx).text_size, cx);
}

/// Applies a text size to every open window in one re-layout, and remembers it.
pub fn set_text_size(size: TextSize, cx: &mut App) {
    size.save();
    install(appearance(cx), size, cx);
}

/// Follows the desktop's light or dark switch, as the window reports it, while the appearance is System.
pub fn window_appearance(appearance: WindowAppearance, cx: &mut App) {
    let look = cx.default_global::<Look>();
    if !look.window_reported(appearance.into()) {
        return;
    }
    let setting = look.appearance;
    if setting.resolve(look.desktop) != theme(cx).mode {
        install(setting, theme(cx).text_size, cx);
    }
}

impl Look {
    /// Only a change counts: gpui repeats its own light default on unrelated window events until the portal answers.
    fn window_reported(&mut self, mode: ThemeMode) -> bool {
        let before = self.window.replace(mode);
        let changed = before.is_some_and(|before| before != mode);
        if changed {
            self.desktop = Some(mode);
        }
        changed
    }
}

// gpui hears the desktop's preference only after the first window is drawn, so ask up front to open in the right palette
fn portal_preference() -> Option<ThemeMode> {
    let bus = zbus::blocking::connection::Builder::session()
        .ok()?
        .method_timeout(Duration::from_millis(500))
        .build()
        .ok()?;
    let reply = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "ReadOne",
            &("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    color_scheme(u32::try_from(value).ok()?)
}

/// The portal's `color-scheme`, read as gpui reads it: no preference (0) is light, as on GNOME's default style.
fn color_scheme(value: u32) -> Option<ThemeMode> {
    match value {
        1 => Some(ThemeMode::Dark),
        0 | 2 => Some(ThemeMode::Light),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use regex::Regex;

    use super::*;
    use crate::data::prefs::Prefs;

    #[test]
    fn each_text_size_scales_the_layout_with_the_text() {
        let regular = Theme::dark_at(TextSize::Regular);
        assert_eq!(regular.caption, px(12.), "regular is the design as drawn");
        let bigger = Theme::dark_at(TextSize::Bigger);
        assert!(
            (bigger.caption / regular.caption - 1.15).abs() < 0.01,
            "about 15% larger"
        );
        assert_eq!(
            bigger.caption / regular.caption,
            bigger.page_padding / regular.page_padding,
            "padding grows with the text so proportions hold"
        );
        assert_eq!(
            rem_px(12.).to_pixels(TextSize::Bigger.rem_size()),
            bigger.caption,
            "rem sizes and tokens agree"
        );
        assert_eq!(
            bigger.hairline_width, regular.hairline_width,
            "a hairline stays a hairline"
        );
    }

    fn roles(t: &Theme) -> Vec<Pixels> {
        vec![
            t.axis,
            t.caption,
            t.body,
            t.table,
            t.panel_title,
            t.card_value,
            t.large,
            t.figure,
            t.card_label,
            t.small_caption,
            t.page_title,
            t.reading,
        ]
    }

    #[test]
    fn no_text_is_too_small_to_read_and_what_matters_more_is_larger() {
        let all = roles(&Theme::dark_at(TextSize::Regular));
        assert!(all.iter().all(|size| *size >= px(11.)), "{all:?}");
        assert!(all[..8].is_sorted_by(|a, b| a < b), "{all:?}");
    }

    #[test]
    fn every_text_size_keeps_the_proportions_of_the_first() {
        let regular = roles(&Theme::dark_at(TextSize::Regular));
        for size in TextSize::ALL {
            let factor = size.rem_size() / TextSize::Regular.rem_size();
            for theme in [Theme::dark_at(size), Theme::light_at(size)] {
                for (now, first) in roles(&theme).into_iter().zip(&regular) {
                    assert!(
                        (now / *first - factor).abs() < 0.001,
                        "{size:?}: {first:?} became {now:?}"
                    );
                }
                assert!((theme.scaled(10.) - rem_px(10.).to_pixels(size.rem_size())).abs() < px(0.001));
            }
        }
    }

    fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("ui/theme.rs") {
                found.push(path);
            }
        }
    }

    /// Where `code` gives a text a size that is not one of the theme's.
    fn by_hand(code: &str) -> Vec<&str> {
        let roles: Vec<_> = Regex::new(r"pub const (\w+): f32")
            .unwrap()
            .captures_iter(include_str!("theme.rs").split("impl TextSize").next().unwrap())
            .map(|c| c[1].to_lowercase())
            .collect();
        let roles = roles.join("|");
        let role = Regex::new(&format!(r"\.({roles})\b")).unwrap();
        let number = Regex::new(r"\d|\b[A-Z][A-Z_]+\b|[-+*/]").unwrap();
        let given = Regex::new(r"\.text_size\(((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\)").unwrap();
        let others = [
            r"\.text_(xs|sm|base|lg|xl|\dxl)\(\)".to_owned(),
            r"\.line_height\((rem_px|px)\(\s*\d".to_owned(),
            r"const \w*(TEXT|FONT)(_SIZE)?: (f32|Pixels|Rems) =".to_owned(),
            format!(r"\bt\.({roles})\s*[-+*/]\s*(px\()?\d"),
        ];
        let given = given.captures_iter(code).filter_map(|c| {
            let size = c.get(1).unwrap().as_str();
            (number.is_match(size) || !role.is_match(size)).then(|| c.get(0).unwrap().as_str())
        });
        let mut all: Vec<_> = given.collect();
        for other in others {
            all.extend(Regex::new(&other).unwrap().find_iter(code).map(|m| m.as_str()));
        }
        all
    }

    // one change in `sizes` has to reach all text, and a number written elsewhere would stay behind
    #[test]
    fn the_size_of_a_text_is_written_only_in_this_file() {
        let wrong = [
            "d.text_size(rem_px(12.))",
            "d.text_size(px(12.))",
            "d.text_size(ROW_TEXT)",
            "d.text_size(size)",
            "d.text_size(t.body - px(1.))",
            "d.text_sm()",
            "d.line_height(rem_px(16.))",
            "const TAB_FONT: Rems = rem_px(13.);",
            "let small = t.body - px(1.);",
        ];
        for code in wrong {
            assert!(!by_hand(code).is_empty(), "{code} is let through");
        }
        for code in [
            "d.text_size(theme(cx).body)",
            "d.text_size(if big { t.large } else { t.body })",
        ] {
            assert!(by_hand(code).is_empty(), "{code} is refused");
        }
        let mut files = Vec::new();
        sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        assert!(files.len() > 100);
        let mut found = Vec::new();
        for file in files {
            let code = std::fs::read_to_string(&file).unwrap();
            found.extend(by_hand(&code).into_iter().map(|c| format!("{}: {c}", file.display())));
        }
        assert!(found.is_empty(), "use a size of the theme:\n{}", found.join("\n"));
    }

    #[test]
    fn bold_is_about_a_pixel_larger_and_a_weight_heavier() {
        let (regular, bold) = (Theme::dark_at(TextSize::Regular), Theme::dark_at(TextSize::Bold));
        for (r, b) in [(regular.panel_title, bold.panel_title), (regular.caption, bold.caption)] {
            let grown = b - r;
            assert!(grown >= px(0.75) && grown <= px(1.25), "{grown:?}");
        }
        assert_eq!(bold.weight_body, FontWeight::MEDIUM);
        assert_eq!(bold.weight_medium, FontWeight::SEMIBOLD);
        assert_eq!(regular.weight_body, FontWeight::NORMAL);
        assert_eq!(
            Theme::dark_at(TextSize::Bigger).weight_medium,
            FontWeight::MEDIUM,
            "bigger only grows"
        );
    }

    #[test]
    fn the_text_size_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        Prefs::load(path.clone()).set(TextSize::KEY, &TextSize::Bigger);
        assert_eq!(
            Prefs::load(path.clone()).get::<TextSize>(TextSize::KEY),
            Some(TextSize::Bigger)
        );
        std::fs::write(&path, "\"display.text_size\" = \"huge\"\n").unwrap();
        assert_eq!(
            Prefs::load(path).get::<TextSize>(TextSize::KEY),
            None,
            "an unknown level falls back to regular"
        );
    }

    #[test]
    fn system_follows_the_desktop_and_is_dark_when_it_has_not_said() {
        use ThemeMode::{Dark, Light};
        assert_eq!(Appearance::default(), Appearance::System);
        assert_eq!(Appearance::System.resolve(Some(Light)), Light);
        assert_eq!(Appearance::System.resolve(Some(Dark)), Dark);
        assert_eq!(
            Appearance::System.resolve(None),
            Dark,
            "no portal answer keeps the app's own look"
        );
        for desktop in [None, Some(Light), Some(Dark)] {
            assert_eq!(
                Appearance::Light.resolve(desktop),
                Light,
                "a choice overrides the desktop"
            );
            assert_eq!(Appearance::Dark.resolve(desktop), Dark);
        }
    }

    #[test]
    fn only_a_change_in_the_window_appearance_is_the_desktop_speaking() {
        use ThemeMode::{Dark, Light};
        let mut look = Look::default();
        assert!(!look.window_reported(Light), "the first report is gpui's default");
        assert!(!look.window_reported(Light), "a repeat on an unrelated window event");
        assert_eq!(
            look.appearance.resolve(look.desktop),
            Dark,
            "with no portal, System stays dark"
        );
        assert!(look.window_reported(Dark));
        assert_eq!(look.desktop, Some(Dark));
        assert!(look.window_reported(Light), "the desktop's toggle");
        assert_eq!(look.appearance.resolve(look.desktop), Light);
    }

    #[test]
    fn the_portal_colour_scheme_reads_as_gpui_reads_it() {
        assert_eq!(color_scheme(1), Some(ThemeMode::Dark));
        assert_eq!(color_scheme(2), Some(ThemeMode::Light));
        assert_eq!(
            color_scheme(0),
            Some(ThemeMode::Light),
            "matches the live updates, which report no preference as light"
        );
        assert_eq!(color_scheme(7), None);
    }

    #[test]
    fn the_appearance_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.toml");
        Prefs::load(path.clone()).set(Appearance::KEY, &Appearance::Light);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            "\"display.appearance\" = \"light\"",
            "readable when edited by hand"
        );
        assert_eq!(
            Prefs::load(path.clone()).get::<Appearance>(Appearance::KEY),
            Some(Appearance::Light)
        );
        std::fs::write(&path, "\"display.appearance\" = \"sepia\"\n").unwrap();
        assert_eq!(Prefs::load(path).get::<Appearance>(Appearance::KEY), None);
    }

    #[test]
    fn the_light_palette_replaces_every_colour_and_keeps_every_size() {
        let (dark, light) = (
            Theme::at(ThemeMode::Dark, TextSize::Bigger),
            Theme::at(ThemeMode::Light, TextSize::Bigger),
        );
        let colours = |t: &Theme| {
            [
                t.window,
                t.panel,
                t.card,
                t.card_hover,
                t.hairline,
                t.tooltip,
                t.selection,
                t.row_selected,
                t.strip,
                t.strip_border,
                t.strip_active,
                t.control,
                t.control_border,
                t.text,
                t.text_secondary,
                t.text_tertiary,
                t.faint,
                t.wash,
                t.scrim,
                t.green,
                t.orange,
                t.red,
                t.blue,
                t.teal,
                t.purple,
                t.pink,
                t.indigo,
                t.green_text,
                t.orange_text,
                t.red_text,
                t.blue_text,
                t.teal_text,
                t.purple_text,
                t.pink_text,
                t.indigo_text,
            ]
        };
        // a colour left out of the light constructor would silently keep its dark value
        for (i, (d, l)) in colours(&dark).into_iter().zip(colours(&light)).enumerate() {
            assert_ne!(d, l, "colour {i} is the same in both palettes");
        }
        assert!(light.window.l > 0.9 && dark.window.l < 0.2);
        assert!(
            light.text.l < 0.1 && dark.text.l > 0.9,
            "text contrasts with its window"
        );
        assert_eq!((dark.mode, light.mode), (ThemeMode::Dark, ThemeMode::Light));
        assert_eq!(light.caption, dark.caption);
        assert_eq!(light.page_padding, dark.page_padding);
        assert_eq!(light.weight_body, dark.weight_body);
    }

    fn over(top: Hsla, below: Hsla) -> Hsla {
        let (t, b) = (top.to_rgb(), below.to_rgb());
        let mix = |t_: f32, b_: f32| t_ * t.a + b_ * (1. - t.a);
        gpui::Rgba {
            r: mix(t.r, b.r),
            g: mix(t.g, b.g),
            b: mix(t.b, b.b),
            a: 1.,
        }
        .into()
    }

    fn contrast(ink: Hsla, surface: Hsla) -> f32 {
        fn luminance(c: Hsla) -> f32 {
            let c = c.to_rgb();
            let lin = |v: f32| match v <= 0.04045 {
                true => v / 12.92,
                false => ((v + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
        }
        let (a, b) = (luminance(over(ink, surface)), luminance(surface));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    fn surfaces(t: &Theme) -> Vec<(&'static str, Hsla)> {
        let on = |tint: Hsla| (over(tint, t.window), over(tint, over(t.panel, t.window)));
        let sidebar = over(t.panel.opacity(0.5), t.window);
        let (window, panel) = on(gpui::transparent_black());
        let (card_window, card) = on(t.card);
        let (hover_window, hover) = on(t.wash.opacity(ROW_HOVER));
        let (selected_window, selected) = on(t.row_selected);
        let (new_window, new) = on(t.green.opacity(0.14));
        vec![
            ("window", window),
            ("sidebar", sidebar),
            ("panel", panel),
            ("card", card),
            ("card/win", card_window),
            ("strip", over(t.strip, t.window)),
            ("hover", hover),
            ("hover/win", hover_window),
            ("hover card", over(t.card_hover, panel)),
            ("selected", selected),
            ("sel/win", selected_window),
            ("picked", over(t.selection, panel)),
            ("picked/side", over(t.selection, sidebar)),
            ("new", new),
            ("new/win", new_window),
            ("popover", t.tooltip),
            ("pop hover", over(t.card_hover, t.tooltip)),
            ("pop select", over(t.row_selected, t.tooltip)),
        ]
    }

    #[test]
    fn everything_written_can_be_read_on_every_surface() {
        const READABLE: f32 = 4.5;
        let mut weak = Vec::new();
        for t in [Theme::dark(), Theme::light_at(TextSize::Regular)] {
            let surfaces = surfaces(&t);
            println!("\n{:?}", t.mode);
            print!("{:<14}", "");
            surfaces.iter().for_each(|(name, _)| print!("{name:>12}"));
            println!();
            let mut check = |name: &str, ink: Hsla, on: &[(&str, Hsla)]| {
                print!("{name:<14}");
                for (surface, colour) in on {
                    let ratio = contrast(ink, *colour);
                    print!("{ratio:>12.2}");
                    if ratio < READABLE {
                        weak.push(format!("{:?} {name} on {surface}: {ratio:.2}", t.mode));
                    }
                }
                println!();
            };
            let names = ["green", "orange", "red", "blue", "teal", "purple", "pink", "indigo"];
            let accents: Vec<_> = names.into_iter().zip(t.accents().map(|(fill, _)| fill)).collect();
            check("text", t.text, &surfaces);
            check("secondary", t.text_secondary, &surfaces);
            check("tertiary", t.text_tertiary, &surfaces);
            for (name, fill) in &accents {
                check(name, t.ink(*fill), &surfaces);
            }
            println!("in a badge of its own colour");
            let badge = |fill: Hsla, on: &[&str]| -> Vec<_> {
                let on = surfaces.iter().filter(|(name, _)| on.contains(name));
                on.map(|(name, below)| (*name, over(fill.opacity(fill.a * 0.16), *below)))
                    .collect()
            };
            let still = ["window", "panel", "card"];
            let rows = ["window", "panel", "card", "hover", "hover/win", "selected", "sel/win"];
            check("secondary", t.text_secondary, &badge(t.text_secondary, &rows));
            check("blue", t.ink(t.blue), &badge(t.blue, &rows));
            for (name, fill) in &accents {
                check(name, t.ink(*fill), &badge(*fill, &still));
            }
        }
        assert!(weak.is_empty(), "below {READABLE}:1\n{}", weak.join("\n"));
    }

    #[test]
    fn writing_in_a_colour_keeps_its_hue_and_leaves_greys_alone() {
        for t in [Theme::dark(), Theme::light_at(TextSize::Regular)] {
            for (fill, text) in t.accents() {
                assert_eq!(t.ink(fill), text);
                assert_eq!(t.ink(fill.opacity(0.2)), text, "a pale fill is still written in full");
            }
            let heat = |degrees: f32| t.ink(gpui::hsla(degrees / 360., 0.68, 0.56, 1.));
            assert_eq!([0., 45., 135.].map(heat), [t.red_text, t.orange_text, t.green_text]);
            assert_eq!(t.ink(t.text_secondary), t.text_secondary);
        }
    }

    #[test]
    fn secondary_and_tertiary_text_stay_apart() {
        for t in [Theme::dark(), Theme::light_at(TextSize::Regular)] {
            let on = over(t.panel, t.window);
            let ratios = [t.text, t.text_secondary, t.text_tertiary].map(|ink| contrast(ink, on));
            for step in ratios.windows(2) {
                assert!(step[0] / step[1] > 1.3, "{:?}: {ratios:.2?}", t.mode);
            }
        }
    }

    #[test]
    fn marks_and_lines_stand_out_on_white() {
        let t = Theme::light_at(TextSize::Regular);
        for (n, (fill, _)) in t.accents().into_iter().enumerate() {
            let ratio = contrast(fill, t.panel);
            assert!(ratio >= 3., "accent {n} is {ratio:.2}:1 on white");
        }
    }
}
