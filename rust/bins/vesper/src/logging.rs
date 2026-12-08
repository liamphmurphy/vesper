//! Log lines shaped like the Go binary's `slog.NewJSONHandler(os.Stdout,
//! nil)`: one JSON object per line on stdout with `time` (Go's RFC3339Nano),
//! `level`, `msg`, then the event's fields in order.

use std::fmt::{self, Write as _};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

/// Installs the global subscriber. slog's default level is Info; RUST_LOG
/// overrides it, and sqlx's per-query logs stay off by default because the
/// Go server has none. Server notices are off too: pgx drops them, and the
/// read-only role's defensive REVOKEs raise a WARNING notice on every start.
pub fn init() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,sqlx::postgres::notice=error"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stdout)
        .event_format(SlogJson)
        .init();
}

struct SlogJson;

impl<S, N> FormatEvent<S, N> for SlogJson
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let time = rfc3339_nano(chrono::Local::now());
        let level = match *event.metadata().level() {
            Level::ERROR => "ERROR",
            Level::WARN => "WARN",
            Level::INFO => "INFO",
            Level::DEBUG | Level::TRACE => "DEBUG",
        };
        writeln!(
            writer,
            "{{\"time\":{},\"level\":\"{level}\",\"msg\":{}{}}}",
            json_string(&time),
            json_string(&fields.message),
            fields.rest
        )
    }
}

#[derive(Default)]
struct Fields {
    message: String,
    /// `,"key":value` pairs, already encoded.
    rest: String,
}

impl Fields {
    fn push(&mut self, field: &Field, encoded: &str) {
        let _ = write!(self.rest, ",{}:{encoded}", json_string(field.name()));
    }
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.push(field, &json_string(&text));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.push(field, &json_string(value));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.push(field, &value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push(field, &value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push(field, if value { "true" } else { "false" });
    }
}

/// Go's `time.RFC3339Nano`: nanoseconds with trailing zeros (and a bare
/// dot) trimmed, `Z` for UTC.
fn rfc3339_nano<Tz: chrono::TimeZone>(t: chrono::DateTime<Tz>) -> String
where
    Tz::Offset: fmt::Display,
{
    let full = t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let Some(dot) = full.find('.') else {
        return full;
    };
    let zone = dot
        + full[dot..]
            .find(['Z', '+', '-'])
            .unwrap_or(full.len() - dot);
    let fraction = full[dot + 1..zone].trim_end_matches('0');
    let sep = if fraction.is_empty() { "" } else { "." };
    format!("{}{sep}{fraction}{}", &full[..dot], &full[zone..])
}

fn json_string(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

#[cfg(test)]
mod tests {
    use super::rfc3339_nano;
    use chrono::{FixedOffset, TimeZone, Utc};

    #[test]
    fn times_format_like_go_rfc3339_nano() {
        let t = Utc.with_ymd_and_hms(2026, 12, 8, 0, 32, 39).unwrap();
        assert_eq!(rfc3339_nano(t), "2026-12-08T00:32:39Z");
        let t = t + chrono::TimeDelta::nanoseconds(954_416_330);
        assert_eq!(rfc3339_nano(t), "2026-12-08T00:32:39.95441633Z");
        let est = FixedOffset::west_opt(5 * 3600).unwrap();
        assert_eq!(
            rfc3339_nano(t.with_timezone(&est)),
            "2026-12-07T19:32:39.95441633-05:00"
        );
    }
}
