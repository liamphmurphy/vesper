//! Module root for `domains/knowledge/editor`.
//!
//! Coarse JSON FFI entrypoint: exports only `kn_editor_call(op, input_json) -> String`.

pub mod completion;
pub mod document;
pub mod embed_layout;
pub mod formatting;
pub mod markdown_links;
pub mod markdown_source;
pub mod markdown_table_export;
pub mod rich_block;
pub mod smart_editing;
pub mod syntax;
pub mod table;
pub mod utf16;

use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::completion::{
    CompletionCandidate, CompletionInsertion, CompletionTrigger,
};
use crate::domains::knowledge::editor::document::{DocSegmentInput, DocSelection};
use crate::domains::knowledge::editor::embed_layout::{EmbedFrame, EmbedFrameInput};
use crate::domains::knowledge::editor::markdown_table_export::{ExportInline, ExportTable};
use crate::domains::knowledge::editor::syntax::{
    EmbedDescriptor, EmbedDimensions, SyntaxToken, WikiTarget,
};
use crate::domains::knowledge::editor::table::{
    BoolTableResult, TabNavigationResult, TableAlignment, TableCellCoordinate, TableModel,
};
use crate::domains::knowledge::editor::utf16::Utf16Range;

fn encode<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn decode<T: for<'de> Deserialize<'de>>(json: &str) -> Option<T> {
    serde_json::from_str(json).ok()
}

/// Single coarse JSON FFI entrypoint for `domains/knowledge/editor`.
#[uniffi::export]
pub fn kn_editor_call(op: String, input_json: String) -> String {
    match op.as_str() {
        // MARK: - Syntax
        "syntax.parse_embed_dimensions" => {
            #[derive(Deserialize)]
            struct Req {
                raw: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&EmbedDimensions::parse(&req.raw))
        }
        "syntax.parse_wiki_target" => {
            #[derive(Deserialize)]
            struct Req {
                raw: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::parse_wiki_target(&req.raw))
        }
        "syntax.wiki_target_embed_dimensions" => {
            let Some(target) = decode::<WikiTarget>(&input_json) else {
                return "null".to_string();
            };
            encode(&target.embed_dimensions())
        }
        "syntax.wiki_target_display_label" => {
            #[derive(Deserialize)]
            struct Req {
                target: WikiTarget,
                resolved_title: Option<String>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&req.target.display_label(req.resolved_title.as_deref()))
        }
        "syntax.scan" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&syntax::scan(&req.markdown))
        }
        "syntax.scan_headings" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&syntax::scan_headings(&req.markdown))
        }
        "syntax.intersects" => {
            #[derive(Deserialize)]
            struct Req {
                token_range: Utf16Range,
                selection: Utf16Range,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "false".to_string();
            };
            encode(&syntax::intersects(req.token_range, req.selection))
        }
        "syntax.live_preview" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
                selection: Option<Utf16Range>,
                is_focused: bool,
                active_find_match: Option<Utf16Range>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::live_preview(
                &req.markdown,
                req.selection,
                req.is_focused,
                req.active_find_match,
            ))
        }
        "syntax.live_preview_tokens" => {
            #[derive(Deserialize)]
            struct Req {
                tokens: Vec<SyntaxToken>,
                selection: Option<Utf16Range>,
                is_focused: bool,
                active_find_match: Option<Utf16Range>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::live_preview_from_tokens(
                req.tokens,
                req.selection,
                req.is_focused,
                req.active_find_match,
            ))
        }
        "syntax.hit_test_link" => {
            #[derive(Deserialize)]
            struct Req {
                utf16_offset: usize,
                markdown: String,
                tokens: Option<Vec<SyntaxToken>>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::hit_test_link(
                req.utf16_offset,
                &req.markdown,
                req.tokens.as_deref(),
            ))
        }
        "syntax.updating_embed_width" => {
            #[derive(Deserialize)]
            struct Req {
                raw_token: String,
                width: Option<i64>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&syntax::updating_embed_width(&req.raw_token, req.width))
        }
        "syntax.resolve_inline_embeds" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
                embeds: Vec<EmbedDescriptor>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&syntax::resolve_inline_embeds(&req.markdown, &req.embeds))
        }
        "syntax.group_inline_embeds_by_paragraph" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
                embeds: Vec<EmbedDescriptor>,
                tokens: Option<Vec<SyntaxToken>>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&syntax::group_inline_embeds_by_paragraph(
                &req.markdown,
                &req.embeds,
                req.tokens.as_deref(),
            ))
        }
        "syntax.should_reveal_embed_source" => {
            #[derive(Deserialize)]
            struct Req {
                is_standalone_line: bool,
                line_content_range: Utf16Range,
                token_range: Utf16Range,
                selection: Option<Utf16Range>,
                is_focused: bool,
                active_find_match: Option<Utf16Range>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "false".to_string();
            };
            encode(&syntax::should_reveal_embed_source(
                req.is_standalone_line,
                req.line_content_range,
                req.token_range,
                req.selection,
                req.is_focused,
                req.active_find_match,
            ))
        }
        "syntax.removing_embed" => {
            #[derive(Deserialize)]
            struct Req {
                token_range: Utf16Range,
                line_content_range: Utf16Range,
                line_range: Utf16Range,
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::removing_embed(
                req.token_range,
                req.line_content_range,
                req.line_range,
                &req.markdown,
            ))
        }
        "syntax.fitted_inline_image_size" => {
            #[derive(Deserialize)]
            struct Req {
                natural_width: f64,
                natural_height: f64,
                max_width: f64,
                max_height: f64,
                explicit_dimensions: Option<EmbedDimensions>,
                container_max_width: Option<f64>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::fitted_inline_image_size(
                req.natural_width,
                req.natural_height,
                req.max_width,
                req.max_height,
                req.explicit_dimensions,
                req.container_max_width,
            ))
        }
        "syntax.minimal_edit_delta" => {
            #[derive(Deserialize)]
            struct Req {
                old_text: String,
                new_text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&syntax::minimal_edit_delta(&req.old_text, &req.new_text))
        }
        "syntax.line_span" => {
            #[derive(Deserialize)]
            struct Req {
                range: Utf16Range,
                text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&Utf16Range::default());
            };
            encode(&syntax::line_span(req.range, &req.text))
        }
        "syntax.is_inside_code_region" => {
            #[derive(Deserialize)]
            struct Req {
                utf16_offset: usize,
                markdown: String,
                include_inline_code: bool,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "false".to_string();
            };
            encode(&syntax::is_inside_code_region(
                req.utf16_offset,
                &req.markdown,
                req.include_inline_code,
            ))
        }

        // MARK: - Table
        "table.parse_tables" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&table::parse_tables(&req.markdown))
        }
        "table.set_cell_text" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                text: String,
                coord: TableCellCoordinate,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            req.table.set_cell_text(req.text, req.coord);
            encode(&req.table)
        }
        "table.navigate_tab" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                coord: TableCellCoordinate,
                backwards: bool,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            let next = req.table.navigate_tab(req.coord, req.backwards);
            encode(&TabNavigationResult {
                table: req.table,
                next,
            })
        }
        "table.add_row" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                body_index: Option<usize>,
                cells: Option<Vec<String>>,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            req.table.add_row(req.body_index, req.cells);
            encode(&req.table)
        }
        "table.remove_row" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                body_index: usize,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            let changed = req.table.remove_row(req.body_index);
            encode(&BoolTableResult {
                changed,
                table: req.table,
            })
        }
        "table.add_column" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                index: Option<usize>,
                header: String,
                alignment: TableAlignment,
                width: f64,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            req.table
                .add_column(req.index, req.header, req.alignment, req.width);
            encode(&req.table)
        }
        "table.remove_column" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                index: usize,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            let changed = req.table.remove_column(req.index);
            encode(&BoolTableResult {
                changed,
                table: req.table,
            })
        }
        "table.set_alignment" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                alignment: TableAlignment,
                index: usize,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            req.table.set_alignment(req.alignment, req.index);
            encode(&req.table)
        }
        "table.resize_column" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                index: usize,
                width: f64,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            req.table.resize_column(req.index, req.width);
            encode(&req.table)
        }
        "table.apply_raw_markdown" => {
            #[derive(Deserialize)]
            struct Req {
                table: TableModel,
                raw: String,
            }
            let Some(mut req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            let changed = req.table.apply_raw_markdown(&req.raw);
            encode(&BoolTableResult {
                changed,
                table: req.table,
            })
        }
        "table.serialize" => {
            let Some(t) = decode::<TableModel>(&input_json) else {
                return encode(&"");
            };
            encode(&t.serialize_markdown())
        }
        "table.serialize_tiptap_formatted" => {
            #[derive(Deserialize)]
            struct Req {
                headers: Vec<String>,
                rows: Vec<Vec<String>>,
                alignments: Vec<TableAlignment>,
                line_ending: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&table::serialize_tiptap_formatted(
                &req.headers,
                &req.rows,
                &req.alignments,
                &req.line_ending,
            ))
        }

        // MARK: - Rich Block
        "rich_block.is_supported_fence_info" => {
            #[derive(Deserialize)]
            struct Req {
                info: Option<String>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "false".to_string();
            };
            encode(&rich_block::is_supported_fence_info(req.info.as_deref()))
        }
        "rich_block.minimum_safe_fence_length" => {
            #[derive(Deserialize)]
            struct Req {
                body: String,
                fence_char: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "3".to_string();
            };
            let ch = req.fence_char.chars().next().unwrap_or('`');
            encode(&rich_block::minimum_safe_fence_length(&req.body, ch))
        }
        "rich_block.fenced_markdown" => {
            #[derive(Deserialize)]
            struct Req {
                tag: String,
                body: String,
                line_ending: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&rich_block::fenced_markdown(
                &req.tag,
                &req.body,
                &req.line_ending,
            ))
        }
        "rich_block.serialize" => {
            #[derive(Deserialize)]
            struct Req {
                is_dirty: bool,
                original_raw_text: String,
                body: String,
                line_ending: String,
                opening_indent: String,
                fence_char: String,
                fence_length: usize,
                info_string: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&rich_block::serialize_rich_block(
                req.is_dirty,
                &req.original_raw_text,
                &req.body,
                &req.line_ending,
                &req.opening_indent,
                &req.fence_char,
                req.fence_length,
                &req.info_string,
            ))
        }
        "rich_block.normalize_line_endings" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                target: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&rich_block::normalize_line_endings(&req.text, &req.target))
        }
        "rich_block.parse_rich_blocks" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&rich_block::parse_rich_blocks(&req.markdown))
        }

        // MARK: - Document
        "document.build_segments" => {
            #[derive(Deserialize)]
            struct Req {
                markdown: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&document::build_segments(&req.markdown))
        }
        "document.serialized_utf16_range" => {
            #[derive(Deserialize)]
            struct Req {
                segment_texts: Vec<String>,
                index: usize,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&document::serialized_utf16_range(
                &req.segment_texts,
                req.index,
            ))
        }
        "document.replace_prose" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                range: Utf16Range,
                replacement: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&document::replace_prose(
                &req.text,
                req.range,
                &req.replacement,
            ))
        }
        "document.coalesce_prose" => {
            #[derive(Deserialize)]
            struct Req {
                prev_text: String,
                next_text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&document::coalesce_prose(&req.prev_text, &req.next_text))
        }
        "document.selected_markdown" => {
            #[derive(Deserialize)]
            struct Req {
                segments: Vec<DocSegmentInput>,
                selection: DocSelection,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&document::selected_markdown(&req.segments, req.selection))
        }
        "document.find_matches" => {
            #[derive(Deserialize)]
            struct Req {
                segments: Vec<DocSegmentInput>,
                query: String,
                case_sensitive: bool,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&document::find_matches(
                &req.segments,
                &req.query,
                req.case_sensitive,
            ))
        }

        // MARK: - Completion
        "completion.match_trigger" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                caret_utf16: usize,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&completion::match_trigger(&req.text, req.caret_utf16))
        }
        "completion.rank_candidates" => {
            #[derive(Deserialize)]
            struct Req {
                candidates: Vec<CompletionCandidate>,
                trigger: CompletionTrigger,
                limit: Option<usize>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&completion::rank_candidates(
                &req.candidates,
                &req.trigger,
                req.limit,
            ))
        }
        "completion.insertion" => {
            #[derive(Deserialize)]
            struct Req {
                candidate: CompletionCandidate,
                trigger: CompletionTrigger,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&completion::insertion(&req.candidate, &req.trigger))
        }
        "completion.apply_insertion" => {
            #[derive(Deserialize)]
            struct Req {
                insertion: CompletionInsertion,
                text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&completion::apply_insertion(&req.insertion, &req.text))
        }
        "completion.move_selection" => {
            #[derive(Deserialize)]
            struct Req {
                active_index: usize,
                candidate_count: usize,
                delta: i64,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "0".to_string();
            };
            encode(&completion::move_selection(
                req.active_index,
                req.candidate_count,
                req.delta,
            ))
        }

        // MARK: - Smart Editing
        "smart_editing.handle_newline" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&smart_editing::handle_newline(&req.text, req.selection))
        }
        "smart_editing.handle_tab" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                outdent: bool,
                indent_unit: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&smart_editing::handle_tab(
                &req.text,
                req.selection,
                req.outdent,
                &req.indent_unit,
            ))
        }
        "smart_editing.handle_typed_text" => {
            #[derive(Deserialize)]
            struct Req {
                inserted: String,
                text: String,
                selection: Utf16Range,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&smart_editing::handle_typed_text(
                &req.inserted,
                &req.text,
                req.selection,
            ))
        }
        "smart_editing.handle_backspace" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&smart_editing::handle_backspace(&req.text, req.selection))
        }

        // MARK: - Formatting
        "formatting.wrap_or_toggle" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                prefix: String,
                suffix: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::wrap_or_toggle(
                &req.text,
                req.selection,
                &req.prefix,
                &req.suffix,
            ))
        }
        "formatting.toggle_line_prefix" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                prefix: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::toggle_line_prefix(
                &req.text,
                req.selection,
                &req.prefix,
            ))
        }
        "formatting.insert_block" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                block: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::insert_block(
                &req.text,
                req.selection,
                &req.block,
            ))
        }
        "formatting.apply_link" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                url: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::apply_link(&req.text, req.selection, &req.url))
        }
        "formatting.pastable_url" => {
            #[derive(Deserialize)]
            struct Req {
                raw: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::pastable_url(&req.raw))
        }
        "formatting.paste_url_over_selection" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                pasted_string: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::paste_url_over_selection(
                &req.text,
                req.selection,
                &req.pasted_string,
            ))
        }
        "formatting.paste_library_embed" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
                selection: Utf16Range,
                replacement: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&formatting::paste_library_embed(
                &req.text,
                req.selection,
                &req.replacement,
            ))
        }
        "formatting.screenshot_filename" => {
            #[derive(Deserialize)]
            struct Req {
                year: i32,
                month: i32,
                day: i32,
                hour: i32,
                minute: i32,
                second: i32,
                ext: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&formatting::screenshot_filename(
                req.year, req.month, req.day, req.hour, req.minute, req.second, &req.ext,
            ))
        }

        // MARK: - Embed Layout
        "embed_layout.metrics" => {
            #[derive(Deserialize)]
            struct Req {
                measured_width: f64,
                measured_height: f64,
                is_collapsed_standalone: bool,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&embed_layout::compute_metrics(
                req.measured_width,
                req.measured_height,
                req.is_collapsed_standalone,
            ))
        }
        "embed_layout.compute_frames" => {
            #[derive(Deserialize)]
            struct Req {
                items: Vec<EmbedFrameInput>,
                container_width: f64,
                origin_x: f64,
                origin_y: f64,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&embed_layout::compute_frames(
                &req.items,
                req.container_width,
                req.origin_x,
                req.origin_y,
            ))
        }
        "embed_layout.total_fitting_height" => {
            #[derive(Deserialize)]
            struct Req {
                usage_bounds_height: f64,
                embed_frames: Vec<EmbedFrame>,
                vertical_inset: f64,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "0.0".to_string();
            };
            encode(&embed_layout::total_fitting_height(
                req.usage_bounds_height,
                &req.embed_frames,
                req.vertical_inset,
            ))
        }

        // MARK: - Markdown Links
        "markdown_links.decode_link_target" => {
            #[derive(Deserialize)]
            struct Req {
                url_string: String,
                scheme: Option<String>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&markdown_links::decode_link_target(
                &req.url_string,
                req.scheme.as_deref(),
            ))
        }
        "markdown_links.resolve_link_state" => {
            #[derive(Deserialize)]
            struct Req {
                kind: String,
                artifact_type: Option<String>,
                href: Option<String>,
                display_id: Option<String>,
                title: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&markdown_links::resolve_link_state(
                &req.kind,
                req.artifact_type.as_deref(),
                req.href.as_deref(),
                req.display_id.as_deref(),
                &req.title,
            ))
        }
        "markdown_links.slug" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"section");
            };
            encode(&markdown_links::slug(&req.text))
        }
        "markdown_links.find_ranges" => {
            #[derive(Deserialize)]
            struct Req {
                query: String,
                text: String,
                case_sensitive: bool,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&markdown_links::find_ranges(
                &req.query,
                &req.text,
                req.case_sensitive,
            ))
        }

        // MARK: - Markdown Source
        "markdown_source.wiki_refs" => {
            #[derive(Deserialize)]
            struct Req {
                md: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&markdown_source::wiki_refs(&req.md))
        }
        "markdown_source.default_label" => {
            #[derive(Deserialize)]
            struct Req {
                target: String,
                anchor: String,
                display: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&markdown_source::default_label(
                &req.target,
                &req.anchor,
                &req.display,
            ))
        }
        "markdown_source.encode_uri_component" => {
            #[derive(Deserialize)]
            struct Req {
                text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&markdown_source::encode_uri_component(&req.text))
        }
        "markdown_source.language_from_fence" => {
            #[derive(Deserialize)]
            struct Req {
                info: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&markdown_source::language_from_fence(&req.info))
        }
        "markdown_source.fence_label" => {
            #[derive(Deserialize)]
            struct Req {
                info: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"text");
            };
            encode(&markdown_source::fence_label(&req.info))
        }

        // MARK: - Markdown Table Export
        "markdown_table_export.split_status" => {
            #[derive(Deserialize)]
            struct Req {
                first_text: String,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&markdown_table_export::split_status(&req.first_text))
        }
        "markdown_table_export.markdown" => {
            let Some(tbl) = decode::<ExportTable>(&input_json) else {
                return encode(&"");
            };
            encode(&markdown_table_export::export_markdown(&tbl))
        }
        "markdown_table_export.csv" => {
            let Some(tbl) = decode::<ExportTable>(&input_json) else {
                return encode(&"");
            };
            encode(&markdown_table_export::export_csv(&tbl))
        }
        "markdown_table_export.plain_text" => {
            #[derive(Deserialize)]
            struct Req {
                inlines: Vec<ExportInline>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return encode(&"");
            };
            encode(&markdown_table_export::plain_text(&req.inlines))
        }
        "markdown_table_export.column_count" => {
            let Some(tbl) = decode::<ExportTable>(&input_json) else {
                return "0".to_string();
            };
            encode(&markdown_table_export::column_count(&tbl))
        }
        "markdown_table_export.column_widths_init" => {
            #[derive(Deserialize)]
            struct Req {
                ideal_widths: Vec<f64>,
                min_bound: f64,
                max_bound: f64,
                comfortable: f64,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "null".to_string();
            };
            encode(&markdown_table_export::column_widths_init(
                &req.ideal_widths,
                req.min_bound,
                req.max_bound,
                req.comfortable,
            ))
        }
        "markdown_table_export.column_widths_resolve" => {
            #[derive(Deserialize)]
            struct Req {
                natural: Vec<f64>,
                minimum: Vec<f64>,
                available: Option<f64>,
            }
            let Some(req) = decode::<Req>(&input_json) else {
                return "[]".to_string();
            };
            encode(&markdown_table_export::column_widths_resolve(
                &req.natural,
                &req.minimum,
                req.available,
            ))
        }

        _ => "null".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::knowledge::editor::utf16::{utf16_len, utf16_slice};

    #[test]
    fn ffi_dispatch_roundtrip_smoke() {
        let slug_json = kn_editor_call(
            "markdown_links.slug".into(),
            r#"{"text":"Hello, World 2!"}"#.into(),
        );
        assert_eq!(slug_json, r#""hello-world-2""#);

        let scan_json = kn_editor_call(
            "syntax.scan".into(),
            r#"{"markdown":"See [[🎲 Note]] #tag"}"#.into(),
        );
        let tokens: Vec<SyntaxToken> = serde_json::from_str(&scan_json).unwrap();
        assert_eq!(tokens.len(), 2);

        let unknown = kn_editor_call("unknown.op".into(), "{}".into());
        assert_eq!(unknown, "null");
    }

    #[test]
    fn inline_embed_grouping_removal_and_image_fitting() {
        let map_ref = "![[attachment:88888888-8888-4888-8888-888888888888/map.png]]";
        let pdf_ref = "![[attachment:77777777-7777-4777-8777-777777777777/spec.pdf]]";
        let embeds = vec![
            EmbedDescriptor {
                ref_str: map_ref.into(),
                available: true,
                has_inline_preview: true,
                is_image_embed: true,
            },
            EmbedDescriptor {
                ref_str: pdf_ref.into(),
                available: true,
                has_inline_preview: true,
                is_image_embed: false,
            },
        ];
        let md = format!("Before 🎲.\n\n{map_ref}\n\nInline {map_ref} and {pdf_ref}\n\nAfter.");
        let groups = syntax::group_inline_embeds_by_paragraph(&md, &embeds, None);
        assert_eq!(groups.len(), 2);
        assert!(groups[0].is_standalone_line);
        assert!(!groups[1].is_standalone_line);
        assert_eq!(groups[1].placements.len(), 2);

        // Remove standalone embed sandwiched between blank lines -> collapses redundant blank line.
        let p = &groups[0].placements[0];
        let removed =
            syntax::removing_embed(p.token_range, p.line_content_range, p.line_range, &md).unwrap();
        assert_eq!(
            removed.resulting_text,
            format!("Before 🎲.\n\nInline {map_ref} and {pdf_ref}\n\nAfter.")
        );

        // Aspect-fit sizing.
        let wide = syntax::fitted_inline_image_size(920.0, 460.0, 460.0, 320.0, None, None);
        assert_eq!((wide.width, wide.height), (460.0, 230.0));
        let explicit = syntax::fitted_inline_image_size(
            1000.0,
            500.0,
            460.0,
            320.0,
            Some(EmbedDimensions {
                width: 300.0,
                height: None,
            }),
            Some(600.0),
        );
        assert_eq!((explicit.width, explicit.height), (300.0, 150.0));
    }

    #[test]
    fn smart_editing_multiline_tab_wrap_and_skip_over_emoji() {
        let md = "🎲 - one\n- two";
        // Wrap emoji selection with `*`
        let wrapped = smart_editing::handle_typed_text("*", md, Utf16Range::new(0, 2)).unwrap();
        assert_eq!(wrapped.text, "*🎲* - one\n- two");
        assert_eq!(wrapped.selection, Utf16Range::new(1, 2));

        // Multi-line Tab indent and Shift-Tab outdent
        let list = "- a\n- b";
        let indented =
            smart_editing::handle_tab(list, Utf16Range::new(0, utf16_len(list)), false, "  ")
                .unwrap();
        assert_eq!(indented.text, "  - a\n  - b");
        let outdented =
            smart_editing::handle_tab(&indented.text, indented.selection, true, "  ").unwrap();
        assert_eq!(outdented.text, list);

        // Skip-over closing backtick and paired backspace on `**`
        let skip = smart_editing::handle_typed_text("`", "`a`", Utf16Range::new(2, 0)).unwrap();
        assert_eq!(skip.text, "`a`");
        assert_eq!(skip.selection, Utf16Range::new(3, 0));

        let bs = smart_editing::handle_backspace("****", Utf16Range::new(2, 0)).unwrap();
        assert_eq!(bs.text, "*");
        assert_eq!(bs.selection, Utf16Range::new(1, 0));
    }

    #[test]
    fn completion_heading_block_id_tag_and_emoji_utf16() {
        let h_text = "🗺️ [[Note#Intro";
        let h_trig = completion::match_trigger(h_text, utf16_len(h_text)).unwrap();
        assert_eq!(
            h_trig.kind,
            completion::TriggerKind::Heading {
                target: "Note".into()
            }
        );
        assert_eq!(h_trig.query, "Intro");
        assert_eq!(
            utf16_slice(h_text, h_trig.replacement_range),
            "[[Note#Intro"
        );

        let b_text = "Ref [[Page#^blk]]";
        let b_trig = completion::match_trigger(b_text, 15).unwrap();
        assert_eq!(
            b_trig.kind,
            completion::TriggerKind::BlockId {
                target: "Page".into(),
                uses_hash_prefix: true
            }
        );
        // Should consume trailing `]]`
        assert_eq!(
            utf16_slice(b_text, b_trig.replacement_range),
            "[[Page#^blk]]"
        );

        let t_text = "Tagged #eng/v2";
        let t_trig = completion::match_trigger(t_text, 11).unwrap();
        assert_eq!(t_trig.kind, completion::TriggerKind::Tag);
        assert_eq!(t_trig.query, "eng");
        assert_eq!(utf16_slice(t_text, t_trig.replacement_range), "#eng/v2");
    }

    #[test]
    fn formatting_and_link_helpers_with_multibyte_utf16() {
        // Bold toggle around emoji
        let s = "hi 🎲🧪 bye";
        let bold = formatting::wrap_or_toggle(s, Utf16Range::new(3, 4), "**", "**");
        assert_eq!(bold.text, "hi **🎲🧪** bye");
        assert_eq!(bold.selection, Utf16Range::new(5, 4));
        let unbold = formatting::wrap_or_toggle(&bold.text, bold.selection, "**", "**");
        assert_eq!(unbold.text, s);
        assert_eq!(unbold.selection, Utf16Range::new(3, 4));

        // Paste library embed outside vs inside code
        let ok = formatting::paste_library_embed(
            "Map: ",
            Utf16Range::new(5, 0),
            "![[library:111/Harbour]]",
        )
        .unwrap();
        assert_eq!(ok.text, "Map: ![[library:111/Harbour]]");
        assert!(
            formatting::paste_library_embed(
                "`code `",
                Utf16Range::new(6, 0),
                "![[library:111/Harbour]]",
            )
            .is_none()
        );
    }

    #[test]
    fn ffi_dispatch_covers_all_domains() {
        // Formatting
        let fmt_out = kn_editor_call(
            "formatting.apply_link".into(),
            r#"{"text":"See docs","selection":{"location":4,"length":4},"url":"https://example.com"}"#
                .into(),
        );
        let fmt_res: smart_editing::EditResult = serde_json::from_str(&fmt_out).unwrap();
        assert_eq!(fmt_res.text, "See [docs](https://example.com)");

        // Table
        let tbl_out = kn_editor_call(
            "table.parse_tables".into(),
            r#"{"markdown":"| A | B |\n| - | - |\n| 1 | 2 |"}"#.into(),
        );
        let tbls: Vec<TableModel> = serde_json::from_str(&tbl_out).unwrap();
        assert_eq!(tbls.len(), 1);
        assert_eq!(tbls[0].headers, vec!["A", "B"]);

        // Rich block
        let rb_out = kn_editor_call(
            "rich_block.is_supported_fence_info".into(),
            r#"{"info":"sheet-range"}"#.into(),
        );
        assert_eq!(rb_out, "true");

        // Embed layout
        let lay_out = kn_editor_call(
            "embed_layout.metrics".into(),
            r#"{"measured_width":200.0,"measured_height":100.0,"is_collapsed_standalone":false}"#
                .into(),
        );
        let m: embed_layout::EmbedMetrics = serde_json::from_str(&lay_out).unwrap();
        assert_eq!(m.reserved_spacing, 116.0);

        // Markdown source
        let enc_out = kn_editor_call(
            "markdown_source.encode_uri_component".into(),
            r#"{"text":"a b/c"}"#.into(),
        );
        assert_eq!(enc_out, r#""a%20b%2Fc""#);
    }
}
