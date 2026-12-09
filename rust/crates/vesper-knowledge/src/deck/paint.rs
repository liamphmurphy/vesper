//! Port of `server/internal/deck/paint.go`: a fill is a colour (a JSON string,
//! as in v1 decks) or a two-stop linear gradient (a JSON object).

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::schema::ser_f64;

/// A fill: a colour, or (when `gradient` is set) a two-stop linear gradient.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Paint {
    pub color: String,
    pub gradient: Option<Gradient>,
}

impl Paint {
    /// A solid colour fill.
    pub fn color(color: impl Into<String>) -> Self {
        Self {
            color: color.into(),
            gradient: None,
        }
    }
}

/// A linear gradient across an element's box. `angle` is in degrees,
/// clockwise from left-to-right (90 runs top to bottom); each stop is
/// `#RRGGBB` or a theme colour name, so a theme change recolours it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gradient {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(serialize_with = "ser_f64")]
    pub angle: f64,
    pub stops: Vec<String>,
}

impl Serialize for Paint {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match &self.gradient {
            Some(g) => g.serialize(s),
            None => s.serialize_str(&self.color),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Raw {
    Color(String),
    Gradient(Gradient),
}

impl<'de> Deserialize<'de> for Paint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Raw::deserialize(d)? {
            Raw::Color(color) => Paint {
                color,
                gradient: None,
            },
            Raw::Gradient(g) => Paint {
                color: String::new(),
                gradient: Some(g),
            },
        })
    }
}
