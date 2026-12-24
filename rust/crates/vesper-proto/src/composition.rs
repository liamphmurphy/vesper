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
    /// What lenient parsing dropped or rewrote. A persona sees these through
    /// `check_ui`; the reader sees them in the block's source menu.
    pub notes: Vec<String>,
}

pub const DATA: &str = "\n@data ";
pub const MAX_SOURCE: usize = 32 * 1024;
const MAX_NOTES: usize = 24;

/// Where a component may appear.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Any container, holding any children.
    Container,
    /// Any container, holding nothing.
    Leaf,
    /// Only inside the named parents (`A|B`), holding nothing unless
    /// `permits` lists its children.
    In(&'static str),
    /// Holds only its own children (listed by `permits`).
    Owner,
}

struct Tag {
    name: &'static str,
    props: &'static str,
    place: Place,
    hint: &'static str,
}

const fn tag(name: &'static str, props: &'static str, place: Place, hint: &'static str) -> Tag {
    Tag {
        name,
        props,
        place,
        hint,
    }
}

use Place::{Container, In, Leaf, Owner};

/// The whole grammar. Validation, lenient recovery and the schema card that
/// personas read are all generated from this table, so they cannot drift.
const TAGS: &[Tag] = &[
    tag("Row", "", Container, "side by side, wraps when narrow"),
    tag("Column", "", Container, "vertical"),
    tag("Stack", "", Container, "vertical"),
    tag("Grid", "columns", Container, "columns 1-4"),
    tag(
        "Box",
        "direction gap pad align justify surface tone",
        Container,
        "free layout: direction row|column, gap/pad 0-6, align/justify start|center|end|between, surface plain|raised|sunken|outline",
    ),
    tag("Card", "title tone surface", Container, "bordered panel"),
    tag("Section", "title subtitle", Container, "headed group"),
    tag(
        "Text",
        "size tone weight align",
        Container,
        "size title|headline|body|small|caption, weight regular|medium|bold, align start|center|end",
    ),
    tag("Quote", "cite", Container, "pull quote"),
    tag("Caption", "", Container, "small muted text"),
    tag(
        "Callout",
        "icon tone",
        Container,
        "icon info|tip|warning|success|umbrella",
    ),
    tag(
        "When",
        "bind equals above below not",
        Container,
        "shows children while state matches",
    ),
    tag("Badge", "label tone", Leaf, "small pill"),
    tag("Divider", "", Leaf, "rule"),
    tag("Tabs", "", Owner, "holds Tab"),
    tag("Tab", "label", In("Tabs"), "any children"),
    tag(
        "Image",
        "query url artist kind",
        Leaf,
        "url is an https page or image it shows, query names the subject, kind picks the frame; album cover: query + artist, kind album",
    ),
    tag(
        "Subject",
        "title subtitle badge kind",
        Owner,
        "profile card: first Image beside title, Facts and text; more Images are spares",
    ),
    tag("Fact", "label value", In("Subject|Item"), ""),
    tag(
        "Gallery",
        "title kind",
        Owner,
        "Images of one subject; tiles by count, the rest behind +N",
    ),
    tag(
        "List",
        "title kind",
        Owner,
        "rows: thumbnail, title, subtitle, text",
    ),
    tag("Shelf", "title kind", Owner, "sideways strip of tiles"),
    tag(
        "People",
        "title",
        Owner,
        "round portraits with name and role",
    ),
    tag("Compare", "title kind", Owner, "2-4 columns, Facts aligned"),
    tag(
        "Item",
        "title subtitle badge",
        In("List|Shelf|People|Compare"),
        "holds Image, Fact, text",
    ),
    tag(
        "Mention",
        "name subtitle kind url",
        Owner,
        "hover card on the first name in this block's text; holds Image, text",
    ),
    tag("Tracks", "album artist", Leaf, "album track list"),
    tag(
        "Weather",
        "location hours unit",
        Owner,
        "holds TemperatureChart, PrecipitationChart, Highlight",
    ),
    tag("TemperatureChart", "", In("Weather"), ""),
    tag("PrecipitationChart", "", In("Weather"), ""),
    tag("Highlight", "from to", In("Weather"), ""),
    tag("State", "name value", Leaf, "numeric state, declared once"),
    tag(
        "Slider",
        "label bind min max step suffix format",
        Leaf,
        "format currency",
    ),
    tag("Stepper", "label bind min max step suffix format", Leaf, ""),
    tag("Toggle", "label bind", Leaf, "state 0 or 1"),
    tag("Choice", "label bind", Owner, "holds 2-8 Option"),
    tag("Option", "label value", In("Choice"), "numeric value"),
    tag("Reset", "label", Leaf, ""),
    tag(
        "Metric",
        "label value format suffix",
        Leaf,
        "value is an expression",
    ),
    tag("Rating", "label value max", Leaf, ""),
    tag(
        "Chart",
        "data type title subtitle categories xLabel yLabel unit",
        Owner,
        "holds Series, or chart JSON text",
    ),
    tag(
        "Series",
        "name values points",
        In("Chart"),
        "values comma separated expressions",
    ),
    tag("Timeline", "title subtitle unit", Owner, "holds Event"),
    tag(
        "Event",
        "label at start end lane annotation",
        In("Timeline"),
        "",
    ),
    tag(
        "Diagram",
        "title subtitle directed",
        Owner,
        "holds Node, Edge",
    ),
    tag("Node", "id label group", In("Diagram"), ""),
    tag("Edge", "from to label directed", In("Diagram"), ""),
    tag("Map", "title subtitle route", Owner, "holds Pin, Route"),
    tag("Pin", "label lat lon detail", In("Map"), ""),
    tag("Route", "label points", In("Map"), ""),
    tag("Itinerary", "title", Owner, "holds Day"),
    tag("Day", "date label", In("Itinerary"), "holds Stop"),
    tag(
        "Stop",
        "time title kind place lat lon confirmation note",
        In("Day"),
        "",
    ),
];

/// What an image shows. Each kind has one frame and fit on every client, so
/// a reply names what it shows and never sizes or crops a picture itself.
pub const IMAGE_KINDS: &[&str] = &[
    "person", "group", "place", "film", "show", "book", "album", "song", "podcast", "product",
    "artwork", "food", "video", "logo",
];

/// Components whose `kind` is an image kind. Elsewhere `kind` means
/// something else (a Stop's kind, or a tone alias).
fn takes_image_kind(tag: &str) -> bool {
    matches!(
        tag,
        "Image" | "Subject" | "Gallery" | "List" | "Shelf" | "Compare" | "Mention"
    )
}

/// The kind a model wrote, with common synonyms folded in.
fn image_kind(value: &str) -> Option<&'static str> {
    let value = match value.trim().to_ascii_lowercase().as_str() {
        "movie" | "poster" => "film",
        "tv" | "series" => "show",
        "track" => "song",
        "band" => "group",
        other => return IMAGE_KINDS.iter().copied().find(|k| *k == other),
    };
    Some(value)
}

fn find(tag: &str) -> Option<&'static Tag> {
    TAGS.iter().find(|t| t.name == tag)
}

fn properties(tag: &str) -> Option<&'static str> {
    find(tag).map(|t| t.props)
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
        | ("Subject" | "Item", "Image" | "Fact" | "#")
        | ("Mention", "Image" | "#")
        | ("Gallery", "Image")
        | ("List" | "Shelf" | "People" | "Compare", "Item")
        | ("Weather", "TemperatureChart" | "PrecipitationChart" | "Highlight") => true,
        ("Day", _) => false,
        _ => {
            let parent_ok = parent.is_empty()
                || find(parent).is_none_or(|t| matches!(t.place, Container) || t.name == "Tab");
            let child_ok = tag == "#" || find(tag).is_some_and(|t| !matches!(t.place, In(_)));
            parent_ok && child_ok
        }
    }
}

/// The grammar as a compact card, one line per component, heading the
/// `vesper-ui-composition` reference of harnesses that compose well
/// (`ui_schema_card`).
pub fn schema_card() -> String {
    let mut out = String::from(
        "## Composing `ui` replies\nA fenced `ui` block is a tree of the components below; text between tags is Markdown. Attribute values are \"text\" or {expression}. Expressions use + - * / ( ), numbers and State names. Lay a reply out however best explains it: mix prose, Box, Card, Section and Text freely, nest up to 12 deep, at most 160 components. Unknown tags, attributes or misplaced children are dropped with a note, not fatal. Call `check_ui` to validate a layout before sending it when you are unsure; the `vesper-ui-composition` skill has worked examples. tone is neutral|accent|info|success|warning|danger.\n",
    );
    for t in TAGS {
        out.push('<');
        out.push_str(t.name);
        for p in t.props.split_whitespace() {
            out.push(' ');
            out.push_str(p);
        }
        out.push('>');
        match t.place {
            In(parent) => {
                out.push_str(" in ");
                out.push_str(parent);
            }
            Leaf => out.push_str(" leaf"),
            _ => (),
        }
        if !t.hint.is_empty() {
            out.push_str(": ");
            out.push_str(t.hint);
        }
        out.push('\n');
    }
    out.push_str("kind: ");
    out.push_str(&IMAGE_KINDS.join("|"));
    out.push_str(". A template's Images share its kind.\n");
    out
}

struct Parser<'a> {
    rest: &'a str,
    count: usize,
    streaming: bool,
    notes: Vec<String>,
}

fn clean(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect()
}

impl Parser<'_> {
    fn note(&mut self, note: String) {
        if self.notes.len() < MAX_NOTES && !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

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
                return Err(format!(
                    "Close <{}>",
                    parent.props.get("#tag").unwrap_or(&parent.tag)
                ));
            }
            if let Some(close) = s.strip_prefix("</") {
                let Some((name, tail)) = close.split_once('>') else {
                    if self.streaming {
                        return Ok(());
                    }
                    return Err("Incomplete closing tag".into());
                };
                let open = parent.props.get("#tag").unwrap_or(&parent.tag);
                if depth == 0 || name.trim() != open {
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
            let mut keep = true;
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
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return Err("Invalid component name".into());
                }
                let known = properties(name);
                // Unknown capitalised components keep their content as a
                // stack; lowercase names are HTML, which never renders.
                let html = name.starts_with(|c: char| c.is_ascii_lowercase());
                let allowed = match known {
                    Some(props) => props,
                    None => {
                        if html {
                            self.note(format!("Dropped HTML <{}>; use components", clean(name)));
                        }
                        keep = !html;
                        ""
                    }
                };
                let parent_tag = parent.tag.clone();
                if known.is_some() && !permits(&parent_tag, name) {
                    let inside = match find(name).map(|t| t.place) {
                        Some(In(p)) => format!(" (belongs in <{p}>)"),
                        _ => String::new(),
                    };
                    let host = if parent_tag.is_empty() {
                        "the top level"
                    } else {
                        &parent_tag
                    };
                    self.note(format!("Dropped <{name}> inside {host}{inside}"));
                    keep = false;
                }
                node.tag = if known.is_some() {
                    name.to_owned()
                } else {
                    "Stack".into()
                };
                if known.is_none() {
                    // Remember the written name so its closing tag matches.
                    node.props.insert("#tag".into(), name.to_owned());
                }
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
                        ("Callout" | "Card" | "Badge" | "Text", "variant" | "kind") => "tone",
                        ("Quote", "author" | "source") => "cite",
                        (_, key) => key,
                    };
                    let value = value.trim_start();
                    let end = match value.as_bytes().first() {
                        Some(b'"') => '"',
                        Some(b'{') => '}',
                        _ => return Err("Use quoted text or braces".into()),
                    };
                    let (value, tail) = value[1..].split_once(end).ok_or("Incomplete property")?;
                    if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                        return Err("Invalid property".into());
                    }
                    rest = tail;
                    if known.is_none() {
                        continue;
                    }
                    if !allowed.split_whitespace().any(|k| k == key) {
                        let allowed = if allowed.is_empty() { "none" } else { allowed };
                        self.note(format!(
                            "Ignored '{}' on <{name}>; allowed: {allowed}",
                            clean(key)
                        ));
                        continue;
                    }
                    // The kind picks a frame and nothing else: album covers
                    // are the only catalog lookup, and only with an artist.
                    // Vesper never searches for photos, posters or book covers.
                    let value = if key == "kind" && takes_image_kind(name) {
                        let Some(kind) = image_kind(value) else {
                            self.note(format!(
                                "Ignored kind '{}' on <{name}>; allowed: {}",
                                clean(value),
                                IMAGE_KINDS.join("|")
                            ));
                            continue;
                        };
                        kind
                    } else {
                        value
                    };
                    if node.props.contains_key(key) || value.len() > 2048 {
                        self.note(format!("Ignored repeated or oversized '{key}' on <{name}>"));
                        continue;
                    }
                    node.props.insert(
                        key.into(),
                        value.replace("&quot;", "\"").replace("&amp;", "&"),
                    );
                }
                if !raw.ends_with('/') {
                    if find(name).is_some_and(|t| matches!(t.place, Leaf | In(_)))
                        && !matches!(name, "Tab" | "Day" | "Item")
                    {
                        // A leaf written with a body: parse the body to stay
                        // in sync, then drop it.
                        let mut body = node.clone();
                        body.tag = "#leaf".into();
                        body.props.insert("#tag".into(), name.to_owned());
                        self.children(&mut body, depth + 1)?;
                        if body
                            .children
                            .iter()
                            .any(|c| c.tag != "#" || !c.text.is_empty())
                        {
                            self.note(format!("Ignored content inside <{name}>"));
                        }
                    } else {
                        self.children(&mut node, depth + 1)?;
                    }
                }
                if known.is_none() && !html {
                    // Keep an unknown wrapper's content; an empty one shows nothing.
                    keep = !node.children.is_empty();
                    self.note(if keep {
                        format!("Unknown <{}> shown as a Stack", clean(name))
                    } else {
                        format!("Dropped unknown <{}>", clean(name))
                    });
                }
            } else {
                let end = s.find('<').unwrap_or(s.len());
                node.text = s[..end].trim().into();
                node.tag = "#".into();
                self.rest = &s[end..];
                if parent.tag == "#leaf" {
                    // Collected only to report ignored content.
                } else if !permits(&parent.tag, "#") {
                    if !node.text.is_empty() {
                        self.note(format!("Dropped text inside <{}>", parent.tag));
                    }
                    keep = false;
                }
            }
            if keep {
                node.props.remove("#tag");
                parent.children.push(node);
            }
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
    let mut parser = Parser {
        rest: source,
        count: 0,
        streaming,
        notes: Vec::new(),
    };
    parser.children(&mut root, 0)?;
    if !streaming && root.children.is_empty() {
        return Err("Empty layout".into());
    }
    Ok(Document {
        root,
        resources,
        notes: parser.notes,
    })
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
            r#"<Stack><Image url="https://example.org/park.jpg" kind="place" /><Itinerary title="Ashland"><Day label="Day 1"><Stop time="09:00" label="Lithia Park" kind="sight" location="Ashland" lat={42.1913} lon={-122.7155} /></Day></Itinerary></Stack>"#,
            false,
        )
        .unwrap();
        assert_eq!(trip.root.children[0].children[0].get("kind"), "place");
        assert!(trip.notes.is_empty(), "{:?}", trip.notes);
        let stop = &trip.root.children[0].children[1].children[0].children[0];
        assert_eq!(
            (stop.get("title"), stop.get("place")),
            ("Lithia Park", "Ashland")
        );
        for invalid in [
            "<Row>",
            "<Row></Tabs>",
            "<Image query=bare/>",
            "<Day/>",
            "<Tab/>",
            "<script/>",
            "<InvestmentCalculator />",
            &"<Column>".repeat(50),
            &"<Image/>".repeat(161),
        ] {
            assert!(parse(invalid, false).is_err(), "{invalid}");
        }
        for (lenient, note) in [
            (
                "<Itinerary><Stop title=\"Walk\"/></Itinerary>",
                "Dropped <Stop>",
            ),
            ("<Map><Image/></Map>", "Dropped <Image> inside Map"),
            ("<Chart><State/></Chart>", "Dropped <State>"),
            (
                "<Diagram><Edge onclick=\"x\"/></Diagram>",
                "Ignored 'onclick'",
            ),
            ("<Tabs>text</Tabs>", "Dropped text inside <Tabs>"),
            ("<Image onclick=\"x\"/>", "allowed: query url artist kind"),
            ("<Image url=\"x\" url=\"y\"/>", "repeated"),
            (
                "<Image query=\"Lake\" aspect=\"16:9\" fit=\"contain\"/>",
                "Ignored 'aspect' on <Image>",
            ),
            (
                "<Image query=\"Lake\" fit=\"contain\"/>",
                "Ignored 'fit' on <Image>",
            ),
            (
                "<Image query=\"Dune\" kind=\"ebook\"/>",
                "Ignored kind 'ebook' on <Image>; allowed: person|group|place",
            ),
            (
                "<Image query=\"Lake\" kind=\"photo\"/>",
                "Ignored kind 'photo'",
            ),
            (
                "<Row><Sparkle size=\"2\">Hi</Sparkle></Row>",
                "Unknown <Sparkle>",
            ),
            (
                "<Row><div onclick=\"x\">hi</div>Ok</Row>",
                "Dropped HTML <div>",
            ),
            (
                "<Row><Metric label=\"A\" value={1}>junk</Metric></Row>",
                "Ignored content",
            ),
        ] {
            let doc = parse(lenient, false).unwrap();
            assert!(
                doc.notes.iter().any(|n| n.contains(note)),
                "{lenient}: {:?}",
                doc.notes
            );
        }
        let movie = parse(r#"<Image query="Midsommar" kind="movie"/>"#, false).unwrap();
        assert_eq!(
            movie.root.children[0].get("kind"),
            "film",
            "synonyms fold into a kind"
        );
        let album = parse(
            r#"<Image query="Future Nostalgia" artist="Dua Lipa" kind="album"/>"#,
            false,
        )
        .unwrap();
        assert!(album.notes.is_empty(), "{:?}", album.notes);
        assert_eq!(album.root.children[0].get("kind"), "album");
        let doc = parse(r#"<Row><Sparkle x="1"><Image url="https://a.b/c.png" url="https://evil"/></Sparkle><script>alert(1)</script></Row>"#, false).unwrap();
        let row = &doc.root.children[0];
        assert_eq!(row.children.len(), 1, "HTML never renders");
        assert_eq!(row.children[0].tag, "Stack");
        assert!(row.children[0].props.is_empty());
        assert_eq!(row.children[0].children[0].get("url"), "https://a.b/c.png");
    }

    #[test]
    fn templates_hold_only_their_own_parts() {
        let source = r#"<Subject title="Dua Lipa" subtitle="Singer" badge="Grammy winner" kind="person"><Image url="https://a.example/1"/><Image url="https://a.example/2"/><Fact label="Born" value="1995"/>English singer.</Subject>
<Gallery kind="group"><Image url="https://a.example/3"/></Gallery>
<List title="Songs" kind="song"><Item title="Levitating" subtitle="2020"><Image url="https://a.example/4"/><Fact label="Peak" value="2"/>Longest-charting hit.</Item></List>
<Shelf kind="album"><Item title="Future Nostalgia"><Image query="Future Nostalgia" artist="Dua Lipa" kind="album"/></Item></Shelf>
<People title="Band"><Item title="Courtney LaPlante" subtitle="Vocals"/></People>
<Compare kind="product"><Item title="A"/><Item title="B"/></Compare>
<Mention name="Future Nostalgia" subtitle="2020 album" kind="album" url="https://a.example/fn"><Image url="https://a.example/5"/>Her second album.</Mention>
She broke out with Future Nostalgia."#;
        let doc = parse(source, false).unwrap();
        assert!(doc.notes.is_empty(), "{:?}", doc.notes);
        let tags: Vec<_> = doc.root.children.iter().map(|n| n.tag.as_str()).collect();
        assert_eq!(
            tags,
            [
                "Subject", "Gallery", "List", "Shelf", "People", "Compare", "Mention", "#"
            ]
        );
        let item = &doc.root.children[2].children[0];
        let parts: Vec<_> = item.children.iter().map(|n| n.tag.as_str()).collect();
        assert_eq!(parts, ["Image", "Fact", "#"], "an Item keeps its body");
        assert_eq!(doc.root.children[0].get("kind"), "person");
        for (misplaced, note) in [
            (
                "<Row><Item title=\"x\"/></Row>",
                "belongs in <List|Shelf|People|Compare>",
            ),
            (
                "<Stack><Fact label=\"x\"/></Stack>",
                "belongs in <Subject|Item>",
            ),
            (
                "<List><Image url=\"https://a.example/1\"/></List>",
                "Dropped <Image> inside List",
            ),
            (
                "<Gallery>caption</Gallery>",
                "Dropped text inside <Gallery>",
            ),
            (
                "<Shelf kind=\"poster-ish\"><Item title=\"x\"/></Shelf>",
                "Ignored kind 'poster-ish' on <Shelf>",
            ),
        ] {
            let doc = parse(misplaced, false).unwrap();
            assert!(
                doc.notes.iter().any(|n| n.contains(note)),
                "{misplaced}: {:?}",
                doc.notes
            );
        }
        // `kind` keeps its other meanings outside image templates.
        let other = parse(r#"<Card kind="warning">Hi</Card><Itinerary><Day label="1"><Stop title="Walk" kind="sight"/></Day></Itinerary>"#, false).unwrap();
        assert!(other.notes.is_empty(), "{:?}", other.notes);
        assert_eq!(other.root.children[0].get("tone"), "warning");
    }

    #[test]
    fn schema_card_lists_every_component_and_attribute_the_parser_accepts() {
        let card = schema_card();
        for t in TAGS {
            let line = card
                .lines()
                .find(|l| {
                    l.starts_with(&format!("<{} ", t.name))
                        || l.starts_with(&format!("<{}>", t.name))
                })
                .unwrap_or_else(|| panic!("{}", t.name));
            for p in t.props.split_whitespace() {
                assert!(line.contains(&format!(" {p}")), "{}: {p}", t.name);
            }
        }
        assert!(card.len() < 4096, "card stays small: {}", card.len());
        let doc = parse(r#"<Card title="Plan" tone="accent"><Box direction="row" gap={2}><Badge label="New" tone="success"/><Text size="title">Hello</Text></Box><Divider/><Quote cite="Ada">Notes</Quote></Card>"#, false).unwrap();
        assert!(doc.notes.is_empty(), "{:?}", doc.notes);
    }
}
