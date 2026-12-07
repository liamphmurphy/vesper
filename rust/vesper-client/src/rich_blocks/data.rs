//! Data and productivity rich blocks: `datatable`, `code-group`, `kv`, `json-tree`, `http`,
//! `tabs`, and `details`, mirroring the Swift specs in `ChatProductivityBlocksLogic.swift`.
//!
//! Only parsing lives here; sorting, filtering, formatting, and CSV export stay on the Swift
//! specs so views and tests keep their exact surface.

mod code_group;
mod datatable;
mod details;
mod http;
mod json;
mod json_tree;
mod kv;
mod tabs;

pub use code_group::{RbCodeGroupSpec, RbCodeGroupTab, parse_rb_code_group};
pub use datatable::{
    RbDataTableCell, RbDataTableCellValue, RbDataTableColumn, RbDataTableColumnType,
    RbDataTableRow, RbDataTableSpec, parse_rb_data_table,
};
pub use details::{RbDetailsSpec, parse_rb_details};
pub use http::{RbHttpHeader, RbHttpSpec, parse_rb_http};
pub use json_tree::{
    RbJsonTree, RbJsonTreeKind, RbJsonTreeNode, RbJsonTreeSpec, parse_rb_json_tree,
};
pub use kv::{RbKvItem, RbKvSpec, parse_rb_kv};
pub use tabs::{RbTabsSpec, RbTabsTab, parse_rb_tabs};
