//! Wire grammar shared by server-side resource resolution and native clients.
//! No HTML, executable attributes, arbitrary calls or filesystem access.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hour {
    pub time: String,
    pub celsius: f64,
    pub rain: Option<u8>,
    pub condition: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resource {
    Forecast {
        place: String,
        zone: String,
        hours: Vec<Hour>,
        fahrenheit: bool,
    },
    Artwork {
        title: String,
        artist: String,
        url: String,
        source: String,
        tracks: Vec<String>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub id: usize,
    pub tag: String,
    pub text: String,
    pub props: BTreeMap<String, String>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn get(&self, key: &str) -> &str {
        self.props.get(key).map_or("", String::as_str)
    }

    pub fn walk(&self, f: &mut impl FnMut(&Node)) {
        f(self);
        for child in &self.children {
            child.walk(f);
        }
    }
}

pub type Resources = BTreeMap<usize, Resource>;

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub root: Node,
    pub resources: Resources,
}

pub const DATA: &str = "\n@data ";
pub const MAX_SOURCE: usize = 32 * 1024;

fn properties(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "Row" | "Column" | "Stack" | "Caption" | "Tabs" | "TemperatureChart"
        | "PrecipitationChart" => "",
        "Grid" => "columns",
        "Tab" => "label",
        "Image" => "query aspect artist kind url fit",
        "Tracks" => "album artist",
        "Weather" => "location hours unit",
        "Highlight" => "from to",
        "Callout" => "icon",
        "State" => "name value",
        "Slider" | "Stepper" => "label bind min max step suffix format",
        "Choice" | "Toggle" => "label bind",
        "Option" => "label value",
        "When" => "bind equals",
        "Reset" => "label",
        "Metric" => "label value format suffix",
        "Rating" => "label value max",
        "Chart" => "data type title subtitle categories xLabel yLabel unit",
        "Series" => "name values points",
        "Timeline" => "title subtitle unit",
        "Event" => "label at start end lane annotation",
        "Diagram" => "title subtitle directed",
        "Node" => "id label group",
        "Edge" => "from to label directed",
        "Map" => "title subtitle route",
        "Pin" => "label lat lon detail",
        "Route" => "label points",
        "Itinerary" => "title",
        "Day" => "date label",
        "Stop" => "time title kind place lat lon confirmation note",
        _ => return None,
    })
}

fn permits(parent: &str, tag: &str) -> bool {
    match (parent, tag) {
        ("Choice", "Option")
        | ("Chart", "Series" | "#")
        | ("Timeline", "Event")
        | ("Diagram", "Node" | "Edge")
        | ("Map", "Pin" | "Route")
        | ("Itinerary", "Day" | "#")
        | ("Day", "Stop")
        | ("Tabs", "Tab")
        | ("Weather", "TemperatureChart" | "PrecipitationChart" | "Highlight") => true,
        (
            "Tabs" | "Weather" | "Choice" | "Chart" | "Timeline" | "Diagram" | "Map" | "Itinerary"
            | "Day",
            _,
        )
        | (
            _,
            "Tab" | "TemperatureChart" | "PrecipitationChart" | "Highlight" | "Option" | "Series"
            | "Event" | "Node" | "Edge" | "Pin" | "Route" | "Day" | "Stop",
        ) => false,
        (
            "Image" | "State" | "Metric" | "Slider" | "Rating" | "Tracks" | "Stepper" | "Toggle"
            | "Option" | "Reset" | "Series" | "Event" | "Node" | "Edge" | "Pin" | "Route" | "Stop"
            | "TemperatureChart" | "PrecipitationChart" | "Highlight",
            _,
        ) => false,
        _ => true,
    }
}

struct Parser<'a> {
    rest: &'a str,
    count: usize,
    streaming: bool,
}

impl Parser<'_> {
    fn children(&mut self, parent: &mut Node, depth: usize) -> Result<(), String> {
        if depth > 12 {
            return Err("Components are nested too deeply".into());
        }
        loop {
            let s = self.rest.trim_start();
            if s.is_empty() {
                if depth == 0 || self.streaming {
                    return Ok(());
                }
                return Err(format!("Close <{}>", parent.tag));
            }
            if let Some(close) = s.strip_prefix("</") {
                let Some((name, tail)) = close.split_once('>') else {
                    if self.streaming {
                        return Ok(());
                    }
                    return Err("Incomplete closing tag".into());
                };
                if depth == 0 || name.trim() != parent.tag {
                    return Err("Mismatched closing tag".into());
                }
                self.rest = tail;
                return Ok(());
            }
            self.count += 1;
            if self.count > 160 {
                return Err("Too many components".into());
            }
            let mut node = Node {
                id: self.count,
                ..Default::default()
            };
            if let Some(open) = s.strip_prefix('<') {
                let mut quote = false;
                let end = open.find(|c| {
                    if c == '"' {
                        quote = !quote;
                    }
                    c == '>' && !quote
                });
                let Some(end) = end else {
                    if self.streaming {
                        return Ok(());
                    }
                    return Err("Incomplete component".into());
                };
                let raw = open[..end].trim_end();
                self.rest = &open[end + 1..];
                let attrs = raw.strip_suffix('/').unwrap_or(raw);
                let (name, mut rest) = attrs.split_once(char::is_whitespace).unwrap_or((attrs, ""));
                let allowed = properties(name).ok_or("Unknown component")?;
                if !permits(&parent.tag, name) {
                    return Err(format!("Unexpected <{name}>"));
                }
                node.tag = name.to_owned();
                while !rest.trim().is_empty() {
                    let (key, value) = rest
                        .trim_start()
                        .split_once('=')
                        .ok_or("Expected property value")?;
                    // Models often use the same milestone field names as calendars.
                    // Normalize before duplicate checks so aliases never overwrite a value.
                    let key = match (name, key.trim_end()) {
                        ("Event", "date") => "at",
                        ("Event", "title") => "label",
                        ("Event", "description" | "detail" | "note") => "annotation",
                        ("Day", "title") => "label",
                        ("Stop", "label" | "name") => "title",
                        ("Stop", "location") => "place",
                        (_, key) => key,
                    };
                    if !allowed.split_whitespace().any(|k| k == key) || node.props.contains_key(key)
                    {
                        let prop: String = key
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric())
                            .take(32)
                            .collect();
                        return Err(format!("Invalid or repeated property '{prop}' on <{name}>"));
                    }
                    let value = value.trim_start();
                    let end = match value.as_bytes().first() {
                        Some(b'"') => '"',
                        Some(b'{') => '}',
                        _ => return Err("Use quoted text or braces".into()),
                    };
                    let (value, tail) = value[1..].split_once(end).ok_or("Incomplete property")?;
                    if value.len() > 2048
                        || (!tail.is_empty() && !tail.starts_with(char::is_whitespace))
                    {
                        return Err("Invalid property".into());
                    }
                    node.props.insert(
                        key.into(),
                        value.replace("&quot;", "\"").replace("&amp;", "&"),
                    );
                    rest = tail;
                }
                if !raw.ends_with('/') {
                    self.children(&mut node, depth + 1)?;
                }
            } else {
                if !permits(&parent.tag, "#") {
                    return Err("Unexpected text in component".into());
                }
                let end = s.find('<').unwrap_or(s.len());
                node.text = s[..end].trim().into();
                node.tag = "#".into();
                self.rest = &s[end..];
            }
            parent.children.push(node);
        }
    }
}

pub fn parse(body: &str, streaming: bool) -> Result<Document, String> {
    if body.len() > 128 * 1024 {
        return Err("Reply exceeds the size limit".into());
    }
    let (source, resources) = match body.split_once(DATA) {
        Some((source, json)) => (
            source,
            serde_json::from_str(json).map_err(|_| "Invalid reply data")?,
        ),
        None => (body, Resources::new()),
    };
    if source.len() > MAX_SOURCE {
        return Err("Layout exceeds the size limit".into());
    }
    let mut root = Node::default();
    Parser {
        rest: source,
        count: 0,
        streaming,
    }
    .children(&mut root, 0)?;
    if !streaming && root.children.is_empty() {
        return Err("Empty layout".into());
    }
    Ok(Document { root, resources })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_components_keep_ids_and_do_not_accept_arbitrary_markup() {
        let s = r#"<Row><Column>**A**</Column><Image query="B > C" /></Row>"#;
        for (i, _) in s.char_indices() {
            parse(&s[..i], true).unwrap();
        }
        let doc = parse(s, false).unwrap();
        assert_eq!(doc.root.children[0].children[1].get("query"), "B > C");
        let d = parse(r#"<Timeline><Event date="1969-07-16" title="Launch" description="Florida" /></Timeline>"#,false).unwrap();
        let event = &d.root.children[0].children[0];
        assert_eq!(
            (event.get("at"), event.get("label"), event.get("annotation")),
            ("1969-07-16", "Launch", "Florida")
        );
        let trip = parse(
            r#"<Stack><Image url="https://example.org/park.jpg" aspect="16:9" fit="contain" /><Itinerary title="Ashland"><Day label="Day 1"><Stop time="09:00" label="Lithia Park" kind="sight" location="Ashland" lat={42.1913} lon={-122.7155} /></Day></Itinerary></Stack>"#,
            false,
        )
        .unwrap();
        assert_eq!(trip.root.children[0].children[0].get("fit"), "contain");
        let stop = &trip.root.children[0].children[1].children[0].children[0];
        assert_eq!(
            (stop.get("title"), stop.get("place")),
            ("Lithia Park", "Ashland")
        );
        for invalid in [
            "<Row>",
            "<Day/>",
            "<Stop title=\"Walk\"/>",
            "<Itinerary><Stop title=\"Walk\"/></Itinerary>",
            "<Row></Tabs>",
            "<Tab/>",
            "<Pin/>",
            r#"<Timeline><Event at={1} date={2}/></Timeline>"#,
            "<Option/>",
            "<Map><Image/></Map>",
            "<Chart><State/></Chart>",
            "<Choice><Option><Row/></Option></Choice>",
            "<Diagram><Edge onclick=\"x\"/></Diagram>",
            "<Timeline><Event><Callout/></Event></Timeline>",
            "<Tabs>text</Tabs>",
            "<script/>",
            "<Image onclick=\"x\"/>",
            "<Image url=\"x\" url=\"y\"/>",
            &"<Column>".repeat(50),
            &"<Image/>".repeat(161),
        ] {
            assert!(parse(invalid, false).is_err(), "{invalid}");
        }
    }
}
