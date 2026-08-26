//! Public clip ids are ULIDs (Crockford base32, 26 chars). Never a local `rec-*` name.

use ulid::Ulid;

/// Parse an inbound public id. Anything that is not a ULID → `None` (caller maps to 404).
///
/// Rejects path-escape strings (`..`, slashes) because they are not 26 Crockford chars.
/// Returns the canonical uppercase form used on disk.
pub fn parse_public_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() != 26 {
        return None;
    }
    Ulid::from_string(raw).ok().map(|id| id.to_string())
}

/// Fresh public id at accept time.
pub fn new_public_id() -> String {
    Ulid::new().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_ulid_is_accepted() {
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        assert_eq!(parse_public_id(id).as_deref(), Some(id));
    }

    #[test]
    fn lowercase_ulid_canonicalizes() {
        let id = parse_public_id("01arz3ndektsv4rrffq69g5fav").unwrap();
        assert_eq!(id, "01ARZ3NDEKTSV4RRFFQ69G5FAV");
    }

    #[test]
    fn path_escape_and_short_ids_are_rejected() {
        assert!(parse_public_id("..").is_none());
        assert!(parse_public_id("../etc").is_none());
        assert!(parse_public_id("etc").is_none());
        assert!(parse_public_id("rec-20260820-203000").is_none());
        assert!(parse_public_id("01ARZ3NDEKTSV4RRFFQ69G5FA").is_none());
    }
}
