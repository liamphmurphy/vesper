//! The page feed is newest first. Keep the preview strip and the list
//! disjoint even as the sidebar or split changes the available width.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Document,
    Deck,
    Design,
    Canvas,
    Sheet,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Document,
        Self::Deck,
        Self::Design,
        Self::Canvas,
        Self::Sheet,
    ];

    pub fn of(p: &Note) -> Self {
        match p.kind.as_str() {
            "deck" => Self::Deck,
            "design" => Self::Design,
            "sheet" => Self::Sheet,
            "canvas" => Self::Canvas,
            _ if p
                .sheet_workbook_id
                .as_deref()
                .is_some_and(|id| !id.is_empty()) =>
            {
                Self::Sheet
            }
            _ if p.canvas_id.as_deref().is_some_and(|id| !id.is_empty()) => Self::Canvas,
            _ => Self::Document,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Document => "Document",
            Self::Deck => "Deck",
            Self::Design => "Design",
            Self::Canvas => "Canvas",
            Self::Sheet => "Sheet",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            Self::Document => "Documents",
            Self::Deck => "Decks",
            Self::Design => "Designs",
            Self::Canvas => "Canvases",
            Self::Sheet => "Sheets",
        }
    }

    pub fn pane(self) -> Pane {
        match self {
            Self::Document => Pane::Documents,
            Self::Deck => Pane::Decks,
            Self::Design => Pane::Designs,
            Self::Canvas => Pane::Canvases,
            Self::Sheet => Pane::Sheets,
        }
    }
}

#[derive(Default)]
pub(super) struct Recent {
    pub filter: Option<Kind>,
    pub folder: Option<String>,
    pub oldest_first: bool,
    pub more: usize,
}
impl Recent {
    pub fn filtered(&self) -> bool {
        self.filter.is_some() || self.folder.is_some()
    }

    pub fn pages<'a>(
        &self,
        pages: &'a [Note],
        width: f32,
        hidden: bool,
    ) -> (&'a [Note], Vec<&'a Note>) {
        let count = if hidden || self.filtered() {
            0
        } else if width < 440. {
            1
        } else if width < 720. {
            2
        } else {
            3
        };
        let (cards, rest) = pages.split_at(count.min(pages.len()));
        let mut rows = rest
            .iter()
            .filter(|p| self.filter.is_none_or(|k| Kind::of(p) == k))
            .filter(|p| {
                self.folder
                    .as_ref()
                    .is_none_or(|folder| kn::parent_of(&p.path) == *folder)
            })
            .collect::<Vec<_>>();
        if self.oldest_first {
            rows.reverse()
        }
        (cards, rows)
    }
}
