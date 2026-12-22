//! How a story is shown: its layout, its type and how alive its page is.
//! Picked in Settings › Appearance, kept as one line of the config
//! (`look`): the key of every choice, in any order, so a build that knows
//! fewer (or more) reads the ones it shares.

use crate::text::{FontId, Style};
use crate::theme;

/// One of a few named choices, shown as a segmented control.
pub trait Choice: Copy + PartialEq + Default + 'static {
    /// Every choice, in the order shown.
    const ALL: &'static [Self];

    /// Its name in the settings, and its word in the config.
    fn names(self) -> (&'static str, &'static str);

    /// The choice at `index` of [`Choice::ALL`].
    #[must_use]
    fn at(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }

    /// Where it stands in [`Choice::ALL`].
    #[must_use]
    fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }

    /// The names of every choice.
    #[must_use]
    fn labels() -> Vec<&'static str> {
        Self::ALL.iter().map(|c| c.names().0).collect()
    }

    /// The choice named among `words`, else the default.
    #[must_use]
    fn read(words: &str) -> Self {
        let named = |c: &&Self| words.split_whitespace().any(|w| w == c.names().1);
        Self::ALL.iter().find(named).copied().unwrap_or_default()
    }
}

/// How messages are set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// Bubbles beside portraits, the user's on the right.
    #[default]
    Bubbles,
    /// Like a page of a book: no boxes, each speaker's name in their colour.
    Novel,
}

impl Choice for Layout {
    const ALL: &'static [Self] = &[Self::Bubbles, Self::Novel];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Bubbles => ("Bubbles", "bubbles"),
            Self::Novel => ("Novel", "novel"),
        }
    }
}

/// How large the story is set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Size {
    /// More on the page.
    Small,
    /// The size it was drawn for.
    #[default]
    Medium,
    /// Easier on the eyes.
    Large,
    /// Read from the sofa.
    Huge,
}

impl Choice for Size {
    const ALL: &'static [Self] = &[Self::Small, Self::Medium, Self::Large, Self::Huge];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Small => ("Small", "small"),
            Self::Medium => ("Medium", "medium"),
            Self::Large => ("Large", "large"),
            Self::Huge => ("Huge", "huge"),
        }
    }
}

/// The face the story is set in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Face {
    /// Literata, a book's.
    #[default]
    Serif,
    /// Inter, the interface's.
    Sans,
}

impl Choice for Face {
    const ALL: &'static [Self] = &[Self::Serif, Self::Sans];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Serif => ("Serif", "serif"),
            Self::Sans => ("Sans", "sans"),
        }
    }
}

/// What lies behind a story.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Atmosphere {
    /// A plain page.
    Off,
    /// The world's picture, and the scene's weather holding still.
    Still,
    /// The same, moving.
    #[default]
    Living,
}

impl Choice for Atmosphere {
    const ALL: &'static [Self] = &[Self::Off, Self::Still, Self::Living];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Off => ("Off", "plain"),
            Self::Still => ("Still", "still"),
            Self::Living => ("Living", "living"),
        }
    }
}

/// Whether the characters keep private thoughts between turns, and whether
/// the cast panel tells them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InnerLife {
    /// They do, and the user reads along with everyone.
    #[default]
    Shown,
    /// They do, and the user finds out in the story.
    Secret,
    /// They don't: the model is never asked for them nor sent any, which
    /// leaves a small one less to keep track of.
    Off,
}

impl Choice for InnerLife {
    const ALL: &'static [Self] = &[Self::Shown, Self::Secret, Self::Off];

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Shown => ("Shown", "thoughts"),
            Self::Secret => ("Secret", "secrets"),
            Self::Off => ("Off", "mindless"),
        }
    }
}

/// Every choice about how stories are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    /// How messages are set.
    pub layout: Layout,
    /// How large.
    pub size: Size,
    /// In which face.
    pub face: Face,
    /// What lies behind them.
    pub atmosphere: Atmosphere,
    /// What becomes of the characters' private thoughts.
    pub inner_life: InnerLife,
}

impl Look {
    /// Reads the config's line; what it does not name is the default.
    #[must_use]
    pub fn parse(line: Option<&str>) -> Self {
        let words = line.unwrap_or_default();
        Self {
            layout: Layout::read(words),
            size: Size::read(words),
            face: Face::read(words),
            atmosphere: Atmosphere::read(words),
            inner_life: InnerLife::read(words),
        }
    }

    /// The config's line.
    #[must_use]
    pub fn key(self) -> String {
        let words = [
            self.layout.names().1,
            self.size.names().1,
            self.face.names().1,
            self.atmosphere.names().1,
            self.inner_life.names().1,
        ];
        words.join(" ")
    }

    /// Whether the model keeps the characters' private thoughts.
    #[must_use]
    pub fn minds(self) -> bool {
        self.inner_life != InnerLife::Off
    }

    /// The style the story's prose is set in.
    #[must_use]
    pub fn prose(self) -> Style {
        let step = match self.size {
            Size::Small => -1.5,
            Size::Medium => 0.0,
            Size::Large => 2.0,
            Size::Huge => 4.5,
        };
        match self.face {
            Face::Serif => Style { size: theme::PROSE.size + step, ..theme::PROSE },
            // Inter runs larger than Literata at the same size.
            Face::Sans => Style { font: FontId::REGULAR, size: theme::PROSE.size - 0.75 + step, line_height: 1.6 },
        }
    }

    /// The style of a scene card.
    #[must_use]
    pub fn scene(self) -> Style {
        let font = if self.face == Face::Serif { FontId::SERIF_ITALIC } else { FontId::ITALIC };
        Style { font, size: self.prose().size - 0.5, ..theme::SCENE }
    }
}

/// The weather a scene has, drawn behind its story.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weather {
    /// Steady rain.
    Rain,
    /// Rain, and the sky lighting up far away.
    Storm,
    /// Slow flakes.
    Snow,
    /// Banks of mist.
    Fog,
    /// Sparks rising from a fire.
    Embers,
    /// Blossom or leaves on the wind.
    Petals,
    /// A clear night sky.
    Stars,
    /// Dust in the light, or fireflies.
    Motes,
}

/// Words that mean each weather, the most telling first: a scene in "a
/// snowstorm" snows, one with "a fire crackling while it rains" rains.
const SIGNS: [(Weather, &[&str]); 8] = [
    (Weather::Snow, &["snow", "snowing", "snowfall", "snowstorm", "blizzard", "snowy", "snowflakes", "sleet"]),
    (Weather::Storm, &["storm", "thunder", "thunderstorm", "lightning", "tempest", "hurricane", "stormy"]),
    (Weather::Rain, &["rain", "raining", "rainy", "drizzle", "downpour", "drizzling", "rainfall", "rains"]),
    (Weather::Fog, &["fog", "foggy", "mist", "misty", "haze", "smog", "steam", "steamy"]),
    (Weather::Petals, &["petals", "blossom", "blossoms", "cherry", "orchard", "garden", "meadow", "autumn", "leaves"]),
    (
        Weather::Embers,
        &["embers", "ember", "campfire", "bonfire", "forge", "fire", "flames", "burning", "volcano", "lava", "pyre"],
    ),
    (
        Weather::Stars,
        &["stars", "starlit", "starry", "space", "orbit", "starship", "spaceship", "constellations", "moonlit", "moon"],
    ),
    (
        Weather::Motes,
        &["fireflies", "dust", "candle", "candles", "candlelight", "lantern", "lanterns", "attic", "library"],
    ),
];

impl Weather {
    /// The weather `scene` tells of, if it does.
    #[must_use]
    pub fn of(scene: &str) -> Option<Self> {
        let lower = scene.to_lowercase();
        let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let told = |sign: &&str| {
            words.iter().enumerate().any(|(i, word)| {
                // "no rain", "the rain has stopped": it does not.
                let denied = i > 0 && matches!(words[i - 1], "no" | "without" | "not" | "never");
                let over =
                    words.iter().skip(i + 1).take(3).any(|w| matches!(*w, "stopped" | "ended" | "over" | "gone"));
                word == sign && !denied && !over
            })
        };
        SIGNS.iter().find(|(_, signs)| signs.iter().any(&told)).map(|(weather, _)| *weather)
    }

    /// Its number in the shader.
    #[must_use]
    pub fn code(self) -> f32 {
        match self {
            Self::Rain => 1.0,
            Self::Storm => 2.0,
            Self::Snow => 3.0,
            Self::Fog => 4.0,
            Self::Embers => 5.0,
            Self::Petals => 6.0,
            Self::Stars => 7.0,
            Self::Motes => 8.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_survives_the_config() {
        let look = Look {
            layout: Layout::Novel,
            size: Size::Large,
            face: Face::Sans,
            atmosphere: Atmosphere::Still,
            inner_life: InnerLife::Off,
        };
        assert_eq!(Look::parse(Some(&look.key())), look);
        assert_eq!(Look::parse(None), Look::default());
        // Unknown words and missing ones cost only themselves.
        assert_eq!(Look::parse(Some("novel gigantic")), Look { layout: Layout::Novel, ..Look::default() });
        assert!((Look::default().prose().size - theme::PROSE.size).abs() < f32::EPSILON);
    }

    #[test]
    fn a_scene_tells_its_weather() {
        let of = Weather::of;
        assert_eq!(of("The night market; paper lanterns, rain on canvas awnings."), Some(Weather::Rain));
        assert_eq!(of("A cabin in a blizzard, the fire burning low"), Some(Weather::Snow));
        assert_eq!(of("The bridge of a starship"), Some(Weather::Stars));
        assert_eq!(of("The courtyard. The rain has stopped."), None);
        assert_eq!(of("A hall with no fire"), None);
        // Whole words: a train is no rain.
        assert_eq!(of("On the train to Brno"), None);
        assert_eq!(of(""), None);
    }
}
