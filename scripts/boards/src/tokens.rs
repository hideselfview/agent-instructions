//! A design system's `tokens.css`, written from its `design/system/tokens.json`:
//! one custom property per token and one class per text style, laid out as the
//! claude.ai Design System page compiles it. The boards load it, and
//! `builds design tokens-css DIR` writes the file into a worktree for other
//! tools that load it there; both read the tokens through `Source`.
//!
//! The stylesheet, in order:
//!
//! - one block of color properties per theme in `color.themes`, the first
//!   theme's block on `:root` too. A color token's value is one value for
//!   every theme, or an object of one value per theme id;
//! - one `:root` block holding every token of the other families (`spacing`,
//!   `radius` and the like, in the file's order), each followed by
//!   `--<token>-ios` where the token gives its iOS length in `ios`, a
//!   `--font-<key>` property per font stack in `type.families`, and for each
//!   text style of `type.groups` its `--type-<style>-size`,
//!   `--type-<style>-weight` and, where the style names one,
//!   `--type-<style>-line-height`, so that a component's CSS takes its text
//!   metrics from a style. A style whose `ios` names one of Apple's iOS text
//!   styles also gets `--type-<style>-ios-size` and `-ios-line-height`, from
//!   that iOS style's metrics at the default (Large) Dynamic Type size
//!   (`IOS_TEXT_STYLES`), and `--type-<style>-ios-weight`, the style's own
//!   weight, since the apps draw iOS text at the style's weight;
//! - one class per text style, in the font family its group names unless the
//!   style names its own, which sets the style's metrics from those
//!   properties, and for a style with iOS metrics a class `.<style>-ios`
//!   that sets those in the same font family and letter spacing.

use std::fmt;
use std::marker::PhantomData;

use serde::de::{Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Context, Result, fail};

/// Where a worktree's tokens are, and where their stylesheet goes.
pub const TOKENS_JSON: &str = "design/system/tokens.json";
pub const TOKENS_CSS: &str = "design/system/tokens.css";

/// An object's entries in the order the file has them.
struct Ordered<V>(Vec<(String, V)>);

impl<'de, V: Deserialize<'de>> Deserialize<'de> for Ordered<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct Entries<V>(PhantomData<V>);
        impl<'de, V: Deserialize<'de>> Visitor<'de> for Entries<V> {
            type Value = Ordered<V>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_map(Entries(PhantomData))
    }
}

/// A value written into the stylesheet as it is: text, or a number.
#[derive(Deserialize)]
#[serde(untagged)]
enum Scalar {
    Text(String),
    Number(serde_json::Number),
}

impl fmt::Display for Scalar {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Scalar::Text(text) => f.write_str(text),
            Scalar::Number(number) => write!(f, "{number}"),
        }
    }
}

#[derive(Deserialize)]
struct Tokens {
    name: String,
    color: Colors,
    #[serde(rename = "type")]
    text: Text,
    /// Every other entry: `version` and `meta`, and the other families.
    #[serde(flatten)]
    rest: Ordered<Value>,
}

/// Entries of tokens.json that hold no tokens.
const NOT_FAMILIES: [&str; 2] = ["version", "meta"];

#[derive(Deserialize)]
struct Colors {
    themes: Vec<Theme>,
    tokens: Vec<ColorToken>,
}

/// A color theme of the tokens: the id its `data-theme` names, and its
/// name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Theme {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
struct ColorToken {
    name: String,
    value: ColorValue,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorValue {
    Every(Scalar),
    PerTheme(std::collections::BTreeMap<String, Scalar>),
}

#[derive(Deserialize)]
struct Family {
    tokens: Vec<Token>,
}

#[derive(Deserialize)]
struct Token {
    name: String,
    value: Scalar,
    /// The token's length on iOS, where it differs from the Mac's or the
    /// design system names it.
    ios: Option<Scalar>,
}

#[derive(Deserialize)]
struct Text {
    families: Ordered<String>,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    family: String,
    styles: Vec<Style>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Style {
    name: String,
    family: Option<String>,
    font_size: Scalar,
    font_weight: Scalar,
    line_height: Option<Scalar>,
    letter_spacing: Option<Scalar>,
    /// The name of the iOS text style the style is drawn in on iOS, a key
    /// of `IOS_TEXT_STYLES`.
    ios: Option<String>,
    /// The words the design system shows the style in.
    sample: Option<String>,
    usage: Option<String>,
}

/// One of Apple's iOS text styles at the default (Large) Dynamic Type size:
/// its name as UIKit and SwiftUI give it, and its size and line height in
/// points.
pub struct IosTextStyle {
    pub name: &'static str,
    pub size: u32,
    pub line_height: u32,
}

/// Apple's iOS text styles at the default (Large) Dynamic Type size.
pub const IOS_TEXT_STYLES: [IosTextStyle; 11] = [
    ios_style("largeTitle", 34, 41),
    ios_style("title", 28, 34),
    ios_style("title2", 22, 28),
    ios_style("title3", 20, 25),
    ios_style("headline", 17, 22),
    ios_style("body", 17, 22),
    ios_style("callout", 16, 21),
    ios_style("subheadline", 15, 20),
    ios_style("footnote", 13, 18),
    ios_style("caption", 12, 16),
    ios_style("caption2", 11, 13),
];

const fn ios_style(name: &'static str, size: u32, line_height: u32) -> IosTextStyle {
    IosTextStyle {
        name,
        size,
        line_height,
    }
}

/// One set of a text style's metrics as the stylesheet writes it: the name
/// of the class that sets them, which also names their custom properties
/// (`--type-<name>-size`), and each metric as the CSS property it sets, the
/// suffix of its custom property, and its value.
struct Face {
    name: String,
    metrics: Vec<(&'static str, &'static str, String)>,
}

impl Face {
    /// The custom property that holds the metric <suffix>.
    fn property(&self, suffix: &str) -> String {
        format!("--type-{}-{suffix}", self.name)
    }
}

impl Style {
    /// The style's sets of metrics: the Mac's, then, when the style names
    /// an iOS text style, that style's size and line height at the style's
    /// own weight. Fails when `ios` names no iOS text style.
    fn faces(&self) -> Result<Vec<Face>> {
        let mut metrics = vec![
            ("font-size", "size", self.font_size.to_string()),
            ("font-weight", "weight", self.font_weight.to_string()),
        ];
        if let Some(height) = &self.line_height {
            metrics.push(("line-height", "line-height", height.to_string()));
        }
        let mut faces = vec![Face {
            name: self.name.clone(),
            metrics,
        }];
        if let Some(ios) = &self.ios {
            let Some(found) = IOS_TEXT_STYLES.iter().find(|style| style.name == ios) else {
                let names: Vec<&str> = IOS_TEXT_STYLES.iter().map(|style| style.name).collect();
                fail!(
                    "text style {} names the iOS text style {ios}, which is none of Apple's: {}",
                    self.name,
                    names.join(", ")
                );
            };
            faces.push(Face {
                name: format!("{}-ios", self.name),
                metrics: vec![
                    ("font-size", "size", format!("{}px", found.size)),
                    ("font-weight", "weight", self.font_weight.to_string()),
                    (
                        "line-height",
                        "line-height",
                        format!("{}px", found.line_height),
                    ),
                ],
            });
        }
        Ok(faces)
    }

    /// The CSS declarations of <face>, one of the style's sets of metrics,
    /// with <font_family> as its font-family's value and <metric> giving
    /// each metric's value from its suffix and value.
    fn declarations(
        &self,
        face: &Face,
        font_family: String,
        metric: impl Fn(&str, &str) -> String,
    ) -> Vec<String> {
        let mut declarations = vec![format!("font-family: {font_family}")];
        for (css, suffix, value) in &face.metrics {
            declarations.push(format!("{css}: {}", metric(suffix, value)));
        }
        if let Some(spacing) = &self.letter_spacing {
            declarations.push(format!("letter-spacing: {spacing}"));
        }
        declarations
    }
}

impl ColorToken {
    /// The token's value in theme <id>.
    fn value_in(&self, id: &str) -> Result<&Scalar> {
        match &self.value {
            ColorValue::Every(value) => Ok(value),
            ColorValue::PerTheme(values) => match values.get(id) {
                Some(value) => Ok(value),
                None => fail!("color {} has no value for theme {id}", self.name),
            },
        }
    }
}

impl Tokens {
    /// The families of tokens other than the colors and the text styles, in
    /// the file's order.
    fn families(&self) -> Result<Vec<Family>> {
        self.rest
            .0
            .iter()
            .filter(|(name, _)| !NOT_FAMILIES.contains(&name.as_str()))
            .map(|(name, body)| {
                Family::deserialize(body).context(|| format!("reading the tokens of family {name}"))
            })
            .collect()
    }
}

/// A tokens.json's color themes: one or more, in the file's order.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Themes(Vec<Theme>);

impl Themes {
    /// The first theme, which tokens.css also writes on `:root`.
    pub fn first(&self) -> &Theme {
        &self.0[0]
    }
}

impl std::ops::Deref for Themes {
    type Target = [Theme];
    fn deref(&self) -> &[Theme] {
        &self.0
    }
}

fn parse(json: &str) -> Result<Tokens> {
    serde_json::from_str(json).context(|| "reading the tokens".to_string())
}

/// The stylesheet of the tokens in <json>, the text of a tokens.json.
pub fn tokens_css(json: &str) -> Result<String> {
    let tokens = parse(json)?;
    let mut out = vec![format!(
        "/* {}: builds design tokens-css writes this file from tokens.json */",
        tokens.name
    )];
    for (at, theme) in tokens.color.themes.iter().enumerate() {
        let id = &theme.id;
        let mut block = vec![if at == 0 {
            format!(":root, [data-theme=\"{id}\"] {{")
        } else {
            format!("[data-theme=\"{id}\"] {{")
        }];
        for token in &tokens.color.tokens {
            block.push(format!("  --{}: {};", token.name, token.value_in(id)?));
        }
        block.push("}".to_string());
        out.push(block.join("\n"));
    }
    let mut root = vec![":root {".to_string()];
    for family in tokens.families()? {
        for token in &family.tokens {
            root.push(format!("  --{}: {};", token.name, token.value));
            if let Some(ios) = &token.ios {
                root.push(format!("  --{}-ios: {ios};", token.name));
            }
        }
    }
    for (key, stack) in &tokens.text.families.0 {
        root.push(format!("  --font-{key}: {stack};"));
    }
    let mut classes = Vec::new();
    for group in &tokens.text.groups {
        for style in &group.styles {
            let family = style.family.as_ref().unwrap_or(&group.family);
            for face in style.faces()? {
                for (_, suffix, value) in &face.metrics {
                    root.push(format!("  {}: {value};", face.property(suffix)));
                }
                classes.push(format!(
                    ".{} {{ {}; }}",
                    face.name,
                    style
                        .declarations(&face, format!("var(--font-{family})"), |suffix, _| {
                            format!("var({})", face.property(suffix))
                        })
                        .join("; ")
                ));
            }
        }
    }
    root.push("}".to_string());
    out.push(root.join("\n"));
    out.extend(classes);
    Ok(out.join("\n") + "\n")
}

/// What a page shows of a design system's text styles without its
/// stylesheet: each style as CSS declarations that name its font stack,
/// with the words to draw it in.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Specimen {
    pub styles: Vec<TextSpecimen>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpecimen {
    pub name: String,
    /// The style's declarations, as one `style` attribute's text.
    pub css: String,
    /// The style's sample, else its usage, else its name.
    pub words: String,
}

/// The colors of a tokens.json: its themes, each color with its value in
/// each theme, and the value of each token of the other families, such as an
/// opacity.
#[derive(Debug)]
pub struct ColorValues {
    pub themes: Themes,
    /// Each color's name and its value in each theme, in the themes' order,
    /// in the file's order.
    pub colors: Vec<(String, Vec<String>)>,
    /// The other families' tokens, by name.
    pub scalars: std::collections::BTreeMap<String, String>,
}

/// The colors of the tokens in <json>, the text of a tokens.json. Fails when
/// the tokens name no theme, or a color has no value for one.
pub fn color_values(json: &str) -> Result<ColorValues> {
    let tokens = parse(json)?;
    if tokens.color.themes.is_empty() {
        fail!("the tokens name no color theme");
    }
    let mut colors = Vec::new();
    for token in &tokens.color.tokens {
        let values = tokens
            .color
            .themes
            .iter()
            .map(|theme| Ok(token.value_in(&theme.id)?.to_string()))
            .collect::<Result<Vec<_>>>()?;
        colors.push((token.name.clone(), values));
    }
    let mut scalars = std::collections::BTreeMap::new();
    for family in tokens.families()? {
        for token in family.tokens {
            scalars.insert(token.name, token.value.to_string());
        }
    }
    Ok(ColorValues {
        themes: Themes(tokens.color.themes),
        colors,
        scalars,
    })
}

/// The specimen of the text styles in <json>, the text of a tokens.json:
/// each style in its Mac metrics, then, for a style that names an iOS text
/// style, in its iOS metrics as `<style>-ios`. Fails where `tokens_css`
/// does, and on a text style whose family names no font stack.
pub fn specimen(json: &str) -> Result<Specimen> {
    let tokens = parse(json)?;
    let mut styles = Vec::new();
    for group in &tokens.text.groups {
        for style in &group.styles {
            let family = style.family.as_ref().unwrap_or(&group.family);
            let Some((_, stack)) = tokens.text.families.0.iter().find(|(key, _)| key == family)
            else {
                fail!(
                    "text style {} is in the family {family}, which the tokens give no font stack",
                    style.name
                );
            };
            let words = style
                .sample
                .clone()
                .or_else(|| style.usage.clone())
                .unwrap_or_else(|| style.name.clone());
            for face in style.faces()? {
                styles.push(TextSpecimen {
                    css: style
                        .declarations(&face, stack.clone(), |_, value| value.to_string())
                        .join("; "),
                    name: face.name,
                    words: words.clone(),
                });
            }
        }
    }
    Ok(Specimen { styles })
}

#[cfg(test)]
#[path = "tokens_tests.rs"]
mod tests;
