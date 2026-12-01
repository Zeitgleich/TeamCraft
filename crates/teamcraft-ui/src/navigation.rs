//! Pure helpers behind keyboard navigation and the quick switcher: where the "New messages" divider
//! goes, which conversation is the next unread one, fuzzy name matching and most-recently-used lists.

/// Direction of a keyboard step through a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
  Previous,
  Next,
}

/// Index of the first unread message in a feed of `count` messages, or `None` when nothing is unread.
///
/// `tail_ids` are the IDs of the messages starting at `tail_start`. When the backend knows the first
/// unread message and it is among them, its position wins; otherwise the unread count is taken from
/// the end of the feed.
pub fn divider_index<Id: PartialEq>(
  count: usize,
  unread_count: usize,
  tail_start: usize,
  tail_ids: &[Id],
  maybe_first_unread: Option<Id>,
) -> Option<usize> {
  if unread_count == 0 || count == 0 {
    return None;
  }
  if let Some(first) = maybe_first_unread
    && let Some(position) = tail_ids.iter().position(|id| *id == first)
  {
    return Some(tail_start + position);
  }
  Some(count.saturating_sub(unread_count))
}

/// The next (or previous) entry with unread messages after `maybe_current`, wrapping around the list.
/// `list` holds every entry in display order with whether it is unread.
pub fn next_unread<Id: Copy + PartialEq>(
  list: &[(Id, bool)],
  maybe_current: Option<Id>,
  step: Step,
) -> Option<Id> {
  if list.is_empty() {
    return None;
  }
  let len = list.len();
  let start = maybe_current.and_then(|current| list.iter().position(|(id, _)| *id == current));
  (1..=len)
    .map(|offset| match (start, step) {
      (Some(at), Step::Next) => (at + offset) % len,
      (Some(at), Step::Previous) => (at + len - offset % len) % len,
      (None, Step::Next) => offset - 1,
      (None, Step::Previous) => len - offset,
    })
    .map(|index| list[index])
    .find(|(id, is_unread)| *is_unread && Some(*id) != maybe_current)
    .map(|(id, _)| id)
}

/// How well `needle` matches `name`; the shared rule of every name search (#1536, #2513).
pub use teamcraft_client_api::fuzzy::fuzzy_score;

/// Moves `item` to the front of a most-recently-used list, keeping at most `max` entries.
pub fn push_recent<T: PartialEq>(list: &mut Vec<T>, item: T, max: usize) {
  list.retain(|existing| *existing != item);
  list.insert(0, item);
  list.truncate(max);
}

#[cfg(test)]
mod tests {
  use super::*;

  mod divider {
    use super::*;

    #[test]
    fn nothing_unread_has_no_divider() {
      assert_eq!(divider_index::<u32>(10, 0, 0, &[], None), None);
      assert_eq!(divider_index::<u32>(0, 3, 0, &[], None), None);
    }

    #[test]
    fn falls_back_to_the_unread_count_from_the_end() {
      assert_eq!(divider_index::<u32>(10, 3, 0, &[], None), Some(7));
      assert_eq!(divider_index::<u32>(2, 5, 0, &[], None), Some(0));
    }

    #[test]
    fn the_known_first_unread_message_wins() {
      let tail = [40_u32, 41, 42, 43];
      assert_eq!(divider_index(50, 1, 40, &tail, Some(42)), Some(42));
      // Unknown to the loaded tail: use the count.
      assert_eq!(divider_index(50, 1, 40, &tail, Some(7)), Some(49));
    }
  }

  mod unread {
    use super::*;

    const LIST: [(u32, bool); 5] = [(1, false), (2, true), (3, false), (4, true), (5, false)];

    #[test]
    fn steps_forward_and_back() {
      assert_eq!(next_unread(&LIST, Some(2), Step::Next), Some(4));
      assert_eq!(next_unread(&LIST, Some(4), Step::Previous), Some(2));
    }

    #[test]
    fn wraps_around() {
      assert_eq!(next_unread(&LIST, Some(5), Step::Next), Some(2));
      assert_eq!(next_unread(&LIST, Some(1), Step::Previous), Some(4));
    }

    #[test]
    fn starts_at_the_edges_without_a_current_entry() {
      assert_eq!(next_unread(&LIST, None, Step::Next), Some(2));
      assert_eq!(next_unread(&LIST, None, Step::Previous), Some(4));
      assert_eq!(next_unread(&LIST, Some(99), Step::Next), Some(2));
    }

    #[test]
    fn none_when_nothing_else_is_unread() {
      assert_eq!(next_unread(&[(1, false), (2, true)], Some(2), Step::Next), None);
      assert_eq!(next_unread::<u32>(&[], None, Step::Next), None);
    }
  }

  #[test]
  fn recent_list_moves_to_front_and_is_capped() {
    let mut list = vec![1, 2, 3];
    push_recent(&mut list, 3, 3);
    assert_eq!(list, [3, 1, 2]);
    push_recent(&mut list, 4, 3);
    assert_eq!(list, [4, 3, 1]);
  }
}
