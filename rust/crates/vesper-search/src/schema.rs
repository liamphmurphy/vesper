//! The index layout and its text analysers.

use tantivy::schema::{
    FAST, Field, INDEXED, IndexRecordOption, STORED, STRING, Schema, TextFieldIndexing,
    TextOptions,
};
use tantivy::tokenizer::{
    AsciiFoldingFilter, Language, LowerCaser, RemoveLongFilter, SimpleTokenizer, Stemmer,
    TextAnalyzer,
};

/// Bump when the fields, the analysers or what a loader puts in them change:
/// the server then rebuilds the index from Postgres on its next start.
pub const SCHEMA_VERSION: i32 = 1;

/// English stemming plus lowercasing and ASCII folding, like the old
/// `to_tsvector('english', …)`.
pub const STEM: &str = "vesper_stem";
/// Lowercased and folded but not stemmed: what prefix and typo matching run
/// against, since a stem can be shorter than what someone typed ("runni" is
/// past the stem "run").
pub const PLAIN: &str = "vesper_plain";

#[derive(Debug, Clone, Copy)]
pub struct Fields {
    /// `kind:id`, the key updates and deletes go by.
    pub doc_key: Field,
    pub kind: Field,
    pub id: Field,
    pub parent_id: Field,
    pub workspace_id: Field,
    pub owner_id: Field,
    pub tags: Field,
    pub title: Field,
    pub title_plain: Field,
    pub body: Field,
    pub path: Field,
    pub updated_at: Field,
}

fn text(tokenizer: &str, stored: bool) -> TextOptions {
    let opts = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default()
            .set_tokenizer(tokenizer)
            .set_index_option(IndexRecordOption::WithFreqsAndPositions),
    );
    if stored { opts.set_stored() } else { opts }
}

pub fn build() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let fields = Fields {
        doc_key: b.add_text_field("doc_key", STRING | STORED),
        kind: b.add_text_field("kind", STRING | STORED | FAST),
        id: b.add_text_field("id", STRING | STORED),
        parent_id: b.add_text_field("parent_id", STRING | STORED),
        workspace_id: b.add_text_field("workspace_id", STRING),
        owner_id: b.add_text_field("owner_id", STRING),
        tags: b.add_text_field("tags", STRING | STORED),
        title: b.add_text_field("title", text(STEM, true)),
        title_plain: b.add_text_field("title_plain", text(PLAIN, false)),
        body: b.add_text_field("body", text(STEM, true)),
        path: b.add_text_field("path", text(PLAIN, true)),
        updated_at: b.add_i64_field("updated_at", INDEXED | STORED | FAST),
    };
    (b.build(), fields)
}

pub fn stem_analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(64))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .filter(Stemmer::new(Language::English))
        .build()
}

pub fn plain_analyzer() -> TextAnalyzer {
    TextAnalyzer::builder(SimpleTokenizer::default())
        .filter(RemoveLongFilter::limit(64))
        .filter(LowerCaser)
        .filter(AsciiFoldingFilter)
        .build()
}

/// The tokens `analyzer` makes of `text`.
pub fn tokens(analyzer: &mut TextAnalyzer, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stream = analyzer.token_stream(text);
    while stream.advance() {
        out.push(stream.token().text.clone());
    }
    out
}

pub fn register(index: &tantivy::Index) {
    index.tokenizers().register(STEM, stem_analyzer());
    index.tokenizers().register(PLAIN, plain_analyzer());
}
