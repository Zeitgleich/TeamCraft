//! IANA time zones by name, from the database compiled into the server (`jiff-tzdb`), so the answer
//! doesn't depend on the host's `/usr/share/zoneinfo` (a slim container has none). The lookup is the
//! calendar's (`teamcraft_client_api::calendar::time::named`), shared with the clients.
//!
//! Names are stored as the user gave them (profile time zone, quiet hours), so only the database's
//! own spelling is a name: the lookup itself ignores case, the check here doesn't.

pub use teamcraft_client_api::calendar::time::named;

/// Whether `name` is a zone of the database, spelled as the database spells it.
pub fn is_known(name: &str) -> bool {
  named(name).is_some()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_resolve_in_their_own_spelling_only() {
    for name in [
      "Europe/Berlin",
      "UTC",
      "Etc/UTC",
      "US/Eastern",
      "Australia/Lord_Howe",
    ] {
      assert_eq!(
        named(name)
          .and_then(|zone| zone.iana_name().map(str::to_owned))
          .as_deref(),
        Some(name)
      );
    }
    for name in [
      "europe/berlin",
      "utc",
      "Etc/Unknown",
      "",
      "Mars/Base",
      "posix/Europe/Berlin",
      "Factory",
    ] {
      assert!(!is_known(name), "{name}");
    }
  }
}
