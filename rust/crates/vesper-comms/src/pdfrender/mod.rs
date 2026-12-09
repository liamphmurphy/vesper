//! Port of `server/internal/pdfrender`.
//!
//! Turns `render_pdf`'s HTML and CSS into a PDF with the native `vesper-pdf`
//! helper (`macos/Sources/VesperPDF`): WebKit paginates the document offline
//! with page scripts off, and PDFKit counts pages and draws previews.
//!
//! Validation and document assembly live here rather than in the helper so
//! they run, and are tested, on every platform; the helper only renders.

pub mod document;
pub mod native;
pub mod request;

pub use native::{DEFAULT_TIMEOUT, Native};
pub use request::{Margins, PdfRenderError, Preview, RenderResult, Request};
