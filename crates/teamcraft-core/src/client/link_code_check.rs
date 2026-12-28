//! The typed-code check of a device link (e2ee.md §5): the approving device hands over the keys only
//! once the user typed the short code the new device shows. One implementation for every app.

use super::linking::LinkApproval;

/// Wrong codes after which an attempt ends, so the short code cannot be guessed by trial.
pub const MAX_APPROVAL_MISSES: u8 = 3;

/// An approval that waits for the typed code. It gives the [`LinkApproval`] away only for the right
/// one, and sending the keys ([`super::Client::send_link_transfer`]) needs that approval.
pub struct ApprovalAttempt<R> {
  approval: LinkApproval<R>,
  /// Wrong codes typed so far; the attempt ends after [`MAX_APPROVAL_MISSES`].
  misses: u8,
}

/// What a typed code did to the attempt.
pub enum CodeCheck<R> {
  /// The codes match: the keys may go out.
  Matched(LinkApproval<R>),
  /// Wrong code, with tries left.
  Rejected(ApprovalAttempt<R>),
  /// The last try was wrong too: the handshake is gone, the user starts again on the new device.
  Ended,
}

impl<R> ApprovalAttempt<R> {
  /// A fresh attempt, with every try left.
  pub fn new(approval: LinkApproval<R>) -> Self {
    Self { approval, misses: 0 }
  }

  /// Compares what the user typed with the short code of the handshake; only the digits count, so
  /// spaces and dashes don't matter. Every call that doesn't match uses up a try, an empty one too.
  pub fn check(mut self, typed: &str) -> CodeCheck<R> {
    if digits(typed) == digits(&self.approval.short_code()) {
      return CodeCheck::Matched(self.approval);
    }
    self.misses += 1;
    if self.misses >= MAX_APPROVAL_MISSES {
      return CodeCheck::Ended;
    }
    CodeCheck::Rejected(self)
  }
}

fn digits(text: &str) -> String {
  text.chars().filter(char::is_ascii_digit).collect()
}
