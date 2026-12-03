//! Layout of the calendar views (docs/calendar.md §10.1): overlapping events side by side in a day
//! column, and event chips packed into month cells with "+n more". Pure arithmetic on the spans a
//! view already has; the shells only draw the result.

/// One timed item of a day column: its span in any unit (minutes of the day, milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaySpan {
  pub start: i64,
  pub end: i64,
}

/// Where an item sits in its day column: in `column` of `columns` equal columns, `span` columns wide
/// (an item stretches right while the columns there are free).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayPlacement {
  pub column: u16,
  pub span: u16,
  pub columns: u16,
}

/// One entry of a month view: its first and last day as day numbers (any consecutive numbering,
/// e.g. days since the epoch); inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthItem {
  pub first_day: i64,
  pub last_day: i64,
}

/// Month view of one week row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekRow {
  /// The chips to draw.
  pub chips: Vec<MonthChip>,
  /// Per day of the row (0 = first day): how many items the "+n more" of that cell stands for.
  pub more: Vec<u32>,
}

/// A chip in a week row: item `item` (index into the input) from day `first_column` of the row,
/// `span` days wide, on line `lane` of the cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonthChip {
  pub item: usize,
  pub first_column: u16,
  pub span: u16,
  pub lane: u16,
  /// The item began before this row (draw it open on the left).
  pub continues_from_before: bool,
  /// The item goes on after this row (draw it open on the right).
  pub continues_after: bool,
}

/// Places the items of one day column. Items that overlap (directly or through others) form a
/// group that shares the width; each takes the first free column. Items shorter than `min_length`
/// count as that long, so a zero-length item still gets room. The result is in the input's order.
pub fn layout_day(items: &[DaySpan], min_length: i64) -> Vec<DayPlacement> {
  let mut order: Vec<usize> = (0..items.len()).collect();
  let visual_end = |index: usize| {
    items[index]
      .end
      .max(items[index].start.saturating_add(min_length.max(1)))
  };
  order.sort_by_key(|&index| (items[index].start, std::cmp::Reverse(visual_end(index)), index));
  let mut placements = vec![
    DayPlacement {
      column: 0,
      span: 1,
      columns: 1,
    };
    items.len()
  ];
  let mut group: Vec<usize> = Vec::new();
  // End of each column of the current group.
  let mut column_ends: Vec<i64> = Vec::new();
  let mut group_end = i64::MIN;
  for index in order {
    if items[index].start >= group_end && !group.is_empty() {
      finish_group(&group, &column_ends, items, &mut placements, &visual_end);
      group.clear();
      column_ends.clear();
    }
    let column = match column_ends.iter().position(|end| *end <= items[index].start) {
      Some(free) => free,
      None => {
        column_ends.push(i64::MIN);
        column_ends.len() - 1
      },
    };
    column_ends[column] = visual_end(index);
    placements[index].column = u16::try_from(column).unwrap_or(u16::MAX);
    group_end = if group.is_empty() {
      visual_end(index)
    } else {
      group_end.max(visual_end(index))
    };
    group.push(index);
  }
  if !group.is_empty() {
    finish_group(&group, &column_ends, items, &mut placements, &visual_end);
  }
  placements
}

/// Sets the group's column count and lets each item stretch over free columns to its right.
fn finish_group(
  group: &[usize],
  column_ends: &[i64],
  items: &[DaySpan],
  placements: &mut [DayPlacement],
  visual_end: &impl Fn(usize) -> i64,
) {
  let columns = u16::try_from(column_ends.len()).unwrap_or(u16::MAX);
  for &index in group {
    let column = placements[index].column;
    let start = items[index].start;
    let end = visual_end(index);
    let blocked_at = group
      .iter()
      .filter(|&&other| other != index)
      .filter(|&&other| placements[other].column > column)
      .filter(|&&other| items[other].start < end && visual_end(other) > start)
      .map(|&other| placements[other].column)
      .min()
      .unwrap_or(columns);
    placements[index].columns = columns;
    placements[index].span = blocked_at.saturating_sub(column).max(1);
  }
}

/// Packs a month view: `weeks` rows of seven days from day `first_day`, at most `max_lanes` lines
/// per cell. When a cell has more items than lines, its last line shows "+n more" instead. A chip
/// spanning several days is shown only where every day it covers has room for its line; otherwise
/// it counts towards those days' "+n more". Longer items get the upper lines.
pub fn layout_month(items: &[MonthItem], first_day: i64, weeks: u16, max_lanes: u16) -> Vec<WeekRow> {
  (0..i64::from(weeks))
    .map(|week| layout_week(items, first_day + week * 7, max_lanes))
    .collect()
}

fn layout_week(items: &[MonthItem], row_start: i64, max_lanes: u16) -> WeekRow {
  let row_end = row_start + 6;
  let mut segments: Vec<(usize, i64, i64)> = items
    .iter()
    .enumerate()
    .filter(|(_, item)| {
      item.last_day >= row_start && item.first_day <= row_end && item.last_day >= item.first_day
    })
    .map(|(index, item)| (index, item.first_day.max(row_start), item.last_day.min(row_end)))
    .collect();
  // Starting earlier first, then longer first.
  segments.sort_by_key(|&(index, first, last)| (first, std::cmp::Reverse(last - first), index));
  // Lines taken per day.
  let mut taken: Vec<Vec<bool>> = vec![Vec::new(); 7];
  let mut lanes: Vec<usize> = Vec::with_capacity(segments.len());
  for &(_, first, last) in &segments {
    let days = (first - row_start) as usize..=(last - row_start) as usize;
    let lane = (0..)
      .find(|lane| {
        days
          .clone()
          .all(|day| !taken[day].get(*lane).copied().unwrap_or(false))
      })
      .unwrap_or(0);
    for day in days {
      if taken[day].len() <= lane {
        taken[day].resize(lane + 1, false);
      }
      taken[day][lane] = true;
    }
    lanes.push(lane);
  }
  let max_lanes = usize::from(max_lanes.max(1));
  let totals: Vec<usize> = (0..7)
    .map(|day| {
      segments
        .iter()
        .filter(|&&(_, first, last)| (first - row_start..=last - row_start).contains(&(day as i64)))
        .count()
    })
    .collect();
  // Lines a day can show chips on: all, or all but the "+n more" line.
  let limits: Vec<usize> = totals
    .iter()
    .map(|&total| {
      if total > max_lanes {
        max_lanes - 1
      } else {
        max_lanes
      }
    })
    .collect();
  let mut row = WeekRow {
    chips: Vec::new(),
    more: vec![0; 7],
  };
  for (&(index, first, last), &lane) in segments.iter().zip(&lanes) {
    let days = (first - row_start) as usize..=(last - row_start) as usize;
    if days.clone().all(|day| lane < limits[day]) {
      row.chips.push(MonthChip {
        item: index,
        first_column: u16::try_from(first - row_start).unwrap_or(0),
        span: u16::try_from(last - first + 1).unwrap_or(1),
        lane: u16::try_from(lane).unwrap_or(u16::MAX),
        continues_from_before: items[index].first_day < row_start,
        continues_after: items[index].last_day > row_end,
      });
    } else {
      for day in days {
        row.more[day] += 1;
      }
    }
  }
  row
}

#[cfg(test)]
mod tests {
  use super::*;

  mod day_column {
    use super::*;

    #[test]
    fn items_that_do_not_overlap_take_the_full_width() {
      let placed = layout_day(&[span(9, 10), span(10, 11)], 15);
      assert!(
        placed
          .iter()
          .all(|placement| placement.columns == 1 && placement.span == 1)
      );
    }

    #[test]
    fn two_overlapping_items_share_the_width() {
      let placed = layout_day(&[span(9, 11), span(10, 12)], 15);
      assert_eq!(placed[0], place(0, 1, 2));
      assert_eq!(placed[1], place(1, 1, 2));
    }

    #[test]
    fn a_chain_of_overlaps_is_one_group_and_free_columns_are_reused() {
      // A 9–11, B 10–12, C 11–13: C fits into A's column again.
      let placed = layout_day(&[span(9, 11), span(10, 12), span(11, 13)], 15);
      assert_eq!(placed[0], place(0, 1, 2));
      assert_eq!(placed[1], place(1, 1, 2));
      assert_eq!(placed[2], place(0, 1, 2));
    }

    #[test]
    fn an_item_stretches_over_free_columns_to_its_right() {
      // A 9–12, B 9–10, C 9–10 (three columns), D 10–12 under B and C: D spans both.
      let placed = layout_day(&[span(9, 12), span(9, 10), span(9, 10), span(10, 12)], 15);
      assert_eq!(placed[3], place(1, 2, 3));
      assert_eq!(placed[1].span, 1);
    }

    #[test]
    fn zero_length_items_get_the_minimum_length() {
      let placed = layout_day(
        &[DaySpan { start: 600, end: 600 }, DaySpan { start: 605, end: 605 }],
        15,
      );
      assert_eq!(placed[0].columns, 2);
    }

    #[test]
    fn the_longer_item_takes_the_first_column() {
      let placed = layout_day(&[span(9, 10), span(9, 12)], 15);
      assert_eq!(placed[1].column, 0);
      assert_eq!(placed[0].column, 1);
    }

    #[test]
    fn an_empty_day_has_no_placements() {
      assert!(layout_day(&[], 15).is_empty());
    }
  }

  mod month {
    use super::*;

    #[test]
    fn a_multi_day_item_spans_its_days_and_continues_on_the_next_row() {
      let rows = layout_month(
        &[MonthItem {
          first_day: 5,
          last_day: 9,
        }],
        0,
        2,
        3,
      );
      assert_eq!(rows[0].chips[0].first_column, 5);
      assert_eq!(rows[0].chips[0].span, 2);
      assert!(rows[0].chips[0].continues_after);
      assert_eq!(rows[1].chips[0].first_column, 0);
      assert_eq!(rows[1].chips[0].span, 3);
      assert!(rows[1].chips[0].continues_from_before);
    }

    #[test]
    fn a_full_cell_shows_more() {
      let items: Vec<MonthItem> = (0..5)
        .map(|_| MonthItem {
          first_day: 2,
          last_day: 2,
        })
        .collect();
      let rows = layout_month(&items, 0, 1, 3);
      assert_eq!(rows[0].chips.len(), 2);
      assert_eq!(rows[0].more[2], 3);
      assert_eq!(rows[0].more.iter().sum::<u32>(), 3);
    }

    #[test]
    fn a_cell_with_exactly_enough_lines_shows_all() {
      let items: Vec<MonthItem> = (0..3)
        .map(|_| MonthItem {
          first_day: 2,
          last_day: 2,
        })
        .collect();
      let rows = layout_month(&items, 0, 1, 3);
      assert_eq!(rows[0].chips.len(), 3);
      assert_eq!(rows[0].more, vec![0; 7]);
    }

    #[test]
    fn a_long_chip_hidden_by_one_full_day_counts_on_each_of_its_days() {
      // Three one-day items on day 3, a chip over days 1–4 on line 0 is fine; with max 2 lines day 3
      // is full, so items on line ≥ 1 of day 3 go into "+n more".
      let items = vec![
        MonthItem {
          first_day: 1,
          last_day: 4,
        },
        MonthItem {
          first_day: 3,
          last_day: 3,
        },
        MonthItem {
          first_day: 3,
          last_day: 3,
        },
      ];
      let rows = layout_month(&items, 0, 1, 2);
      assert_eq!(rows[0].chips.len(), 1);
      assert_eq!(rows[0].chips[0].item, 0);
      assert_eq!(rows[0].more[3], 2);
    }
  }

  fn span(from_hour: i64, to_hour: i64) -> DaySpan {
    DaySpan {
      start: from_hour * 60,
      end: to_hour * 60,
    }
  }

  fn place(column: u16, span: u16, columns: u16) -> DayPlacement {
    DayPlacement {
      column,
      span,
      columns,
    }
  }
}
