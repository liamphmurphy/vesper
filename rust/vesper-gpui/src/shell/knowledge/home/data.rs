use super::*;

// The Knowledge create route expands named templates and derives a unique
// top-level path from the title, including repeated Untitled pages.
pub(super) fn document_input(title: &str, template: &str) -> Value {
    let title = [title.trim(), template]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("Untitled");
    let mut body = json!({"title":title,"body_md":""});
    if !template.is_empty() {
        body["template"] = json!(template);
    }
    body
}

/// One row in Knowledge's Artifacts view.
#[derive(Debug, PartialEq)]
pub(super) struct ArtifactRow {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) detail: String,
}

/// Artifacts for the Artifacts view, newest first as the API sends them.
/// Notes are skipped: each is already a Knowledge page under Documents.
pub(super) fn artifact_rows(list: &[Value], filter: &str) -> Vec<ArtifactRow> {
    use vesper_client_knowledge::core::types::{contains_folded, fold_diacritics_lower};
    let filter = fold_diacritics_lower(filter.trim());
    list.iter()
        .filter(|a| a["type"] != "note")
        .filter_map(|a| {
            let id = a["id"].as_str().filter(|id| valid(id))?.to_owned();
            let title = a["title"].as_str().unwrap_or("").trim();
            let kind = match a["type"].as_str().unwrap_or("") {
                "prd" => "PRD",
                "spec" => "Spec",
                "adr" => "ADR",
                "report" => "Report",
                "design" => "Design",
                "mockup" => "Mockup",
                _ => "Artifact",
            };
            let display = a["display_id"].as_str().unwrap_or("");
            let detail = if display.is_empty() || kind == display {
                kind.to_owned()
            } else {
                format!("{kind} \u{00B7} {display}")
            };
            let summary = a["summary"].as_str().unwrap_or("");
            let matches = filter.is_empty()
                || [title, summary, display, kind]
                    .iter()
                    .any(|f| contains_folded(f, &filter));
            matches.then(|| ArtifactRow {
                id,
                title: if title.is_empty() {
                    "Untitled artifact".into()
                } else {
                    title.into()
                },
                detail,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum Feed {
    Pages,
    Proposals,
    Network,
    Templates,
    Bases,
    Profile,
}

impl Feed {
    pub(super) const ALL: [Self; 6] = [
        Self::Pages,
        Self::Proposals,
        Self::Network,
        Self::Templates,
        Self::Bases,
        Self::Profile,
    ];

    pub(super) fn path(self, offset: usize) -> String {
        match self {
            Self::Pages => format!("{API}/pages?limit=200&offset={offset}"),
            Self::Proposals => format!(
                "{API}/pages?folder=Patterns%2FProposed&audience=agent&include_agent=true&limit=50&offset={offset}"
            ),
            Self::Network => format!("{API}/network"),
            Self::Templates => format!("{API}/templates"),
            Self::Bases => format!("{API}/bases"),
            Self::Profile => "/api/v1/bootstrap".into(),
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Pages => "Pages",
            Self::Proposals => "Proposals",
            Self::Network => "Links",
            Self::Templates => "Templates",
            Self::Bases => "Bases",
            Self::Profile => "Profile",
        }
    }
}

#[derive(Deserialize)]
struct PageTable {
    rows: Vec<Note>,
    #[serde(default)]
    has_more: bool,
}

#[derive(Deserialize)]
pub(super) struct SavedBase {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Default)]
struct Links {
    connected: HashSet<String>,
    unresolved: HashSet<String>,
    targets: usize,
}

impl From<Network> for Links {
    fn from(network: Network) -> Self {
        let targets = kn::unresolved_targets(&network);
        let mut connected = HashSet::new();
        for edge in network.links {
            if let Some(target) = edge.target {
                connected.insert(edge.source);
                connected.insert(target);
            }
        }
        Self {
            connected,
            targets: targets.len(),
            unresolved: targets
                .into_iter()
                .flat_map(|t| t.sources.into_iter().map(|s| s.id))
                .collect(),
        }
    }
}

pub(super) struct Vault {
    pub pages: Vec<Note>,
    pub summary: kn::KnowledgeHomeSummaryWire,
    pub templates: Vec<String>,
    pub bases: Vec<SavedBase>,
    pub name: Option<String>,
    links: Option<Links>,
}

impl Default for Vault {
    fn default() -> Self {
        Self {
            pages: vec![],
            summary: kn::home_summary(&[], &[], &[], &[], None),
            templates: vec![],
            bases: vec![],
            name: None,
            links: None,
        }
    }
}

impl Vault {
    // Both the resume list and Inbox are subsets of the same newest-first page stream.
    // Derive them together so a page can't appear twice when the vault changes.
    fn summarize(&mut self) {
        let inbox: Vec<_> = self
            .pages
            .iter()
            .filter(|p| inbox::is_inbox_page(Some(&p.path)))
            .cloned()
            .collect();
        let recent = &self.pages[..self.pages.len().min(16)];
        let mut summary = kn::home_summary(&self.pages, recent, &inbox, &[], None);
        summary.agent_proposals = std::mem::take(&mut self.summary.agent_proposals);
        self.summary = summary;
        self.count_links();
    }

    // Index endpoints once instead of scanning every edge for every page on the UI thread.
    fn count_links(&mut self) {
        if let Some(links) = &self.links {
            self.summary.orphan_count = self
                .pages
                .iter()
                .filter(|p| !links.connected.contains(&p.id))
                .count() as i64;
            self.summary.unresolved_count = links.targets as i64;
        }
    }

    pub(super) fn accept(
        &mut self,
        feed: Feed,
        mut data: Value,
    ) -> Result<Option<usize>, &'static str> {
        match feed {
            Feed::Pages | Feed::Proposals => {
                let table: PageTable =
                    serde_json::from_value(data).map_err(|_| "Invalid page list")?;
                let rows = if matches!(feed, Feed::Pages) {
                    &mut self.pages
                } else {
                    &mut self.summary.agent_proposals
                };
                let count = table.rows.len();
                let before = rows.len();
                rows.extend(table.rows);
                if table.has_more {
                    if count == 0 {
                        return Err("Empty page in results");
                    }
                    if before == 0 && matches!(feed, Feed::Pages) {
                        self.summarize();
                    }
                    return Ok(Some(count));
                }
                let mut seen = HashSet::new();
                rows.retain(|p| seen.insert(p.id.clone()));
                if matches!(feed, Feed::Pages) {
                    self.summarize();
                }
            }
            Feed::Network => {
                if !data["links"].is_array() || !data["nodes"].is_array() {
                    return Err("Invalid network");
                }
                let network: Network =
                    serde_json::from_value(data).map_err(|_| "Invalid network")?;
                self.links = Some(network.into());
                self.count_links();
            }
            Feed::Templates => {
                let map = data.get_mut("templates").ok_or("Missing templates")?;
                let templates =
                    serde_json::from_value(map.take()).map_err(|_| "Invalid templates")?;
                self.templates = kn::named_templates(&templates);
            }
            Feed::Profile => self.name = kn::first_name(data["me"]["name"].as_str()),
            Feed::Bases => {
                let bases = data.get_mut("bases").ok_or("Missing bases")?;
                self.bases = serde_json::from_value(bases.take()).map_err(|_| "Invalid bases")?
            }
        }
        Ok(None)
    }

    pub(super) fn browse(&self, pane: &Pane, filter: &str) -> Vec<&Note> {
        let rows = match pane {
            Pane::Review => &self.summary.pages_to_review,
            Pane::Proposals => &self.summary.agent_proposals,
            Pane::Inbox => &self.summary.inbox_captures,
            _ => &self.pages,
        };
        let filter = vesper_client_knowledge::core::types::fold_diacritics_lower(filter.trim());
        rows.iter()
            .filter(|p| match pane {
                Pane::Documents => p.kind == "document",
                Pane::Decks => p.kind == "deck",
                Pane::Designs => p.kind == "design",
                Pane::Canvases => {
                    p.kind == "canvas"
                        || (p.kind == "document"
                            && p.canvas_id.as_deref().is_some_and(|s| !s.is_empty()))
                }
                Pane::Sheets => {
                    p.kind == "sheet"
                        || p.sheet_workbook_id
                            .as_deref()
                            .is_some_and(|s| !s.is_empty())
                }
                // Artifacts aren't Knowledge pages; their pane lists them separately.
                Pane::Artifacts => false,
                Pane::Tag(tag) => kn::tags_of(&p.properties).contains(tag),
                Pane::Unresolved => self
                    .links
                    .as_ref()
                    .is_some_and(|net| net.unresolved.contains(&p.id)),
                Pane::Orphans => self
                    .links
                    .as_ref()
                    .is_some_and(|net| !net.connected.contains(&p.id)),
                _ => true,
            })
            .filter(|p| {
                use vesper_client_knowledge::core::types::contains_folded;
                filter.is_empty()
                    || contains_folded(&p.title, &filter)
                    || contains_folded(&p.path, &filter)
                    || contains_folded(&p.summary, &filter)
                    || kn::tags_of(&p.properties)
                        .iter()
                        .any(|t| contains_folded(t, &filter))
            })
            .collect()
    }
}

pub(super) fn edited(raw: &str, now: &Zoned, compact: bool) -> (&'static str, String) {
    let Ok(at) = raw.parse::<Timestamp>() else {
        return ("EARLIER", String::new());
    };
    let then = at.to_zoned(now.time_zone().clone());
    let today = then.date() == now.date();
    let yesterday = Some(then.date()) == now.date().yesterday().ok();
    let bucket = if today {
        "TODAY"
    } else if yesterday {
        "YESTERDAY"
    } else {
        "EARLIER"
    };
    let text = if yesterday && compact {
        then.strftime("%-I:%M %p").to_string()
    } else {
        kn::relative_ago(
            (now.timestamp().as_second() - at.as_second()) as f64,
            today,
            yesterday,
            &then
                .strftime(if then.year() == now.year() {
                    "%b %-d"
                } else {
                    "%b %-d, %Y"
                })
                .to_string(),
        )
    };
    (bucket, text)
}
