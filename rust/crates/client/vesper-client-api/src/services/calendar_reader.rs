//! Calendar and Reader/FSRS Retention REST API services (Wave 4b).

/// Serializes/deserializes an optional JSON-encoded string directly as its raw JSON value on the wire.
mod opt_json_string {}

/// Serializes/deserializes a JSON-encoded object string directly as a JSON value on the wire,
/// defaulting to `"{}"` when `null` or empty.
mod json_object_string {}

// MARK: - Calendar & Reminders DTOs

// MARK: - Calendar Service Functions

// MARK: - Deep Reader DTOs

// MARK: - FSRS-5 Active Retention DTOs

// MARK: - Reader Service Functions

// MARK: - Retention Service Functions

#[cfg(test)]
mod tests {}
