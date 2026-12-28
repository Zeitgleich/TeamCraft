//! The picker under the composer's input: people and user groups after `@`, channels after `#`,
//! emoji after `:` and commands after a leading `/`.

use leptos::html;
use leptos::prelude::*;

use teamcraft_client_api::custom_emoji::CustomEmojiSet;
use teamcraft_client_api::model::{MentionableGroup, MentionableGroupKind};

use crate::components::avatar::{Avatar, AvatarSize};
use crate::components::composer_commands;
use crate::components::composer_editor;
use crate::custom_emoji::CustomEmojiGlyph;
use crate::emoji_catalog::{self, SkinTone};
use crate::emoji_support;
use crate::i18n::{I18n, use_i18n};
use crate::markdown;
use crate::mention::{self, TriggerKind};
use crate::model::{Conversation, ConversationId, ConversationKind, User};
use crate::slash;
use crate::state::AppState;
use crate::view_part::view_part;

const MAX_SUGGESTIONS: usize = 8;

/// The picker's entries for the word at the caret, and the selected one.
#[derive(Clone, Copy)]
pub(super) struct Suggestions {
  state: AppState,
  i18n: I18n,
  conversation: ConversationId,
  editor: NodeRef<html::Div>,
  list: RwSignal<Vec<Suggestion>>,
  selected: RwSignal<usize>,
  indexed: Memo<Vec<(usize, Suggestion)>>,
  list_id: StoredValue<String>,
}

/// One line in the picker under the input.
#[derive(Clone, Debug, PartialEq)]
struct Suggestion {
  /// What replaces the typed word: after the `@` or `/`, or the whole `:word` for an emoji.
  insert: String,
  label: String,
  detail: String,
  person: Option<User>,
  /// A workspace emoji (issue #207): its picture leads the line.
  maybe_custom: Option<teamcraft_proto::CustomEmojiRef>,
  /// The typed word already is this suggestion (`/shrug`): Enter sends instead of completing.
  is_exact: bool,
}

impl Suggestions {
  pub(super) fn new(
    state: AppState,
    i18n: I18n,
    conversation: ConversationId,
    editor: NodeRef<html::Div>,
    editor_id: &str,
  ) -> Self {
    let list = RwSignal::new(Vec::<Suggestion>::new());
    Self {
      state,
      i18n,
      conversation,
      editor,
      list,
      selected: RwSignal::new(0_usize),
      indexed: Memo::new(move |_| {
        list
          .get()
          .into_iter()
          .enumerate()
          .collect::<Vec<(usize, Suggestion)>>()
      }),
      list_id: StoredValue::new(format!("{editor_id}-suggestions")),
    }
  }

  /// The picker under the input: people and user groups after `@`, commands after a leading `/`. It
  /// looks at the text node at the caret only.
  pub(super) fn refresh(self) {
    let Some(element) = self.editor.get_untracked() else {
      return;
    };
    let Some(caret) = composer_editor::caret_text(&element) else {
      self.list.set(Vec::new());
      return;
    };
    // A command only at the very start of the message.
    let found = mention::trigger(&caret.before, caret.before.encode_utf16().count()).filter(|found| {
      found.kind != TriggerKind::Command
        || (caret.window_start == 0 && composer_editor::is_first_text(&element, &caret.node))
    });
    let Some(found) = found else {
      self.list.set(Vec::new());
      return;
    };
    let list = match found.kind {
      TriggerKind::Command => slash::matching_commands(
        &found.query,
        composer_commands::context(self.state, self.conversation),
      )
      .into_iter()
      .map(|(name, usage)| Suggestion {
        insert: name.to_owned(),
        label: format!("/{name} {usage}").trim_end().to_owned(),
        detail: String::new(),
        person: None,
        maybe_custom: None,
        is_exact: name == found.query.to_lowercase(),
      })
      .collect(),
      TriggerKind::Mention => {
        let people = self.state.read(|backend| backend.users());
        let groups = self
          .state
          .read(|backend| backend.mentionable_groups(self.conversation));
        let labels = BuiltInLabels {
          channel: self.i18n.t("mention-channel"),
          admins: self.i18n.t("mention-admins"),
        };
        mention_suggestions(&found.query, people, &groups, &labels)
      },
      TriggerKind::Channel => {
        let channels = self.state.read(|backend| {
          backend
            .spaces()
            .into_iter()
            .flat_map(|space| backend.space_conversations(space.id))
            .collect::<Vec<_>>()
        });
        channel_suggestions(&found.query, &channels)
      },
      TriggerKind::Emoji => {
        crate::custom_emoji::want_set(self.state);
        let set = self.state.read(|backend| backend.custom_emoji());
        let mut list = custom_emoji_suggestions(&found.query, &set);
        list.extend(emoji_suggestions(
          &found.query,
          self.state.settings.emoji_skin_tone.get_untracked(),
          &self.state.settings.recent_emoji.get_untracked(),
        ));
        list.truncate(MAX_SUGGESTIONS);
        list
      },
    };
    // The caret moving inside the same query (arrow keys, a click) keeps the selection (#690); a
    // new list starts at its first entry.
    if !self.list.with_untracked(|shown| is_same_list(shown, &list)) {
      self.selected.set(0);
    }
    self.list.set(list);
  }

  pub(super) fn close(self) {
    self.list.set(Vec::new());
  }

  /// Puts the entry in place of the typed word. `after_edit` runs after each change of the text.
  pub(super) fn accept(self, index: usize, after_edit: impl Fn()) {
    let Some(chosen) = self.list.with_untracked(|list| list.get(index).cloned()) else {
      return;
    };
    let Some(element) = self.editor.get_untracked() else {
      return;
    };
    drop(element.focus());
    if let Some(caret) = composer_editor::caret_text(&element)
      && let Some(found) = mention::trigger(&caret.before, caret.before.encode_utf16().count())
    {
      if found.kind == TriggerKind::Channel {
        let start = caret.window_start + found.start;
        composer_editor::replace_in_text_with_link(
          &caret.node,
          start,
          caret.offset,
          &chosen.insert,
          &chosen.label,
        );
        composer_editor::insert_text(" ");
        after_edit();
        self.list.set(Vec::new());
        return;
      }
      let replacement = match found.kind {
        TriggerKind::Mention => format!("@{} ", chosen.insert),
        TriggerKind::Command => format!("/{} ", chosen.insert),
        TriggerKind::Channel => return,
        TriggerKind::Emoji => {
          self.state.settings.remember_emoji(&chosen.insert);
          format!("{} ", chosen.insert)
        },
      };
      let start = caret.window_start + found.start;
      composer_editor::replace_in_text(&caret.node, start, caret.offset, &replacement);
      after_edit();
    }
    self.list.set(Vec::new());
  }

  /// Arrow keys, Enter, Tab and Escape while the list is open. Returns whether the key was the
  /// list's.
  pub(super) fn handle_key(self, ev: &web_sys::KeyboardEvent, key: &str, after_edit: impl Fn()) -> bool {
    let listed = self.list.with_untracked(Vec::len);
    if listed > 0 {
      match key {
        "ArrowDown" => {
          ev.prevent_default();
          self.selected.update(|at| *at = (*at + 1) % listed);
          return true;
        },
        "ArrowUp" => {
          ev.prevent_default();
          self.selected.update(|at| *at = (*at + listed - 1) % listed);
          return true;
        },
        "Enter" | "Tab" => {
          let is_exact = self.list.with_untracked(|list| {
            list
              .get(self.selected.get_untracked())
              .is_some_and(|item| item.is_exact)
          });
          // A fully typed command is sent, not completed.
          if !(is_exact && key == "Enter") {
            ev.prevent_default();
            self.accept(self.selected.get_untracked(), after_edit);
            return true;
          }
        },
        "Escape" => {
          ev.prevent_default();
          self.list.set(Vec::new());
          return true;
        },
        _ => {},
      }
    }
    false
  }

  /// Whether the open list is that of the commands.
  pub(super) fn is_command_list_open(self) -> bool {
    self
      .list
      .with(|list| list.first().is_some_and(|item| item.label.starts_with('/')))
  }

  /// The list's ID, only while the list is there.
  pub(super) fn maybe_list_id(self) -> Option<String> {
    (!self.list.with(Vec::is_empty)).then(|| self.list_id.get_value())
  }

  /// The selected option's ID for `aria-activedescendant`, only while the list is there.
  pub(super) fn maybe_option_id(self) -> Option<String> {
    (!self.list.with(Vec::is_empty)).then(|| self.option_id(self.selected.get()))
  }

  fn option_id(self, index: usize) -> String {
    format!("{}-{index}", self.list_id.get_value())
  }
}

#[component]
pub(super) fn SuggestionList(suggestions: Suggestions, on_accept: Callback<usize>) -> impl IntoView {
  let i18n = use_i18n();
  view_part(move || {
    view! {
      // Said once when the list opens or its length changes, not on every arrow key.
      <div class="visually-hidden" role="status">
        {move || match suggestions.list.with(Vec::len) {
          0 => String::new(),
          count => i18n.t_count("composer-suggestion-count", count),
        }}
      </div>
      <Show when=move || !suggestions.list.with(Vec::is_empty) fallback=|| ()>
        <ul class="suggestions" role="listbox" id=suggestions.list_id.get_value() aria-label=move || i18n.t("composer-suggestions")>
          <For each=move || suggestions.indexed.get() key=|(index, item)| (*index, item.label.clone()) let:entry>
            {
              let (index, item) = entry;
              view! {
                // #217: the editor keeps the focus and points at the current option
                // (`aria-activedescendant`); an option holds no button of its own.
                <li
                  role="option"
                  id=suggestions.option_id(index)
                  aria-selected=move || (suggestions.selected.get() == index).to_string()
                  on:mousedown=move |ev| { ev.prevent_default(); on_accept.run(index); }
                >
                  <div
                    class="suggestion"
                    class:current=move || suggestions.selected.get() == index
                  >
                    {item.person.clone().map(|user| view! { <Avatar user=user size=AvatarSize::Small /> })}
                    {item.maybe_custom.clone().map(|reference| view! { <span class="suggestion-emoji" aria-hidden="true"><CustomEmojiGlyph reference=reference /></span> })}
                    <span translate="no">{item.label.clone()}</span>
                    <span class="suggestion-detail" translate="no">{item.detail.clone()}</span>
                  </div>
                </li>
              }
            }
          </For>
        </ul>
      </Show>
    }
  })
}

/// Whether `list` shows the same entries as `shown`, so the selected one stays selected.
fn is_same_list(shown: &[Suggestion], list: &[Suggestion]) -> bool {
  shown.len() == list.len() && shown.iter().zip(list).all(|(a, b)| a.label == b.label)
}

/// The workspace's emoji whose shortcode contains what was typed after `:` (issue #207), prefix
/// matches first; they come before the built-in ones. Picking one types its `:shortcode:`.
fn custom_emoji_suggestions(query: &str, set: &CustomEmojiSet) -> Vec<Suggestion> {
  set
    .search(query)
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|emoji| Suggestion {
      insert: emoji.text(),
      label: emoji.text(),
      detail: String::new(),
      person: None,
      maybe_custom: Some(emoji.reference()),
      is_exact: false,
    })
    .collect()
}

/// Emoji whose shortcode or name starts with what was typed after `:`, in the user's skin tone;
/// only those the device's font draws. The ones used recently (`recent`, newest first, as the
/// pickers keep them) come first, then the catalog's order (#2063).
fn emoji_suggestions(query: &str, tone: SkinTone, recent: &[String]) -> Vec<Suggestion> {
  let maybe_newest = emoji_support::newest_drawable();
  let mut drawn: Vec<(&emoji_catalog::CatalogEmoji, &'static str)> = emoji_catalog::search(query)
    .into_iter()
    .filter(|entry| emoji_support::can_draw(entry, maybe_newest))
    .map(|entry| {
      let emoji = if emoji_support::can_draw_skin_tones(entry, maybe_newest) {
        entry.with_skin_tone(tone)
      } else {
        entry.emoji
      };
      (entry, emoji)
    })
    .collect();
  // Stable: what was not used recently keeps the catalog's relevance order.
  drawn.sort_by_key(|(entry, emoji)| {
    recent
      .iter()
      .position(|used| used == emoji || used == entry.emoji)
      .unwrap_or(usize::MAX)
  });
  drawn
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|(entry, emoji)| Suggestion {
      insert: emoji.to_owned(),
      label: entry
        .shortcode()
        .map_or_else(|| emoji.to_owned(), |code| format!("{emoji} :{code}:")),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    })
    .collect()
}

/// What the picker shows for the built-in mentions, translated.
struct BuiltInLabels {
  channel: String,
  admins: String,
}

/// People and groups whose name starts with, or contains, what was typed after `@`.
fn mention_suggestions(
  query: &str,
  people: Vec<User>,
  groups: &[MentionableGroup],
  labels: &BuiltInLabels,
) -> Vec<Suggestion> {
  let mut ranked: Vec<(u8, Suggestion)> = Vec::new();
  if "channel".starts_with(&query.to_lowercase()) {
    ranked.push((
      0,
      Suggestion {
        insert: "channel".to_owned(),
        label: "@channel".to_owned(),
        detail: labels.channel.clone(),
        person: None,
        maybe_custom: None,
        is_exact: false,
      },
    ));
  }
  for (score, user) in mention::matching_people(query, people) {
    ranked.push((
      score,
      Suggestion {
        insert: user.username.clone(),
        label: user.display_name.clone(),
        detail: match &user.maybe_organization {
          Some(organization) => format!("@{} · {organization}", user.username),
          None => format!("@{}", user.username),
        },
        person: Some(user),
        maybe_custom: None,
        is_exact: false,
      },
    ));
  }
  for group in groups {
    let name = match group.kind {
      MentionableGroupKind::Custom => &group.name,
      MentionableGroupKind::Admins => &labels.admins,
    };
    if let Some(score) = mention::name_rank(query, &[&group.handle, name]) {
      ranked.push((
        score,
        Suggestion {
          insert: group.handle.clone(),
          label: name.clone(),
          detail: format!("@{}", group.handle),
          person: None,
          maybe_custom: None,
          is_exact: false,
        },
      ));
    }
  }
  ranked.sort_by_key(|(score, suggestion)| (*score, suggestion.label.to_lowercase()));
  ranked
    .into_iter()
    .map(|(_, suggestion)| suggestion)
    .take(MAX_SUGGESTIONS)
    .collect()
}

/// Channels the user can see whose name starts with, or else contains, what was typed after `#`.
/// Picking one inserts a link to it ([`teamcraft_client_api::markdown::PERMALINK_PREFIX`]).
fn channel_suggestions(query: &str, channels: &[Conversation]) -> Vec<Suggestion> {
  let needle = query.to_lowercase();
  let mut ranked: Vec<(u8, &Conversation)> = channels
    .iter()
    .filter(|channel| {
      matches!(channel.kind, ConversationKind::Public | ConversationKind::Private) && !channel.is_archived
    })
    .filter_map(|channel| {
      let name = channel.name.to_lowercase();
      if name.starts_with(&needle) {
        Some((0, channel))
      } else {
        name.contains(&needle).then_some((1, channel))
      }
    })
    .collect();
  ranked.sort_by_key(|(score, channel)| (*score, channel.name.to_lowercase()));
  ranked
    .into_iter()
    .take(MAX_SUGGESTIONS)
    .map(|(_, channel)| Suggestion {
      insert: format!("{}{}", markdown::PERMALINK_PREFIX, channel.id),
      label: format!("#{}", channel.name),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    })
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn emoji_suggestions_insert_the_emoji_in_the_skin_tone() {
    let found = emoji_suggestions("poo", SkinTone::Default, &[]);
    assert_eq!(found.first().map(|item| item.insert.as_str()), Some("💩"));
    assert_eq!(found.first().map(|item| item.label.as_str()), Some("💩 :hankey:"));
    assert!(found.len() <= MAX_SUGGESTIONS);
    let waves = emoji_suggestions("wave", SkinTone::Medium, &[]);
    assert_eq!(waves.first().map(|item| item.insert.as_str()), Some("👋🏽"));
    assert!(emoji_suggestions("nothing_like_this", SkinTone::Default, &[]).is_empty());
  }

  #[test]
  fn recently_used_emoji_come_first_newest_first_and_the_rest_keep_their_order() {
    let plain = emoji_suggestions("smile", SkinTone::Default, &[]);
    assert!(plain.len() >= 3, "the catalog has several smile emoji");
    let last = plain.last().map(|item| item.insert.clone()).unwrap_or_default();
    let middle = plain[1].insert.clone();
    let recent = vec![last.clone(), middle.clone()];
    let ranked = emoji_suggestions("smile", SkinTone::Default, &recent);
    let inserts: Vec<&str> = ranked.iter().map(|item| item.insert.as_str()).collect();
    assert_eq!(&inserts[..2], [last.as_str(), middle.as_str()]);
    // Everything else stays in the catalog's order.
    let rest: Vec<&str> = inserts[2..].to_vec();
    let expected: Vec<&str> = plain
      .iter()
      .map(|item| item.insert.as_str())
      .filter(|insert| *insert != last && *insert != middle)
      .collect();
    assert_eq!(rest, expected[..rest.len()]);
  }

  #[test]
  fn the_selection_stays_while_the_list_is_unchanged() {
    let shown = vec![suggestion("/shrug [text]"), suggestion("/shortcuts")];
    assert!(
      is_same_list(&shown, &shown.clone()),
      "arrow keys refresh the same list"
    );
    assert!(
      !is_same_list(&shown, &shown[..1]),
      "a narrower query starts at the top"
    );
    assert!(!is_same_list(
      &shown,
      &[suggestion("/settings"), suggestion("/shortcuts")]
    ));
    assert!(!is_same_list(&[], &shown));
  }

  fn suggestion(label: &str) -> Suggestion {
    Suggestion {
      insert: label.trim_start_matches('/').into(),
      label: label.into(),
      detail: String::new(),
      person: None,
      maybe_custom: None,
      is_exact: false,
    }
  }
}
