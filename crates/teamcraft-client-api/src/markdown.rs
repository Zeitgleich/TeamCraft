//! A small, safe Markdown subset for message bodies. It produces a tree the UI turns into elements, so
//! no HTML string is ever injected. Supported: paragraphs, `#` headings, `>` quotes, `-` and `1.`
//! lists, fenced code, GitHub-style tables (`| a | b |` over a `|---|:---:|` delimiter row, cells
//! holding inline content), `code`, **bold**, _italic_, __underline__, ~~strike~~, http(s) links
//! (bare or `[label](url)`) and @mentions. Everything else is text.
//!
//! [`to_source`] writes a tree back into this format; the composer's editor stores what the user
//! formatted through it, so `parse(to_source(blocks))` reads back the same text with the same
//! formatting on every character.

/// How message permalinks start (the client core makes them).
pub const PERMALINK_PREFIX: &str = "teamcraft:/c/";

/// Schemes a link may use; anything else stays text.
const LINK_PREFIXES: [&str; 3] = ["https://", "http://", PERMALINK_PREFIX];

/// The deepest heading the subset has (`###`).
pub const MAX_HEADING_LEVEL: u8 = 3;

/// The longest list number accepted (`123456789.`), so a long number in text isn't a list.
const MAX_LIST_NUMBER_DIGITS: usize = 9;

/// Messages longer than this many lines (or characters) start collapsed with a "Show more" button.
const LONG_MESSAGE_LINES: usize = 14;
const LONG_MESSAGE_CHARS: usize = 1_400;

/// The table size [`parse`] accepts by default; a bigger table stays text.
const DEFAULT_MAX_TABLE_COLUMNS: usize = 20;
const DEFAULT_MAX_TABLE_ROWS: usize = 200;

/// Between the cells of a table row where a table is shown as one line of text (previews).
const CELL_SEPARATOR: &str = " · ";

/// Emphasis from the outside in, the order the composer's editor nests it in.
const EMPHASIS: [Mark; 4] = [Mark::Underline, Mark::Bold, Mark::Strike, Mark::Italic];

/// The emphasis a run keeps first when the subset can't write all of it at the run's spot.
const KEPT_FIRST: [Mark; 4] = [Mark::Bold, Mark::Italic, Mark::Strike, Mark::Underline];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
  /// Lines of inline content; a newline in the source becomes a line break.
  Paragraph(Vec<Vec<Inline>>),
  /// `#` to `###`.
  Heading { level: u8, content: Vec<Inline> },
  /// Consecutive `>` lines.
  Quote(Vec<Vec<Inline>>),
  /// Consecutive `-` (or `*`) items, or `1.` items numbered from `start`.
  List { kind: ListKind, items: Vec<Vec<Inline>> },
  Code {
    maybe_language: Option<String>,
    code: String,
  },
  /// A header row over a delimiter row (`|---|:---:|`), then body rows.
  Table(Table),
}

/// One line of inline content: a cell of a table.
pub type Cell = Vec<Inline>;

/// A table: every row has one cell per column, the header too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
  /// One per column, from the delimiter row.
  pub alignments: Vec<Alignment>,
  pub header: Vec<Cell>,
  pub rows: Vec<Vec<Cell>>,
}

/// How a column's cells are aligned: `---` (as the reader's language runs), `:---`, `:---:`, `---:`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
  #[default]
  Default,
  Left,
  Center,
  Right,
}

/// The biggest table that is read as one; a bigger block stays text, as before tables existed, so a
/// pasted spreadsheet can't turn into a huge element tree. Clients pass their setting to
/// [`parse_with`]; [`parse`] uses the defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableLimits {
  pub max_columns: usize,
  /// Body rows, without the header.
  pub max_rows: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
  Bulleted,
  Numbered { start: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
  Text(String),
  Bold(Vec<Inline>),
  Italic(Vec<Inline>),
  Underline(Vec<Inline>),
  Strike(Vec<Inline>),
  Code(String),
  /// A bare link: the URL is its own label.
  Link(String),
  /// `[label](url)`; the UI shows the URL as the tooltip, so the label can't hide where it goes.
  LabeledLink {
    url: String,
    label: String,
  },
  Mention(String),
}

/// What one source line is, before consecutive lines are grouped into blocks.
pub(crate) enum Line<'a> {
  Text(&'a str),
  Heading(u8, &'a str),
  Quote(&'a str),
  Item(ListKind, &'a str),
}

impl Block {
  /// Every line of inline content in the block, table cells included; none in code.
  pub fn inline_lines(&self) -> Vec<&[Inline]> {
    match self {
      Self::Paragraph(lines) | Self::Quote(lines) | Self::List { items: lines, .. } => {
        lines.iter().map(Vec::as_slice).collect()
      },
      Self::Heading { content, .. } => vec![content.as_slice()],
      Self::Code { .. } => Vec::new(),
      Self::Table(table) => std::iter::once(&table.header)
        .chain(&table.rows)
        .flatten()
        .map(Vec::as_slice)
        .collect(),
    }
  }
}

impl Default for TableLimits {
  fn default() -> Self {
    Self {
      max_columns: DEFAULT_MAX_TABLE_COLUMNS,
      max_rows: DEFAULT_MAX_TABLE_ROWS,
    }
  }
}

pub fn parse(source: &str) -> Vec<Block> {
  parse_with(source, TableLimits::default())
}

/// [`parse`] with the table size this client allows.
pub fn parse_with(source: &str, limits: TableLimits) -> Vec<Block> {
  let mut blocks: Vec<Block> = Vec::new();
  let mut maybe_fence: Option<(Option<String>, Vec<&str>)> = None;
  let lines: Vec<&str> = source.lines().collect();
  let mut at = 0;

  while let Some(&line) = lines.get(at) {
    at += 1;
    if let Some((language, mut code_lines)) = maybe_fence.take() {
      if line.trim_end() == "```" {
        blocks.push(Block::Code {
          maybe_language: language,
          code: code_lines.join("\n"),
        });
      } else {
        code_lines.push(line);
        maybe_fence = Some((language, code_lines));
      }
    } else if let Some(info) = line.trim_start().strip_prefix("```") {
      let info = info.trim();
      maybe_fence = Some(((!info.is_empty()).then(|| info.to_owned()), Vec::new()));
    } else if let Some(found) = table_at(&lines, at - 1, limits) {
      if let Some(lead) = found.maybe_lead {
        push_line(&mut blocks, Line::Text(lead));
      }
      blocks.push(Block::Table(found.table));
      at += found.used - 1;
    } else {
      push_line(&mut blocks, classify(line));
    }
  }
  // An unterminated fence still renders as code instead of swallowing the rest silently.
  if let Some((language, code_lines)) = maybe_fence {
    blocks.push(Block::Code {
      maybe_language: language,
      code: code_lines.join("\n"),
    });
  }
  blocks
}

/// Adds a line to the block it continues, or starts a new block.
fn push_line(blocks: &mut Vec<Block>, line: Line<'_>) {
  match (blocks.last_mut(), line) {
    (Some(Block::Paragraph(lines)), Line::Text(text)) => lines.push(parse_inline(text)),
    (Some(Block::Quote(lines)), Line::Quote(text)) => lines.push(parse_inline(text)),
    (Some(Block::List { kind, items }), Line::Item(item_kind, text)) if same_list(*kind, item_kind) => {
      items.push(parse_inline(text));
    },
    (_, Line::Text(text)) => blocks.push(Block::Paragraph(vec![parse_inline(text)])),
    (_, Line::Quote(text)) => blocks.push(Block::Quote(vec![parse_inline(text)])),
    (_, Line::Item(kind, text)) => blocks.push(Block::List {
      kind,
      items: vec![parse_inline(text)],
    }),
    (_, Line::Heading(level, text)) => blocks.push(Block::Heading {
      level,
      content: parse_inline(text),
    }),
  }
}

fn same_list(list: ListKind, item: ListKind) -> bool {
  matches!(
    (list, item),
    (ListKind::Bulleted, ListKind::Bulleted) | (ListKind::Numbered { .. }, ListKind::Numbered { .. })
  )
}

pub(crate) fn classify(line: &str) -> Line<'_> {
  let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
  if (1..=usize::from(MAX_HEADING_LEVEL)).contains(&hashes)
    && let Some(text) = line[hashes..].strip_prefix(' ')
  {
    // Invariant: `hashes` is at most MAX_HEADING_LEVEL, which fits in u8.
    return Line::Heading(hashes as u8, text);
  }
  if line == ">" {
    return Line::Quote("");
  }
  if let Some(text) = line.strip_prefix("> ") {
    return Line::Quote(text);
  }
  if let Some(text) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
    return Line::Item(ListKind::Bulleted, text);
  }
  let digits = line.bytes().take_while(u8::is_ascii_digit).count();
  if (1..=MAX_LIST_NUMBER_DIGITS).contains(&digits)
    && let Some(text) = line[digits..].strip_prefix(". ")
    && let Ok(start) = line[..digits].parse::<u32>()
  {
    return Line::Item(ListKind::Numbered { start }, text);
  }
  Line::Text(line)
}

/// A table found at a line: what [`table_at`] returns.
struct FoundTable<'a> {
  /// Text before the header row's first `|` that isn't a cell of the table (see [`table_at`]).
  maybe_lead: Option<&'a str>,
  table: Table,
  /// Source lines the table takes, borders included.
  used: usize,
}

/// The table starting at `lines[at]`, as GitHub reads one, with two allowances for what bots and
/// scripts write:
///
/// - A header row with a `|`, then a delimiter row with as many cells, then every following row
///   with a `|` and no more cells (fewer are filled up with empty ones). A longer row, a line
///   without a `|`, a list, quote, heading or fence ends the table.
/// - A delimiter row among the body rows (a bottom border, a separator between groups) is a border,
///   not a row.
/// - Text before the header's first `|`, when the delimiter row starts with a `|` and the header
///   has exactly one cell more than it (`, | a | b |` over `|---|---|`), isn't a column: it stays a
///   line of text before the table.
/// - A table never starts right below a line that is a row itself (has a `|`): those lines are the
///   rows of a block that isn't a table, so a row near its end that happens to sit over a border
///   doesn't become a table of its own. The whole block is a table, or none of it is.
///
/// Anything else, or a table over `limits`, is no table.
fn table_at<'a>(lines: &[&'a str], at: usize, limits: TableLimits) -> Option<FoundTable<'a>> {
  let [header_line, delimiter, body @ ..] = lines.get(at..)? else {
    return None;
  };
  if !matches!(classify(header_line), Line::Text(_)) || follows_row(lines, at) {
    return None;
  }
  let alignments = delimiter_row(delimiter)?;
  let columns = alignments.len();
  let mut header = row_cells(header_line)?;
  let mut maybe_lead = None;
  let has_stray_lead = header.len() == columns + 1
    && !header_line.trim_start().starts_with('|')
    && delimiter.trim_start().starts_with('|');
  if has_stray_lead {
    let lead = header.remove(0);
    maybe_lead = (!lead.is_empty()).then_some(lead);
  }
  if header.len() != columns || columns > limits.max_columns {
    return None;
  }
  let mut raw_rows: Vec<Vec<&str>> = Vec::new();
  let mut used = 2;
  for line in body {
    let is_row_line = matches!(classify(line), Line::Text(_)) && !line.trim_start().starts_with("```");
    let Some(cells) = row_cells(line).filter(|cells| is_row_line && cells.len() <= columns) else {
      break;
    };
    used += 1;
    if !delimiter_row(line).is_some_and(|border| border.len() == columns) {
      raw_rows.push(cells);
    }
  }
  if raw_rows.len() > limits.max_rows {
    return None;
  }
  let cells = |raw: &[&str]| -> Vec<Cell> {
    (0..columns)
      .map(|column| raw.get(column).map(|cell| cell_inlines(cell)).unwrap_or_default())
      .collect()
  };
  let table = Table {
    alignments,
    header: cells(&header),
    rows: raw_rows.iter().map(|row| cells(row)).collect(),
  };
  Some(FoundTable {
    maybe_lead,
    table,
    used,
  })
}

/// Whether the line above `lines[at]` is a line of text with a `|`: a row of the block above.
fn follows_row(lines: &[&str], at: usize) -> bool {
  at.checked_sub(1)
    .and_then(|above| lines.get(above))
    .is_some_and(|above| matches!(classify(above), Line::Text(_)) && row_cells(above).is_some())
}

/// The cells of a table row, trimmed, or `None` without an unescaped `|`. Pipes at the line's edges
/// are optional; `\|` is a pipe in a cell, also inside code.
fn row_cells(line: &str) -> Option<Vec<&str>> {
  let line = line.trim();
  let mut cells = Vec::new();
  let mut start = 0;
  let mut is_escaped = false;
  for (at, ch) in line.char_indices() {
    if is_escaped {
      is_escaped = false;
    } else if ch == '\\' {
      is_escaped = true;
    } else if ch == '|' {
      cells.push(&line[start..at]);
      start = at + 1;
    }
  }
  if cells.is_empty() {
    return None;
  }
  let ends_with_pipe = start == line.len();
  cells.push(&line[start..]);
  if line.starts_with('|') {
    cells.remove(0);
  }
  if ends_with_pipe {
    cells.pop();
  }
  (!cells.is_empty()).then(|| cells.into_iter().map(str::trim).collect())
}

/// The column alignments of a delimiter row (`| --- | :--: |`).
fn delimiter_row(line: &str) -> Option<Vec<Alignment>> {
  row_cells(line)?
    .into_iter()
    .map(|cell| {
      let maybe_after_colon = cell.strip_prefix(':');
      let is_left = maybe_after_colon.is_some();
      let rest = maybe_after_colon.unwrap_or(cell);
      let maybe_dashes = rest.strip_suffix(':');
      let is_right = maybe_dashes.is_some();
      let dashes = maybe_dashes.unwrap_or(rest);
      if dashes.is_empty() || !dashes.bytes().all(|byte| byte == b'-') {
        return None;
      }
      Some(match (is_left, is_right) {
        (false, false) => Alignment::Default,
        (true, false) => Alignment::Left,
        (true, true) => Alignment::Center,
        (false, true) => Alignment::Right,
      })
    })
    .collect()
}

/// A cell's inline content: `\|` is a pipe, also inside code, which is verbatim otherwise.
fn cell_inlines(raw: &str) -> Cell {
  let mut unescaped = String::with_capacity(raw.len());
  let mut chars = raw.chars();
  while let Some(ch) = chars.next() {
    if ch != '\\' {
      unescaped.push(ch);
      continue;
    }
    match chars.next() {
      Some('|') => unescaped.push('|'),
      Some(next) => {
        unescaped.push('\\');
        unescaped.push(next);
      },
      None => unescaped.push('\\'),
    }
  }
  parse_inline(&unescaped)
}

/// `source` with every table written as lines of text, the cells of a row separated by a dot: for
/// notifications and reply previews, which show the source otherwise. Without a table, as it was.
pub fn readable_tables(source: &str) -> std::borrow::Cow<'_, str> {
  let lines: Vec<&str> = source.lines().collect();
  let mut out: Vec<String> = Vec::new();
  let mut has_table = false;
  let mut is_in_fence = false;
  let mut at = 0;
  while let Some(&line) = lines.get(at) {
    if !is_in_fence && let Some(found) = table_at(&lines, at, TableLimits::default()) {
      has_table = true;
      out.extend(found.maybe_lead.map(str::to_owned));
      let table = found.table;
      out.extend(std::iter::once(&table.header).chain(&table.rows).map(|row| {
        row
          .iter()
          .map(|cell| plain_text(cell))
          .filter(|text| !text.is_empty())
          .collect::<Vec<_>>()
          .join(CELL_SEPARATOR)
      }));
      at += found.used;
      continue;
    }
    if is_in_fence {
      is_in_fence = line.trim_end() != "```";
    } else {
      is_in_fence = line.trim_start().starts_with("```");
    }
    out.push(line.to_owned());
    at += 1;
  }
  if has_table {
    std::borrow::Cow::Owned(out.join("\n"))
  } else {
    std::borrow::Cow::Borrowed(source)
  }
}

/// Pasted plain text: every line literal, except the Markdown tables in it, which stay tables (a
/// table copied from a message or a Markdown file).
pub fn literal_with_tables(plain: &str) -> Vec<Block> {
  let lines: Vec<&str> = plain.lines().collect();
  let mut blocks: Vec<Block> = Vec::new();
  let mut at = 0;
  while let Some(&line) = lines.get(at) {
    if let Some(found) = table_at(&lines, at, TableLimits::default()) {
      if let Some(lead) = found.maybe_lead {
        push_literal(&mut blocks, lead);
      }
      blocks.push(Block::Table(found.table));
      at += found.used;
      continue;
    }
    push_literal(&mut blocks, line);
    at += 1;
  }
  blocks
}

/// Adds a literal line to the paragraph before it, or starts one.
fn push_literal(blocks: &mut Vec<Block>, line: &str) {
  let content = vec![Inline::Text(line.to_owned())];
  match blocks.last_mut() {
    Some(Block::Paragraph(lines)) => lines.push(content),
    _ => blocks.push(Block::Paragraph(vec![content])),
  }
}

pub fn parse_inline(text: &str) -> Vec<Inline> {
  let mut out = Vec::new();
  let mut plain = String::new();
  let mut rest = text;

  while let Some(ch) = rest.chars().next() {
    let maybe_prev = plain.chars().last();
    let before_is_boundary = maybe_prev.is_none_or(|prev| !prev.is_alphanumeric());
    let before_is_word_start = before_is_boundary && maybe_prev != Some('_');
    let parsed = match ch {
      '`' => delimited(rest, "`").map(|(inner, used)| (Inline::Code(inner.to_owned()), used)),
      '*' if rest.starts_with("**") => {
        delimited(rest, "**").map(|(inner, used)| (Inline::Bold(parse_inline(inner)), used))
      },
      '~' if rest.starts_with("~~") => {
        delimited(rest, "~~").map(|(inner, used)| (Inline::Strike(parse_inline(inner)), used))
      },
      // `snake_case` is not emphasis, so underscores need a word boundary in front.
      '_' if before_is_word_start && rest.starts_with("__") => {
        delimited(rest, "__").map(|(inner, used)| (Inline::Underline(parse_inline(inner)), used))
      },
      '_' if before_is_word_start => {
        delimited(rest, "_").map(|(inner, used)| (Inline::Italic(parse_inline(inner)), used))
      },
      // A single `*` marks italics inside a word as well (`un*believ*able`), as in CommonMark.
      '*' => delimited(rest, "*").map(|(inner, used)| (Inline::Italic(parse_inline(inner)), used)),
      '[' => labeled_link(rest),
      // A backslash before punctuation makes it literal (`\\_` is an underscore).
      '\\' => rest[1..]
        .chars()
        .next()
        .filter(char::is_ascii_punctuation)
        .map(|escaped| (Inline::Text(escaped.to_string()), 1 + escaped.len_utf8())),
      '@' if before_is_boundary => mention(rest),
      'h' | 't' if before_is_boundary => link(rest),
      _ => None,
    };
    match parsed {
      Some((Inline::Text(escaped), used)) => {
        plain.push_str(&escaped);
        rest = &rest[used..];
      },
      Some((inline, used)) => {
        if !plain.is_empty() {
          out.push(Inline::Text(std::mem::take(&mut plain)));
        }
        out.push(inline);
        rest = &rest[used..];
      },
      None => {
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
      },
    }
  }
  if !plain.is_empty() {
    out.push(Inline::Text(plain));
  }
  out
}

/// Returns the content between `marker` at the start of `rest` and the next unescaped `marker`, plus
/// the bytes used.
pub(crate) fn delimited<'a>(rest: &'a str, marker: &str) -> Option<(&'a str, usize)> {
  let body = &rest[marker.len()..];
  // Code is verbatim; elsewhere `\*` inside the span doesn't close it.
  let end = if marker == "`" {
    body.find(marker)?
  } else {
    find_unescaped(body, marker)?
  };
  let inner = &body[..end];
  // `** **` or `__` are not emphasis; the content must start and end on a non-space.
  if inner.is_empty() || inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace) {
    return None;
  }
  Some((inner, marker.len() * 2 + end))
}

/// Byte offset of the first `needle` in `haystack` that isn't escaped by a backslash.
pub(crate) fn find_unescaped(haystack: &str, needle: &str) -> Option<usize> {
  let mut is_escaped = false;
  for (at, ch) in haystack.char_indices() {
    if is_escaped {
      is_escaped = false;
    } else if ch == '\\' {
      is_escaped = true;
    } else if haystack[at..].starts_with(needle) {
      return Some(at);
    }
  }
  None
}

pub(crate) fn mention(rest: &str) -> Option<(Inline, usize)> {
  let name: String = rest[1..]
    .chars()
    .take_while(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '-'))
    .collect();
  let name = name.trim_end_matches(['.', '-']).to_owned();
  if name.is_empty() {
    return None;
  }
  let used = 1 + name.len();
  Some((Inline::Mention(name), used))
}

pub(crate) fn link(rest: &str) -> Option<(Inline, usize)> {
  // `teamcraft:/c/...` is a permalink to a message (shown as a chip, never opened by the browser).
  let url = link_at(rest)?;
  Some((Inline::Link(url.to_owned()), url.len()))
}

/// The bare link `rest` starts with, without trailing punctuation.
fn link_at(rest: &str) -> Option<&str> {
  let prefix = LINK_PREFIXES
    .into_iter()
    .find(|prefix| rest.starts_with(prefix))?;
  let mut url = rest.split(char::is_whitespace).next().unwrap_or(rest);
  // Trailing punctuation ends the sentence, not the link; a `)` only when it closes nothing in the
  // URL, so `(see https://example.com/a)` loses it and `…/Rust_(language)` keeps it.
  loop {
    url = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    match url.strip_suffix(')') {
      Some(shorter) if url.matches(')').count() > url.matches('(').count() => url = shorter,
      _ => break,
    }
  }
  (url.len() > prefix.len()).then_some(url)
}

/// `[label](https://…)`: the label is plain text, the URL must be a link the subset allows.
pub(crate) fn labeled_link(rest: &str) -> Option<(Inline, usize)> {
  let label_end = 1 + find_unescaped(&rest[1..], "]")?;
  let raw_label = &rest[1..label_end];
  let target = rest[label_end + 1..].strip_prefix('(')?;
  let url_end = target.find(')')?;
  let url = &target[..url_end];
  let is_allowed = LINK_PREFIXES
    .into_iter()
    .any(|prefix| url.len() > prefix.len() && url.starts_with(prefix));
  if !is_allowed || url.contains(char::is_whitespace) || raw_label.trim().is_empty() {
    return None;
  }
  let label = unescape(raw_label);
  // `(` + url + `)` after the `]`.
  let used = label_end + 1 + 1 + url_end + 1;
  Some((
    Inline::LabeledLink {
      url: decode_parens(url),
      label,
    },
    used,
  ))
}

/// Parentheses in a `[label](url)` target are written as `%28` and `%29` (the first `)` ends the
/// target), and read back as they were; percent-encoded and plain parentheses address the same thing.
fn encode_parens(url: &str) -> String {
  url.replace('(', "%28").replace(')', "%29")
}

fn decode_parens(url: &str) -> String {
  url.replace("%28", "(").replace("%29", ")")
}

fn unescape(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  let mut chars = text.chars().peekable();
  while let Some(ch) = chars.next() {
    match chars.peek() {
      Some(next) if ch == '\\' && next.is_ascii_punctuation() => {
        out.push(*next);
        chars.next();
      },
      _ => out.push(ch),
    }
  }
  out
}

/// Whether a message body is long enough to start collapsed in the feed.
pub fn is_long(body: &str) -> bool {
  body.lines().count() > LONG_MESSAGE_LINES || body.chars().count() > LONG_MESSAGE_CHARS
}

/// Whether `url` may be the target of a link (what the parser accepts).
pub fn is_allowed_link(url: &str) -> bool {
  link_at(url) == Some(url)
}

/// `example.com` means `https://example.com`; an address with a scheme (or a permalink into the
/// app) stays as it is.
pub fn with_scheme(url: &str) -> String {
  if url.contains("://") || url.starts_with(PERMALINK_PREFIX) {
    url.to_owned()
  } else {
    format!("https://{url}")
  }
}

/// Writes blocks in the subset so that [`parse`] reads the same text with the same formatting back.
/// Text that would read as markup is escaped; formatting the subset can't express at a spot
/// (underline starting inside a word) is dropped there rather than shown as stray markers, and the
/// rest of the line keeps its formatting.
pub fn to_source(blocks: &[Block]) -> String {
  let mut lines: Vec<String> = Vec::new();
  let mut is_after_table = false;
  for block in blocks {
    match block {
      Block::Paragraph(paragraph) => {
        let mut written: Vec<String> = paragraph
          .iter()
          .map(|line| escape_line_start(&line_source(line)))
          .collect();
        escape_table_lookalikes(&mut written, is_after_table);
        lines.extend(written);
      },
      // A table right after a table would continue it; an empty line ends it.
      Block::Table(table) if !table.header.is_empty() => {
        if is_after_table {
          lines.push(String::new());
        } else if let Some(above) = lines.last_mut()
          && matches!(classify(above), Line::Text(_))
          && row_cells(above).is_some()
        {
          // A table doesn't start below a row (table_at), so the line above keeps its pipes as text.
          *above = escape_pipes(above);
        }
        let columns = table.header.len();
        lines.push(row_source(&table.header, columns));
        let delimiters: Vec<&str> = (0..columns)
          .map(
            |column| match table.alignments.get(column).copied().unwrap_or_default() {
              Alignment::Default => "---",
              Alignment::Left => ":---",
              Alignment::Center => ":---:",
              Alignment::Right => "---:",
            },
          )
          .collect();
        lines.push(format!("| {} |", delimiters.join(" | ")));
        lines.extend(table.rows.iter().map(|row| row_source(row, columns)));
      },
      Block::Table(_) => {},
      Block::Heading { level, content } => {
        let level = (*level).clamp(1, MAX_HEADING_LEVEL);
        lines.push(format!(
          "{} {}",
          "#".repeat(usize::from(level)),
          line_source(content)
        ));
      },
      Block::Quote(quote) => lines.extend(quote.iter().map(|line| match line_source(line) {
        text if text.is_empty() => ">".to_owned(),
        text => format!("> {text}"),
      })),
      Block::List { kind, items } => {
        for (index, item) in items.iter().enumerate() {
          let marker = match kind {
            ListKind::Bulleted => "-".to_owned(),
            ListKind::Numbered { start } => format!("{}.", u64::from(*start) + index as u64),
          };
          lines.push(format!("{marker} {}", line_source(item)));
        }
      },
      Block::Code { maybe_language, code } => {
        lines.push(format!("```{}", maybe_language.as_deref().unwrap_or_default()));
        lines.extend(code.lines().map(str::to_owned));
        lines.push("```".to_owned());
      },
    }
    is_after_table = matches!(block, Block::Table(table) if !table.header.is_empty());
  }
  lines.join("\n")
}

/// A table row in the subset, with `columns` cells (missing ones empty, extra ones left out). A row
/// that would read as a border (every cell dashes) starts with an escaped character.
fn row_source(row: &[Cell], columns: usize) -> String {
  let mut cells: Vec<String> = (0..columns)
    .map(|column| {
      row
        .get(column)
        .map(|cell| escape_pipes(&line_source(cell)))
        .unwrap_or_default()
    })
    .collect();
  let written = format!("| {} |", cells.join(" | "));
  if delimiter_row(&written).is_none() {
    return written;
  }
  if let Some(first) = cells.first_mut() {
    first.insert(0, '\\');
  }
  format!("| {} |", cells.join(" | "))
}

/// Paragraph lines that would read as a table (a line with a `|` over a delimiter row) or as a row
/// of the table just before keep their pipes as text.
fn escape_table_lookalikes(lines: &mut [String], is_after_table: bool) {
  for index in 0..lines.len() {
    let is_header = lines
      .get(index + 1)
      .is_some_and(|next| delimiter_row(next).is_some());
    let is_row = index == 0 && is_after_table;
    if (is_header || is_row) && row_cells(&lines[index]).is_some() {
      lines[index] = escape_pipes(&lines[index]);
    }
  }
}

/// Every `|` that isn't escaped yet written as `\|`.
fn escape_pipes(source: &str) -> String {
  let mut out = String::with_capacity(source.len());
  let mut is_escaped = false;
  for ch in source.chars() {
    if is_escaped {
      is_escaped = false;
    } else if ch == '\\' {
      is_escaped = true;
    } else if ch == '|' {
      out.push('\\');
    }
    out.push(ch);
  }
  out
}

/// One line of inline content in the subset. Tries the nested form with the lightest escaping first
/// and checks each candidate by parsing it again, so the result reads back with the same text and
/// the same formatting on every character. Where the nested form can't be read back (an italic end
/// of a bold word, `**a*b***`), the line is written run by run; formatting that can't be written at
/// its spot at all is left out there, and only if even that doesn't read back is the line plain
/// text (issue #791: one such spot used to drop the formatting of the whole message).
fn line_source(inlines: &[Inline]) -> String {
  let expected = pieces(inlines);
  for escaping in [Escaping::Light, Escaping::Strict] {
    let candidate = write_inlines(inlines, escaping, None);
    if pieces(&parse_inline(&candidate)) == expected {
      return candidate;
    }
  }
  let by_runs = write_runs(inlines);
  if is_faithful(&pieces(&parse_inline(&by_runs)), &expected) {
    return by_runs;
  }
  write_inlines(&[Inline::Text(plain_text(inlines))], Escaping::Strict, None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escaping {
  /// Only what the parser can't miss: backslashes before punctuation.
  Light,
  /// Every character that can open markup, except inside links and mentions.
  Strict,
}

/// `maybe_enclosing` is the marker of the emphasis the inlines are in, if any.
fn write_inlines(inlines: &[Inline], escaping: Escaping, maybe_enclosing: Option<&str>) -> String {
  let mut out = String::new();
  for (index, inline) in inlines.iter().enumerate() {
    // Spaces at an emphasis' edges move outside it (see `wrap`), so they don't keep markers apart.
    let maybe_touching = maybe_enclosing.filter(|_| {
      matches!(inline, Inline::Italic(_))
        && (out.trim().is_empty() || inlines[index + 1..].iter().all(is_blank_text))
    });
    write_inline(&mut out, inline, escaping, maybe_touching);
  }
  out
}

/// `maybe_touching` is the marker of the enclosing emphasis when `inline` sits right at its edge.
fn write_inline(out: &mut String, inline: &Inline, escaping: Escaping, maybe_touching: Option<&str>) {
  match inline {
    Inline::Text(text) => out.push_str(&escape_text(text, escaping)),
    Inline::Bold(inner) => wrap(out, "**", inner, escaping),
    Inline::Strike(inner) => wrap(out, "~~", inner, escaping),
    Inline::Underline(inner) => wrap(out, "__", inner, escaping),
    // `_` doesn't clash with a `**` around it, but needs a word boundary in front, can't hold
    // another `_` and can't touch a `__` (`___x___` pairs wrongly); `*` covers those cases.
    Inline::Italic(inner) => {
      let after_word = out.chars().last().is_some_and(char::is_alphanumeric);
      let holds_underscore = write_inlines(inner, escaping, None).contains('_');
      let touches_underline = maybe_touching == Some("__");
      let marker = if after_word || holds_underscore || touches_underline {
        "*"
      } else {
        "_"
      };
      wrap(out, marker, inner, escaping);
    },
    Inline::Code(code) if code.contains('`') || code.trim() != code || code.is_empty() => {
      out.push_str(&escape_text(code, Escaping::Strict));
    },
    Inline::Code(code) => {
      out.push('`');
      out.push_str(code);
      out.push('`');
    },
    Inline::Link(url) => out.push_str(url),
    Inline::LabeledLink { url, label } => {
      out.push('[');
      for ch in label.chars() {
        if ch.is_ascii_punctuation() && matches!(ch, '[' | ']' | '\\') {
          out.push('\\');
        }
        out.push(ch);
      }
      out.push_str("](");
      out.push_str(&encode_parens(url));
      out.push(')');
    },
    Inline::Mention(name) => {
      out.push('@');
      out.push_str(name);
    },
  }
}

fn is_blank_text(inline: &Inline) -> bool {
  matches!(inline, Inline::Text(text) if text.trim().is_empty())
}

/// Emphasis around `inner`; spaces at its edges move outside, since `** x**` isn't emphasis.
fn wrap(out: &mut String, marker: &str, inner: &[Inline], escaping: Escaping) {
  let body = write_inlines(inner, escaping, Some(marker));
  let trimmed = body.trim();
  if trimmed.is_empty() {
    out.push_str(&body);
    return;
  }
  let leading = &body[..body.len() - body.trim_start().len()];
  let trailing = &body[body.trim_end().len()..];
  out.push_str(leading);
  out.push_str(marker);
  out.push_str(trimmed);
  out.push_str(marker);
  out.push_str(trailing);
}

fn escape_text(text: &str, escaping: Escaping) -> String {
  let mut out = String::with_capacity(text.len());
  let mut rest = text;
  while let Some(ch) = rest.chars().next() {
    let before_is_boundary = out.chars().last().is_none_or(|prev| !prev.is_alphanumeric());
    // Links and mentions stay verbatim: a backslash inside them would change what they point to.
    let verbatim = match ch {
      'h' | 't' if before_is_boundary => link_at(rest).map(str::len),
      '@' if before_is_boundary => mention(rest).map(|(_, used)| used),
      _ => None,
    };
    if let Some(used) = verbatim {
      out.push_str(&rest[..used]);
      rest = &rest[used..];
      continue;
    }
    let next_is_punctuation = rest[ch.len_utf8()..]
      .chars()
      .next()
      .is_some_and(|next| next.is_ascii_punctuation());
    let needs_escape = match (escaping, ch) {
      (_, '\\') => next_is_punctuation,
      (Escaping::Light, _) => false,
      (Escaping::Strict, '*' | '`' | '~' | '[') => true,
      (Escaping::Strict, '_') => before_is_boundary,
      (Escaping::Strict, _) => false,
    };
    if needs_escape {
      out.push('\\');
    }
    out.push(ch);
    rest = &rest[ch.len_utf8()..];
  }
  out
}

/// A paragraph line that starts like a heading, quote, list item or fence keeps that as text.
fn escape_line_start(line: &str) -> String {
  let starts_block = !matches!(classify(line), Line::Text(_)) || line.trim_start().starts_with("```");
  if !starts_block {
    return line.to_owned();
  }
  let digits = line.bytes().take_while(u8::is_ascii_digit).count();
  if digits > 0 {
    // `1. x` → `1\. x`
    format!("{}\\{}", &line[..digits], &line[digits..])
  } else {
    let indent = line.len() - line.trim_start().len();
    format!("{}\\{}", &line[..indent], &line[indent..])
  }
}

/// The text of inline content without its formatting (mentions and links as written).
pub fn plain_text(inlines: &[Inline]) -> String {
  let mut out = String::new();
  for inline in inlines {
    match inline {
      Inline::Text(text) | Inline::Code(text) | Inline::Link(text) => out.push_str(text),
      Inline::LabeledLink { label, .. } => out.push_str(label),
      Inline::Mention(name) => {
        out.push('@');
        out.push_str(name);
      },
      Inline::Bold(inner) | Inline::Italic(inner) | Inline::Underline(inner) | Inline::Strike(inner) => {
        out.push_str(&plain_text(inner));
      },
    }
  }
  out
}

/// Formatting of a piece of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
  Underline,
  Bold,
  Strike,
  Italic,
  Code,
}

/// A set of [`Mark`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Marks(u8);

/// What a reader sees of a line, piece by piece: each character with its formatting, a labelled
/// link whole. Bare links and mentions are their characters: whether text reads as one depends on
/// what is written before it, not on formatting. White space has no formatting here, since an
/// emphasis can't start or end with it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Piece {
  kind: PieceKind,
  marks: Marks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PieceKind {
  Char(char),
  LabeledLink { url: String, label: String },
}

/// Text, code, a link or a mention, with the emphasis around it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Leaf {
  inline: Inline,
  marks: Marks,
}

impl Mark {
  const fn bit(self) -> u8 {
    1 << self as u8
  }

  /// The markers that write it; italic has two.
  fn markers(self) -> &'static [&'static str] {
    match self {
      Self::Underline => &["__"],
      Self::Bold => &["**"],
      Self::Strike => &["~~"],
      Self::Italic => &["_", "*"],
      Self::Code => &[],
    }
  }
}

impl Marks {
  const fn with(self, mark: Mark) -> Self {
    Self(self.0 | mark.bit())
  }

  const fn contains(self, mark: Mark) -> bool {
    self.0 & mark.bit() != 0
  }

  const fn union(self, other: Self) -> Self {
    Self(self.0 | other.0)
  }

  const fn intersection(self, other: Self) -> Self {
    Self(self.0 & other.0)
  }

  const fn is_within(self, other: Self) -> bool {
    self.0 & !other.0 == 0
  }

  /// Every subset of `self`, the ones keeping the most (and the most visible) emphasis first.
  fn subsets(self) -> Vec<Self> {
    let weight = |subset: Self| -> u32 {
      KEPT_FIRST
        .iter()
        .enumerate()
        .filter(|(_, mark)| subset.contains(**mark))
        .map(|(rank, _)| 1 << (KEPT_FIRST.len() - rank))
        .sum()
    };
    let mut all: Vec<Self> = (0..=self.0)
      .map(Self)
      .filter(|subset| subset.is_within(self))
      .collect();
    all.sort_by_key(|subset| std::cmp::Reverse((subset.0.count_ones(), weight(*subset))));
    all
  }
}

/// What a reader sees of `inlines` (see [`Piece`]).
fn pieces(inlines: &[Inline]) -> Vec<Piece> {
  let mut out = Vec::new();
  for Leaf { inline, marks } in leaves(inlines) {
    match inline {
      Inline::Text(text) | Inline::Link(text) => push_chars(&mut out, &text, marks),
      Inline::Mention(name) => push_chars(&mut out, &format!("@{name}"), marks),
      Inline::Code(code) => push_chars(&mut out, &code, marks.with(Mark::Code)),
      Inline::LabeledLink { url, label } => out.push(Piece {
        kind: PieceKind::LabeledLink { url, label },
        marks,
      }),
      // Leaves hold no emphasis; theirs is in `marks`.
      Inline::Bold(_) | Inline::Italic(_) | Inline::Underline(_) | Inline::Strike(_) => {},
    }
  }
  out
}

fn push_chars(out: &mut Vec<Piece>, text: &str, marks: Marks) {
  out.extend(text.chars().map(|ch| Piece {
    kind: PieceKind::Char(ch),
    marks: if ch.is_whitespace() {
      Marks::default()
    } else {
      marks
    },
  }));
}

/// Whether `read` has the text and labelled links of `expected` and no formatting it doesn't have
/// (some may be missing: what the subset can't write at its spot).
fn is_faithful(read: &[Piece], expected: &[Piece]) -> bool {
  read.len() == expected.len()
    && read
      .iter()
      .zip(expected)
      .all(|(read, expected)| read.kind == expected.kind && read.marks.is_within(expected.marks))
}

/// The leaves of a line in order, adjacent text with the same emphasis merged.
fn leaves(inlines: &[Inline]) -> Vec<Leaf> {
  let mut out = Vec::new();
  collect_leaves(inlines, Marks::default(), &mut out);
  out
}

fn collect_leaves(inlines: &[Inline], marks: Marks, out: &mut Vec<Leaf>) {
  for inline in inlines {
    match inline {
      Inline::Underline(inner) => collect_leaves(inner, marks.with(Mark::Underline), out),
      Inline::Bold(inner) => collect_leaves(inner, marks.with(Mark::Bold), out),
      Inline::Strike(inner) => collect_leaves(inner, marks.with(Mark::Strike), out),
      Inline::Italic(inner) => collect_leaves(inner, marks.with(Mark::Italic), out),
      Inline::Text(text) => match out.last_mut() {
        Some(Leaf {
          inline: Inline::Text(previous),
          marks: previous_marks,
        }) if *previous_marks == marks => previous.push_str(text),
        _ => out.push(Leaf {
          inline: inline.clone(),
          marks,
        }),
      },
      leaf => out.push(Leaf {
        inline: leaf.clone(),
        marks,
      }),
    }
  }
}

/// The line as one emphasis per run of equally formatted content, every marker closed at the run's
/// end. Wordier than the nested form, but markers never meet where the parser would pair them
/// wrongly. Emphasis a run can't have at its spot (`__` right after a letter reads as part of the
/// word) is left out of that run only.
fn write_runs(inlines: &[Inline]) -> String {
  let mut out = String::new();
  let mut is_after_word = false;
  for (marks, run) in runs(inlines) {
    let start = run
      .iter()
      .position(|leaf| !is_blank_text(&leaf.inline))
      .unwrap_or(run.len());
    let end = run
      .iter()
      .rposition(|leaf| !is_blank_text(&leaf.inline))
      .map_or(start, |last| last + 1);
    // Spaces at a run's edges go outside its markers (`** x**` isn't emphasis).
    let leading = spaces(&run[..start]);
    let trailing = spaces(&run[end..]);
    out.push_str(&leading);
    if start < end {
      let body = run_body(&run[start..end]);
      let written = write_run(marks, &body, is_after_word && leading.is_empty());
      // After an emphasis the parser starts afresh; after plain text ending in a letter (or a
      // mention, which takes a following `_` into its name) `_` markers can't open.
      is_after_word = written == body && body.ends_with(|ch: char| ch.is_alphanumeric() || ch == '_');
      out.push_str(&written);
    }
    if !trailing.is_empty() {
      is_after_word = false;
    }
    out.push_str(&trailing);
  }
  out
}

/// The white space of blank leaves.
fn spaces(leaves: &[Leaf]) -> String {
  leaves
    .iter()
    .filter_map(|leaf| match &leaf.inline {
      Inline::Text(text) => Some(text.as_str()),
      _ => None,
    })
    .collect()
}

/// The leaves of a line in runs of the same emphasis. A space takes the emphasis both its neighbours
/// share, so a run doesn't end at a space inside a formatted phrase; code that can't be written as
/// code (empty, or holding a backtick) is text, and spaces at its edges move outside it.
fn runs(inlines: &[Inline]) -> Vec<(Marks, Vec<Leaf>)> {
  let mut split: Vec<Leaf> = Vec::new();
  for Leaf { inline, marks } in leaves(inlines) {
    match inline {
      Inline::Text(text) => split_spaces(&text, marks, &mut split),
      Inline::Code(code) if code.trim().is_empty() || code.contains('`') => {
        split_spaces(&code, marks, &mut split);
      },
      Inline::Code(code) => {
        split_spaces(&code[..code.len() - code.trim_start().len()], marks, &mut split);
        split.push(Leaf {
          inline: Inline::Code(code.trim().to_owned()),
          marks,
        });
        split_spaces(&code[code.trim_end().len()..], marks, &mut split);
      },
      other => split.push(Leaf { inline: other, marks }),
    }
  }
  let solid: Vec<Option<Marks>> = split
    .iter()
    .map(|leaf| (!is_blank_text(&leaf.inline)).then_some(leaf.marks))
    .collect();
  for (index, leaf) in split.iter_mut().enumerate() {
    if solid[index].is_none() {
      let before = solid[..index].iter().rev().find_map(|marks| *marks);
      let after = solid[index + 1..].iter().find_map(|marks| *marks);
      leaf.marks = before.unwrap_or_default().intersection(after.unwrap_or_default());
    }
  }
  let mut out: Vec<(Marks, Vec<Leaf>)> = Vec::new();
  for leaf in split {
    match out.last_mut() {
      Some((marks, run)) if *marks == leaf.marks => run.push(leaf),
      _ => out.push((leaf.marks, vec![leaf])),
    }
  }
  out
}

/// Text as alternating pieces of white space and the rest.
fn split_spaces(text: &str, marks: Marks, out: &mut Vec<Leaf>) {
  let mut rest = text;
  while let Some(first) = rest.chars().next() {
    let is_space = first.is_whitespace();
    let end = rest
      .find(|ch: char| ch.is_whitespace() != is_space)
      .unwrap_or(rest.len());
    out.push(Leaf {
      inline: Inline::Text(rest[..end].to_owned()),
      marks,
    });
    rest = &rest[end..];
  }
}

/// The content of a run, escaped strictly.
fn run_body(leaves: &[Leaf]) -> String {
  let mut out = String::new();
  let mut text = String::new();
  for leaf in leaves {
    match &leaf.inline {
      Inline::Text(more) => text.push_str(more),
      other => {
        push_escaped(&mut out, &std::mem::take(&mut text));
        write_inline(&mut out, other, Escaping::Strict, None);
      },
    }
  }
  push_escaped(&mut out, &text);
  out
}

/// Strictly escaped text; a backslash at its end is escaped too, since a marker may follow it.
fn push_escaped(out: &mut String, text: &str) {
  out.push_str(&escape_text(text, Escaping::Strict));
  if text.ends_with('\\') {
    out.push('\\');
  }
}

/// `body` with as much of `marks` as reads back where it stands (`is_after_word`: right after a
/// letter). The markers are tried in every order, italic as `_` and as `*`, each checked by parsing.
fn write_run(marks: Marks, body: &str, is_after_word: bool) -> String {
  let plain = pieces(&parse_inline(body));
  for kept in marks.subsets() {
    let expected: Vec<Piece> = plain
      .iter()
      .map(|piece| Piece {
        kind: piece.kind.clone(),
        marks: match piece.kind {
          PieceKind::Char(ch) if ch.is_whitespace() => piece.marks,
          _ => piece.marks.union(kept),
        },
      })
      .collect();
    let emphasis: Vec<Mark> = EMPHASIS.into_iter().filter(|mark| kept.contains(*mark)).collect();
    let mut orders = Vec::new();
    marker_orders(&emphasis, &mut Vec::new(), &mut orders);
    for markers in orders {
      // `_` and `__` only open at the start of a word.
      if is_after_word && markers.first().is_some_and(|marker| marker.starts_with('_')) {
        continue;
      }
      let closing: String = markers.iter().rev().copied().collect();
      let candidate = format!("{}{body}{closing}", markers.concat());
      if pieces(&parse_inline(&candidate)) == expected {
        return candidate;
      }
    }
  }
  body.to_owned()
}

/// Every order of the markers of `marks`, outermost first.
fn marker_orders(marks: &[Mark], prefix: &mut Vec<&'static str>, out: &mut Vec<Vec<&'static str>>) {
  if marks.is_empty() {
    out.push(prefix.clone());
    return;
  }
  for (index, mark) in marks.iter().enumerate() {
    let others: Vec<Mark> = marks
      .iter()
      .enumerate()
      .filter(|(other, _)| *other != index)
      .map(|(_, other)| *other)
      .collect();
    for marker in mark.markers() {
      prefix.push(marker);
      marker_orders(&others, prefix, out);
      prefix.pop();
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn long_messages_by_lines_or_length() {
    assert!(!is_long("short"));
    assert!(!is_long(&"line\n".repeat(14)));
    assert!(is_long(&"line\n".repeat(15)));
    assert!(is_long(&"x".repeat(1_401)));
    assert!(!is_long(&"ü".repeat(1_400)));
  }

  #[test]
  fn escaped_punctuation_is_literal() {
    assert_eq!(
      parse_inline("¯\\\\\\_(ツ)\\_/¯"),
      [Inline::Text("¯\\_(ツ)_/¯".into())]
    );
  }

  #[test]
  fn plain_text_stays_text() {
    assert_eq!(parse_inline("hello world"), [Inline::Text("hello world".into())]);
  }

  #[test]
  fn permalinks_are_links() {
    assert_eq!(
      parse_inline("see teamcraft:/c/1/m/2 now"),
      [
        Inline::Text("see ".into()),
        Inline::Link("teamcraft:/c/1/m/2".into()),
        Inline::Text(" now".into()),
      ]
    );
  }

  #[test]
  fn emphasis_and_code() {
    assert_eq!(
      parse_inline("a **b** _c_ `d` __e__ *f*"),
      [
        Inline::Text("a ".into()),
        Inline::Bold(vec![Inline::Text("b".into())]),
        Inline::Text(" ".into()),
        Inline::Italic(vec![Inline::Text("c".into())]),
        Inline::Text(" ".into()),
        Inline::Code("d".into()),
        Inline::Text(" ".into()),
        Inline::Underline(vec![Inline::Text("e".into())]),
        Inline::Text(" ".into()),
        Inline::Italic(vec![Inline::Text("f".into())]),
      ]
    );
  }

  #[test]
  fn snake_case_is_not_italic_or_underline() {
    assert_eq!(parse_inline("my_var_name"), [Inline::Text("my_var_name".into())]);
    assert_eq!(
      parse_inline("my__var__name"),
      [Inline::Text("my__var__name".into())]
    );
  }

  #[test]
  fn mentions_and_links() {
    assert_eq!(
      parse_inline("hi @sam, see https://example.com/a."),
      [
        Inline::Text("hi ".into()),
        Inline::Mention("sam".into()),
        Inline::Text(", see ".into()),
        Inline::Link("https://example.com/a".into()),
        Inline::Text(".".into()),
      ]
    );
  }

  #[test]
  fn labeled_links() {
    assert_eq!(
      parse_inline("read [the docs](https://example.com/d) now"),
      [
        Inline::Text("read ".into()),
        Inline::LabeledLink {
          url: "https://example.com/d".into(),
          label: "the docs".into()
        },
        Inline::Text(" now".into()),
      ]
    );
  }

  #[test]
  fn parentheses_in_links() {
    assert_eq!(
      parse_inline("see https://en.wikipedia.org/wiki/Rust_(programming_language)."),
      [
        Inline::Text("see ".into()),
        Inline::Link("https://en.wikipedia.org/wiki/Rust_(programming_language)".into()),
        Inline::Text(".".into()),
      ]
    );
    assert_eq!(
      parse_inline("(see https://example.com/a)"),
      [
        Inline::Text("(see ".into()),
        Inline::Link("https://example.com/a".into()),
        Inline::Text(")".into()),
      ]
    );
    assert_eq!(
      parse_inline("[Rust](https://en.wikipedia.org/wiki/Rust_%28programming_language%29)"),
      [Inline::LabeledLink {
        url: "https://en.wikipedia.org/wiki/Rust_(programming_language)".into(),
        label: "Rust".into()
      }]
    );
  }

  #[test]
  fn unsafe_schemes_are_plain_text() {
    assert_eq!(
      parse_inline("javascript:alert(1)"),
      [Inline::Text("javascript:alert(1)".into())]
    );
    assert_eq!(
      parse_inline("[x](javascript:alert(1))"),
      [Inline::Text("[x](javascript:alert(1))".into())]
    );
    assert_eq!(
      parse_inline("[x](data:text/html,hi)"),
      [Inline::Text("[x](data:text/html,hi)".into())]
    );
  }

  #[test]
  fn html_is_text() {
    assert_eq!(
      parse("<script>alert(1)</script>"),
      [Block::Paragraph(vec![vec![Inline::Text(
        "<script>alert(1)</script>".into()
      )]])]
    );
  }

  #[test]
  fn fenced_code_and_unterminated_fence() {
    let blocks = parse("before\n```rust\nlet x = 1;\n```\nafter");
    assert_eq!(blocks.len(), 3);
    assert_eq!(
      blocks[1],
      Block::Code {
        maybe_language: Some("rust".into()),
        code: "let x = 1;".into()
      }
    );
    assert!(matches!(parse("```\nopen").as_slice(), [Block::Code { .. }]));
  }

  #[test]
  fn unclosed_delimiters_stay_literal() {
    assert_eq!(parse_inline("2 * 3 ** 4"), [Inline::Text("2 * 3 ** 4".into())]);
  }

  #[test]
  fn block_kinds() {
    let blocks = parse("# Title\n> said\n>\n- a\n* b\n3. c\n4. d\nend\n####no");
    assert_eq!(
      blocks,
      [
        Block::Heading {
          level: 1,
          content: vec![Inline::Text("Title".into())]
        },
        Block::Quote(vec![vec![Inline::Text("said".into())], vec![]]),
        Block::List {
          kind: ListKind::Bulleted,
          items: vec![vec![Inline::Text("a".into())], vec![Inline::Text("b".into())]]
        },
        Block::List {
          kind: ListKind::Numbered { start: 3 },
          items: vec![vec![Inline::Text("c".into())], vec![Inline::Text("d".into())]]
        },
        Block::Paragraph(vec![
          vec![Inline::Text("end".into())],
          vec![Inline::Text("####no".into())]
        ]),
      ]
    );
  }

  #[test]
  fn near_misses_are_paragraphs() {
    for line in [
      "-1 degrees",
      "#hashtag",
      "1.5 litres",
      ">quote",
      "1234567890. big",
    ] {
      assert!(
        matches!(parse(line).as_slice(), [Block::Paragraph(_)]),
        "{line} should be text"
      );
    }
  }

  mod tables {
    use super::*;

    /// What a status bot posts: text before, a stray `, ` before the header's first pipe, a bottom
    /// border, text after.
    const BOT_STATUS: &str = "Status: 2026-11-09 11:35\n\
      , | Module | Start | End |Active|\n\
      |--------|-------|-----|------|\n\
      |  Module A  | 2026-11-09 11:15 |   -   | yes |\n\
      |  Module B  | 2026-11-09 01:22 | 2026-11-09 02:32 | yes |\n\
      |  Module C  | 2026-09-01 05:33 | 2026-09-01 05:33 | yes |\n\
      |--------|-------|-----|------|\n\
      \n\
      The importer is active";

    #[test]
    fn a_table_with_header_alignment_and_rows() {
      let blocks = parse(
        "before\n| Name | Status | Due |\n|:-----|:------:|----:|\n| Project A | **open** | `Friday` |\nafter",
      );
      assert_eq!(
        blocks,
        [
          Block::Paragraph(vec![vec![text("before")]]),
          Block::Table(Table {
            alignments: vec![Alignment::Left, Alignment::Center, Alignment::Right],
            header: vec![vec![text("Name")], vec![text("Status")], vec![text("Due")]],
            rows: vec![vec![
              vec![text("Project A")],
              vec![Inline::Bold(vec![text("open")])],
              vec![Inline::Code("Friday".into())],
            ]],
          }),
          Block::Paragraph(vec![vec![text("after")]]),
        ]
      );
    }

    #[test]
    fn outer_pipes_are_optional_and_alignment_defaults() {
      let table = only_table("a | b\n--- | ---\n1 | 2");
      assert_eq!(table.alignments, [Alignment::Default, Alignment::Default]);
      assert_eq!(table.rows, [vec![vec![text("1")], vec![text("2")]]]);
    }

    #[test]
    fn mentions_and_links_in_cells() {
      let table = only_table("| who | where |\n|---|---|\n| @sam | [docs](https://example.com/d) |");
      assert_eq!(table.rows[0][0], [Inline::Mention("sam".into())]);
      assert_eq!(
        table.rows[0][1],
        [Inline::LabeledLink {
          url: "https://example.com/d".into(),
          label: "docs".into()
        }]
      );
    }

    #[test]
    fn escaped_pipes_stay_in_the_cell() {
      let table = only_table("| a | b |\n|---|---|\n| x \\| y | `p\\|q` |");
      assert_eq!(table.rows[0][0], [text("x | y")]);
      assert_eq!(table.rows[0][1], [Inline::Code("p|q".into())]);
    }

    #[test]
    fn short_rows_are_filled_and_long_rows_end_the_table() {
      let blocks = parse("| a | b |\n|---|---|\n| 1 |\n| 2 | 3 | 4 |");
      let [Block::Table(table), Block::Paragraph(rest)] = blocks.as_slice() else {
        panic!("{blocks:?}");
      };
      assert_eq!(table.rows, [vec![vec![text("1")], vec![]]]);
      assert_eq!(rest, &[vec![text("| 2 | 3 | 4 |")]]);
    }

    #[test]
    fn a_line_without_a_pipe_ends_the_table() {
      let blocks = parse("| a |\n|---|\n| 1 |\nplain\n- item");
      assert!(matches!(
        blocks.as_slice(),
        [Block::Table(_), Block::Paragraph(_), Block::List { .. }]
      ));
    }

    #[test]
    fn near_misses_stay_text() {
      for source in [
        // No delimiter row.
        "| a | b |\n| 1 | 2 |",
        // Delimiter row with another number of cells.
        "| a | b |\n|---|",
        // Not a delimiter row.
        "| a | b |\n|---|-x-|",
        "| a | b |\n|:|---|",
        // No pipe in the header.
        "a\n|---|",
        // The header is a list item.
        "- a | b\n|---|---|",
        "a \\| b\n|---|",
        "",
      ] {
        assert!(
          !parse(source).iter().any(|block| matches!(block, Block::Table(_))),
          "{source:?} should be text"
        );
      }
    }

    #[test]
    fn oversized_tables_stay_text() {
      let limits = TableLimits {
        max_columns: 2,
        max_rows: 2,
      };
      let has_table = |source: &str| {
        parse_with(source, limits)
          .iter()
          .any(|block| matches!(block, Block::Table(_)))
      };
      assert!(has_table("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |"));
      assert!(!has_table("| a | b | c |\n|---|---|---|"));
      assert!(!has_table(
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |"
      ));
      let wide = format!("|{}\n|{}", " a |".repeat(21), "---|".repeat(21));
      assert!(!parse(&wide).iter().any(|block| matches!(block, Block::Table(_))));
    }

    #[test]
    fn tables_in_code_stay_code() {
      assert!(matches!(
        parse("```\n| a |\n|---|\n```").as_slice(),
        [Block::Code { .. }]
      ));
    }

    #[test]
    fn readable_tables_for_previews() {
      assert_eq!(
        readable_tables("hi\n| Name | Due |\n|---|---|\n| **A** | Friday |\n|  | x |\nbye"),
        "hi\nName · Due\nA · Friday\nx\nbye"
      );
      assert!(matches!(
        readable_tables("no | table"),
        std::borrow::Cow::Borrowed("no | table")
      ));
      assert_eq!(
        readable_tables("```\n| a |\n|---|\n```"),
        "```\n| a |\n|---|\n```"
      );
    }

    #[test]
    fn pasted_plain_text_keeps_tables_and_literal_lines() {
      let blocks = literal_with_tables("**not bold**\n| a | b |\n|---|---|\n| 1 | 2 |\n# no heading");
      let [
        Block::Paragraph(before),
        Block::Table(table),
        Block::Paragraph(after),
      ] = blocks.as_slice()
      else {
        panic!("{blocks:?}");
      };
      assert_eq!(before, &[vec![text("**not bold**")]]);
      assert_eq!(table.rows, [vec![vec![text("1")], vec![text("2")]]]);
      assert_eq!(after, &[vec![text("# no heading")]]);
    }

    mod round_trip {
      use super::*;

      #[test]
      fn canonical_tables_read_back_the_same() {
        for source in [
          "| a | b |\n| --- | --- |\n| 1 | 2 |",
          "| Name | Status | Due |\n| :--- | :---: | ---: |\n| Project A | **open** | `Friday` |",
          "| a |  |\n| --- | --- |\n|  | 2 |",
          "before\n| a | b |\n| --- | --- |\nafter",
        ] {
          assert_eq!(to_source(&parse(source)), source, "{source}");
        }
      }

      #[test]
      fn pipes_and_markup_in_cells() {
        let blocks = vec![Block::Table(Table {
          alignments: vec![Alignment::Center, Alignment::Default],
          header: vec![vec![text("a | b")], vec![Inline::Code("x|y".into())]],
          rows: vec![
            vec![
              vec![Inline::Bold(vec![text("bold | pipe")])],
              vec![text("C:\\"), text(" and \\|")],
            ],
            vec![vec![text("**literal**")], vec![]],
          ],
        })];
        let source = to_source(&blocks);
        let read = parse(&source);
        let [Block::Table(table)] = read.as_slice() else {
          panic!("{source:?} isn't one table");
        };
        let [Block::Table(expected)] = blocks.as_slice() else {
          unreachable!();
        };
        assert_eq!(table.alignments, expected.alignments);
        for (read, expected) in std::iter::once(&table.header)
          .chain(&table.rows)
          .zip(std::iter::once(&expected.header).chain(&expected.rows))
        {
          for (read, expected) in read.iter().zip(expected) {
            assert_eq!(pieces(read), pieces(expected), "via {source:?}");
          }
        }
      }

      #[test]
      fn ragged_rows_are_written_with_one_cell_per_column() {
        let blocks = vec![Block::Table(Table {
          alignments: vec![],
          header: vec![vec![text("a")], vec![text("b")]],
          rows: vec![
            vec![vec![text("1")]],
            vec![vec![text("2")], vec![text("3")], vec![text("4")]],
          ],
        })];
        assert_eq!(
          to_source(&blocks),
          "| a | b |\n| --- | --- |\n| 1 |  |\n| 2 | 3 |"
        );
      }

      #[test]
      fn paragraphs_that_look_like_tables_stay_paragraphs() {
        let blocks = vec![Block::Paragraph(vec![
          vec![text("a | b")],
          vec![text("--- | ---")],
          vec![text("1 | 2")],
        ])];
        assert_eq!(parse(&to_source(&blocks)), blocks);
      }

      #[test]
      fn a_paragraph_after_a_table_stays_a_paragraph() {
        let blocks = vec![
          Block::Table(Table {
            alignments: vec![Alignment::Default],
            header: vec![vec![text("a")]],
            rows: vec![],
          }),
          Block::Paragraph(vec![vec![text("x | y")], vec![text("z")]]),
        ];
        assert_eq!(parse(&to_source(&blocks)), blocks);
      }

      #[test]
      fn two_tables_in_a_row_stay_apart() {
        let table = Block::Table(Table {
          alignments: vec![Alignment::Default],
          header: vec![vec![text("a")]],
          rows: vec![vec![vec![text("1")]]],
        });
        let read = parse(&to_source(&[table.clone(), table.clone()]));
        assert_eq!(read.first(), Some(&table));
        assert_eq!(read.last(), Some(&table));
      }
    }

    #[test]
    fn bot_output_is_one_table_with_text_around_it() {
      let blocks = parse(BOT_STATUS);
      let [
        Block::Paragraph(before),
        Block::Table(table),
        Block::Paragraph(after),
      ] = blocks.as_slice()
      else {
        panic!("{blocks:?}");
      };
      assert_eq!(before, &[vec![text("Status: 2026-11-09 11:35")], vec![text(",")]]);
      assert_eq!(
        table.header,
        [
          vec![text("Module")],
          vec![text("Start")],
          vec![text("End")],
          vec![text("Active")]
        ]
      );
      assert_eq!(table.rows.len(), 3);
      assert_eq!(table.rows[2][0], [text("Module C")]);
      assert_eq!(after.last(), Some(&vec![text("The importer is active")]));
    }

    #[test]
    fn a_header_with_another_cell_count_is_no_table_at_all() {
      // Pipe-framed header with a cell too many: no column to drop, so the block stays text, and
      // its last row over the bottom border doesn't become a table of its own.
      let source = "| x | a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n|---|---|\nafter";
      assert!(!parse(source).iter().any(|block| matches!(block, Block::Table(_))));
      assert_eq!(readable_tables(source), source);
      assert!(
        !literal_with_tables(source)
          .iter()
          .any(|block| matches!(block, Block::Table(_)))
      );
    }

    #[test]
    fn a_stray_lead_is_dropped_only_before_a_framed_delimiter() {
      let table = |source: &str| {
        parse(source).into_iter().find_map(|block| match block {
          Block::Table(table) => Some(table),
          _ => None,
        })
      };
      assert_eq!(
        table("x | a | b |\n|---|---|\n| 1 | 2 |").map(|t| t.rows.len()),
        Some(1)
      );
      // Without the delimiter's leading pipe, or with a lead that is the second of two extra
      // cells, the counts don't match.
      assert_eq!(table("x | a | b |\n---|---\n| 1 | 2 |"), None);
      assert_eq!(table("x | y | a | b |\n|---|---|\n| 1 | 2 |"), None);
      // An empty lead leaves no text behind.
      assert!(matches!(
        parse(" | a | b |\n|---|---|").as_slice(),
        [Block::Table(_)]
      ));
    }

    #[test]
    fn a_last_row_without_a_newline_is_a_row() {
      for source in [
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |",
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n",
        "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n|---|---|",
      ] {
        assert_eq!(only_table(source).rows.len(), 2, "{source:?}");
      }
    }

    #[test]
    fn separators_between_rows_are_borders() {
      let table = only_table("| a | b |\n|---|---|\n| 1 | 2 |\n|:-|-:|\n| 3 | 4 |");
      assert_eq!(
        table.rows,
        [
          vec![vec![text("1")], vec![text("2")]],
          vec![vec![text("3")], vec![text("4")]]
        ]
      );
    }

    #[test]
    fn wrapped_rows_never_split_into_a_second_table() {
      // A long row broken onto the next line: the pieces stay rows of the one table.
      let blocks = parse("| a | b |\n|---|---|\n| 1 | a long\ncell |\n| 2 | 3 |\n|---|---|");
      let [Block::Table(table)] = blocks.as_slice() else {
        panic!("{blocks:?}");
      };
      assert_eq!(table.rows.len(), 3);
      // Broken without a pipe on the next line, the table ends there and the rest stays text.
      let blocks = parse("| a | b |\n|---|---|\n| 1 | a long\nwrapped text | x | y\n| 2 | 3 |\n|---|---|");
      assert_eq!(
        blocks
          .iter()
          .filter(|block| matches!(block, Block::Table(_)))
          .count(),
        1,
        "{blocks:?}"
      );
    }

    #[test]
    fn previews_and_pastes_read_bot_output_like_messages() {
      assert_eq!(
        readable_tables(BOT_STATUS),
        "Status: 2026-11-09 11:35\n,\nModule · Start · End · Active\nModule A · 2026-11-09 11:15 · - · yes\n\
         Module B · 2026-11-09 01:22 · 2026-11-09 02:32 · yes\nModule C · 2026-09-01 05:33 · 2026-09-01 05:33 · yes\n\
         \nThe importer is active"
      );
      let blocks = literal_with_tables(BOT_STATUS);
      assert!(matches!(
        blocks.as_slice(),
        [Block::Paragraph(_), Block::Table(_), Block::Paragraph(_)]
      ));
    }

    #[test]
    fn rows_and_lines_that_look_like_borders_read_back() {
      let blocks = vec![
        Block::Paragraph(vec![vec![text("x | y")]]),
        Block::Table(Table {
          alignments: vec![Alignment::Default, Alignment::Default],
          header: vec![vec![text("a")], vec![text("b")]],
          rows: vec![
            vec![vec![text("---")], vec![text(":-:")]],
            vec![vec![text("1")], vec![text("2")]],
          ],
        }),
      ];
      assert_eq!(parse(&to_source(&blocks)), blocks);
    }

    fn only_table(source: &str) -> Table {
      match parse(source).as_slice() {
        [Block::Table(table)] => table.clone(),
        other => panic!("one table expected: {other:?}"),
      }
    }

    fn text(content: &str) -> Inline {
      Inline::Text(content.into())
    }
  }

  mod round_trip {
    use super::*;

    #[test]
    fn sources_in_canonical_form_round_trip() {
      for source in [
        "hello world",
        "a **bold** and _italic_ and __under__ and ~~gone~~",
        "**bold _and italic_**",
        "un*believ*able and *__both__*",
        "`code` and [label](https://example.com/x) and https://example.com",
        "@sam see teamcraft:/c/1/m/2",
        "# One\n## Two\n### Three",
        "> quoted\n> lines",
        "- one\n- two\n3. three\n4. four",
        "```rust\nfn main() {}\n```",
        "line one\n\nline three",
        "snake_case_name and C:\\path",
      ] {
        assert_eq!(to_source(&parse(source)), source, "{source}");
      }
    }

    #[test]
    fn literal_markup_characters_are_escaped() {
      let blocks = vec![Block::Paragraph(vec![vec![Inline::Text(
        "**not bold** _nor this_ `nor` ~~that~~ [x] *y*".into(),
      )]])];
      assert_round_trip(&blocks);
    }

    #[test]
    fn paragraph_lines_that_look_like_blocks_stay_paragraphs() {
      let blocks = vec![Block::Paragraph(vec![
        vec![Inline::Text("- not a list".into())],
        vec![Inline::Text("1. nor this".into())],
        vec![Inline::Text("# nor a heading".into())],
        vec![Inline::Text("> nor a quote".into())],
        vec![Inline::Text("```".into())],
      ])];
      assert_round_trip(&blocks);
    }

    #[test]
    fn spaces_at_emphasis_edges_move_outside() {
      let blocks = vec![Block::Paragraph(vec![vec![
        Inline::Text("a".into()),
        Inline::Bold(vec![Inline::Text(" b ".into())]),
        Inline::Text("c".into()),
      ]])];
      let source = to_source(&blocks);
      assert_eq!(source, "a **b** c");
    }

    #[test]
    fn italic_inside_a_word() {
      let blocks = vec![Block::Paragraph(vec![vec![
        Inline::Text("un".into()),
        Inline::Italic(vec![Inline::Text("believ".into())]),
        Inline::Text("able".into()),
      ]])];
      assert_round_trip(&blocks);
    }

    #[test]
    fn nested_emphasis_in_the_editor_order() {
      // The editor nests underline, bold, strike, italic from the outside in.
      let blocks = vec![Block::Paragraph(vec![vec![Inline::Underline(vec![
        Inline::Bold(vec![Inline::Strike(vec![Inline::Italic(vec![Inline::Text(
          "all".into(),
        )])])]),
      ])]])];
      assert_round_trip(&blocks);
    }

    #[test]
    fn code_with_a_backtick_falls_back_to_text() {
      let blocks = vec![Block::Paragraph(vec![vec![Inline::Code("a`b".into())]])];
      assert_eq!(
        parse(&to_source(&blocks)),
        [Block::Paragraph(vec![vec![Inline::Text("a`b".into())]])]
      );
    }

    #[test]
    fn labeled_links_with_parentheses() {
      let blocks = vec![Block::Paragraph(vec![vec![
        Inline::LabeledLink {
          url: "https://en.wikipedia.org/wiki/Rust_(programming_language)".into(),
          label: "Rust".into(),
        },
        Inline::Text(" and ".into()),
        Inline::Link("https://en.wikipedia.org/wiki/C_(language)".into()),
      ]])];
      assert_round_trip(&blocks);
    }

    #[test]
    fn labels_with_brackets() {
      let blocks = vec![Block::Paragraph(vec![vec![Inline::LabeledLink {
        url: "https://example.com".into(),
        label: "see [1]".into(),
      }]])];
      assert_round_trip(&blocks);
    }

    mod mixed_emphasis {
      //! Issue #791: a line whose formatting the nested form couldn't write lost all of it.
      use super::*;

      #[test]
      fn italic_in_underline_keeps_the_rest_of_the_line() {
        // `___word___` reads as text, which turned the whole line into plain text.
        let blocks = paragraph(vec![
          Inline::Underline(vec![Inline::Italic(vec![text("underlined")])]),
          text(" and "),
          Inline::Bold(vec![text("bold")]),
        ]);
        assert_eq!(to_source(&blocks), "__*underlined*__ and **bold**");
        assert_round_trip(&blocks);
      }

      #[test]
      fn italic_end_of_a_bold_word_is_written_run_by_run() {
        // `**bold*face***` pairs the closing markers wrongly.
        let blocks = paragraph(vec![
          Inline::Bold(vec![text("bold"), Inline::Italic(vec![text("face")])]),
          text(" here"),
        ]);
        assert_eq!(to_source(&blocks), "**bold****_face_** here");
        assert_formatting_kept(&blocks);
      }

      #[test]
      fn bold_end_of_an_italic_word_is_written_run_by_run() {
        let blocks = paragraph(vec![
          text("x"),
          Inline::Italic(vec![text("ab "), Inline::Bold(vec![text("cd")])]),
        ]);
        assert_formatting_kept(&blocks);
      }

      #[test]
      fn underline_inside_a_word_is_left_out_but_nothing_else() {
        // `file__name__` can't be underline: `_` only opens at the start of a word.
        let blocks = paragraph(vec![
          text("file"),
          Inline::Underline(vec![text("name")]),
          text(" in "),
          Inline::Bold(vec![text("bold")]),
          text(" and "),
          Inline::Italic(vec![text("italic")]),
        ]);
        assert_eq!(to_source(&blocks), "filename in **bold** and _italic_");
      }

      #[test]
      fn underline_inside_a_word_opens_behind_another_emphasis() {
        // `**` may open inside a word, and `__` right after it starts afresh.
        let blocks = paragraph(vec![
          text("file"),
          Inline::Underline(vec![Inline::Bold(vec![text("name")])]),
        ]);
        assert_eq!(to_source(&blocks), "file**__name__**");
        assert_formatting_kept(&blocks);
      }

      #[test]
      fn a_backslash_before_formatting_stays_text() {
        let blocks = paragraph(vec![text("C:\\"), Inline::Bold(vec![text("dir")])]);
        assert_formatting_kept(&blocks);
      }

      #[test]
      fn code_with_spaces_at_its_edges_stays_code() {
        let blocks = paragraph(vec![
          text("run"),
          Inline::Code(" make ".into()),
          Inline::Bold(vec![text("now")]),
        ]);
        assert_eq!(
          parse(&to_source(&blocks)),
          paragraph(vec![
            text("run "),
            Inline::Code("make".into()),
            text(" "),
            Inline::Bold(vec![text("now")]),
          ])
        );
      }

      #[test]
      fn headings_quotes_and_list_items_are_written_the_same_way() {
        let line = vec![
          Inline::Underline(vec![Inline::Italic(vec![text("both")])]),
          text(" "),
          Inline::Bold(vec![text("bold"), Inline::Italic(vec![text("face")])]),
        ];
        for blocks in [
          vec![Block::Heading {
            level: 2,
            content: line.clone(),
          }],
          vec![Block::Quote(vec![line.clone()])],
          vec![Block::List {
            kind: ListKind::Bulleted,
            items: vec![line.clone()],
          }],
        ] {
          let read = parse(&to_source(&blocks));
          assert_eq!(read.len(), 1, "{read:?}");
          assert_eq!(pieces(block_line(&read[0])), pieces(&line), "{read:?}");
        }
      }

      /// Every pair of formatted runs after nothing, a word or a space, with text at the edges that
      /// could pair with a marker, as the editor nests them.
      #[test]
      fn every_combination_reads_back() {
        // Every subset of underline, bold, strike and italic.
        let all_marks: Vec<Marks> = (0..16).map(Marks).collect();
        for before in ["", "x", "x "] {
          for first in &all_marks {
            for second in &all_marks {
              for first_text in ["ab", "c d", " e", "f ", "_g", "h*", "i\\", "@sam", "@sam,"] {
                for second_text in ["yz", " w", "~v"] {
                  let mut runs = vec![(before, Marks::default())];
                  runs.push((first_text, *first));
                  runs.push((second_text, *second));
                  let inlines = nested(&runs);
                  let source = line_source(&inlines);
                  let read = pieces(&parse_inline(&source));
                  let expected = pieces(&inlines);
                  assert!(is_faithful(&read, &expected), "{inlines:?} via {source:?}");
                  let lost = read.iter().zip(&expected).fold(0, |lost, (read, expected)| {
                    lost | (expected.marks.0 & !read.marks.0)
                  });
                  // Only underline can't always be written: not right after a letter.
                  assert_eq!(lost & !Mark::Underline.bit(), 0, "{inlines:?} via {source:?}");
                  if !first.contains(Mark::Underline) && !second.contains(Mark::Underline) {
                    assert_eq!(read, expected, "{inlines:?} via {source:?}");
                  }
                }
              }
            }
          }
        }
      }

      /// Runs of text with their emphasis as the editor nests them (`editor_doc::inlines`).
      fn nested(runs: &[(&str, Marks)]) -> Vec<Inline> {
        let mut out: Vec<Inline> = Vec::new();
        let mut at = 0;
        while at < runs.len() {
          let marks = runs[at].1;
          let Some(mark) = EMPHASIS.into_iter().find(|mark| marks.contains(*mark)) else {
            match out.last_mut() {
              Some(Inline::Text(previous)) => previous.push_str(runs[at].0),
              _ => out.push(text(runs[at].0)),
            }
            at += 1;
            continue;
          };
          let end = at + runs[at..].iter().take_while(|run| run.1.contains(mark)).count();
          let inner: Vec<(&str, Marks)> = runs[at..end]
            .iter()
            .map(|(content, marks)| (*content, Marks(marks.0 & !mark.bit())))
            .collect();
          let inner = nested(&inner);
          out.push(match mark {
            Mark::Underline => Inline::Underline(inner),
            Mark::Bold => Inline::Bold(inner),
            Mark::Strike => Inline::Strike(inner),
            Mark::Italic | Mark::Code => Inline::Italic(inner),
          });
          at = end;
        }
        out
      }

      fn block_line(block: &Block) -> &[Inline] {
        match block {
          Block::Heading { content, .. } => content,
          Block::Quote(lines) | Block::Paragraph(lines) | Block::List { items: lines, .. } => &lines[0],
          Block::Code { .. } | Block::Table(_) => &[],
        }
      }
    }

    fn assert_round_trip(blocks: &[Block]) {
      let source = to_source(blocks);
      assert_eq!(parse(&source), blocks, "via {source:?}");
    }

    /// The same text with the same formatting on every character, whatever the nesting.
    fn assert_formatting_kept(blocks: &[Block]) {
      let source = to_source(blocks);
      let [Block::Paragraph(lines)] = blocks else {
        panic!("one paragraph expected: {blocks:?}");
      };
      let parsed = parse(&source);
      let [Block::Paragraph(read)] = parsed.as_slice() else {
        panic!("{source:?} isn't one paragraph");
      };
      assert_eq!(read.len(), lines.len(), "via {source:?}");
      for (read, line) in read.iter().zip(lines) {
        assert_eq!(pieces(read), pieces(line), "via {source:?}");
      }
    }

    fn paragraph(line: Vec<Inline>) -> Vec<Block> {
      vec![Block::Paragraph(vec![line])]
    }

    fn text(content: &str) -> Inline {
      Inline::Text(content.into())
    }
  }
}
