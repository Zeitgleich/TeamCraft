//! Search across the settings (issue #327): the label of every row and card, by section, matched
//! in the user's language. A hit opens its section and jumps to the row (`settings_rows::row_id`).

use crate::i18n::I18n;
use crate::state::SettingsTab;

/// Most hits listed at once; a short query matches a lot.
const MAX_HITS: usize = 30;
/// Letters typed before a word also finds what the page calls it by another name.
const MIN_SYNONYM_CHARS: usize = 3;

/// The labels (i18n keys) the search knows, by section. A row's label key is also its element ID
/// (`row_id`), so a new row only needs a line here to be found.
const ENTRIES: &[(SettingsTab, &str)] = &[
  (SettingsTab::Account, "settings-profile-details"),
  (SettingsTab::Account, "profile-avatar-change"),
  (SettingsTab::Account, "profile-title"),
  (SettingsTab::Account, "profile-department"),
  (SettingsTab::Account, "profile-phone"),
  (SettingsTab::Account, "profile-time-zone"),
  (SettingsTab::Account, "settings-profile-hours-show"),
  (SettingsTab::Account, "settings-holiday-own-region"),
  (SettingsTab::Account, "data-export"),
  (SettingsTab::Appearance, "settings-theme"),
  (SettingsTab::Appearance, "settings-font"),
  (SettingsTab::Appearance, "settings-color-theme"),
  (SettingsTab::Appearance, "settings-density"),
  (SettingsTab::Appearance, "settings-image-size"),
  (SettingsTab::Appearance, "settings-animated-images"),
  (SettingsTab::Appearance, "settings-text-size"),
  (SettingsTab::Appearance, "settings-zoom"),
  (SettingsTab::Appearance, "settings-join-leave"),
  (SettingsTab::Appearance, "settings-status-in-messages"),
  (SettingsTab::Appearance, "settings-divider-dwell"),
  (SettingsTab::Notifications, "notif-master"),
  (SettingsTab::Notifications, "notif-test"),
  (SettingsTab::Notifications, "notif-desktop"),
  (SettingsTab::Notifications, "notif-preview"),
  (SettingsTab::Notifications, "notif-count-muted"),
  (SettingsTab::Notifications, "notif-message-sound"),
  (SettingsTab::Notifications, "notif-first-name"),
  (SettingsTab::Notifications, "notif-channel-mentions"),
  (SettingsTab::Notifications, "notif-confirm-channel"),
  (SettingsTab::Notifications, "notif-keywords"),
  (SettingsTab::Notifications, "notif-highlights"),
  (SettingsTab::Notifications, "notif-thread-replies"),
  (SettingsTab::Notifications, "notif-auto-follow"),
  (SettingsTab::Notifications, "notif-push"),
  (SettingsTab::Notifications, "notif-push-when"),
  (SettingsTab::Notifications, "notif-push-delay"),
  (SettingsTab::Notifications, "notif-uses-attention"),
  (SettingsTab::Notifications, "notif-attention-input"),
  (SettingsTab::Notifications, "notif-ringtone"),
  (SettingsTab::Notifications, "notif-ringtone-volume"),
  (SettingsTab::Notifications, "notif-ringtone-output"),
  (SettingsTab::Notifications, "notif-call-window"),
  (SettingsTab::Notifications, "notif-meeting-reminder"),
  (SettingsTab::Notifications, "notif-meeting-start"),
  (SettingsTab::Notifications, "notif-dnd-enable"),
  (SettingsTab::Notifications, "notif-dnd-urgent"),
  (SettingsTab::Notifications, "notif-dnd-allow"),
  (SettingsTab::Notifications, "notif-per-conversation"),
  (SettingsTab::Preferences, "settings-app-language"),
  (SettingsTab::Preferences, "settings-send-mode"),
  (SettingsTab::Preferences, "settings-convert-emoticons"),
  (SettingsTab::Preferences, "settings-show-formatting"),
  (SettingsTab::Preferences, "settings-unreads-group"),
  (SettingsTab::Appearance, "settings-sidebar-layout"),
  (SettingsTab::Appearance, "settings-list-grouping"),
  (SettingsTab::Preferences, "settings-sidebar-grouped"),
  (SettingsTab::Preferences, "settings-reopen-last"),
  (SettingsTab::Preferences, "settings-sidebar-sort"),
  (SettingsTab::Preferences, "settings-calendar-work-days"),
  (SettingsTab::Preferences, "settings-calendar-hours"),
  (SettingsTab::Preferences, "settings-calendar-first-day"),
  (SettingsTab::Preferences, "settings-calendar-length"),
  (SettingsTab::Preferences, "settings-calendar-reminders"),
  (SettingsTab::Preferences, "settings-calendar-second-zone"),
  (SettingsTab::Preferences, "settings-media-cache"),
  (SettingsTab::Preferences, "settings-media-cache-age"),
  (SettingsTab::Preferences, "settings-preview-limit"),
  (SettingsTab::Preferences, "settings-audio-limit"),
  (SettingsTab::Preferences, "settings-autostart"),
  (SettingsTab::Preferences, "settings-send-to"),
  (SettingsTab::Preferences, "settings-close-to-tray"),
  (SettingsTab::Preferences, "settings-start-minimized"),
  (SettingsTab::Preferences, "settings-system-title-bar"),
  (SettingsTab::Preferences, "settings-tray-icon"),
  (SettingsTab::Keyboard, "shortcuts-title"),
  (SettingsTab::AudioVideo, "prejoin-camera"),
  (SettingsTab::AudioVideo, "prejoin-microphone"),
  (SettingsTab::AudioVideo, "prejoin-speaker"),
  (SettingsTab::AudioVideo, "calls-start-muted"),
  (SettingsTab::AudioVideo, "calls-start-camera-off"),
  (SettingsTab::AudioVideo, "prejoin-mirror"),
  (SettingsTab::AudioVideo, "calls-noise"),
  (SettingsTab::AudioVideo, "calls-echo"),
  (SettingsTab::AudioVideo, "calls-ptt"),
  (SettingsTab::AudioVideo, "calls-mute-shortcut"),
  (SettingsTab::AudioVideo, "calls-ringback"),
  (SettingsTab::AudioVideo, "calls-ringback-volume"),
  (SettingsTab::AudioVideo, "calls-status-sounds"),
  (SettingsTab::AudioVideo, "calls-background"),
  (SettingsTab::Devices, "settings-device-this"),
  (SettingsTab::Devices, "settings-device-others"),
  (SettingsTab::Devices, "settings-device-link"),
  (SettingsTab::Devices, "settings-device-sign-out-others"),
  (SettingsTab::Devices, "settings-app-passwords"),
  (SettingsTab::Security, "security-backup-title"),
  (SettingsTab::Security, "security-recovery-row"),
  (SettingsTab::Security, "security-verify"),
  (SettingsTab::Security, "security-my-key"),
  (SettingsTab::Security, "privacy-read-receipts"),
  (SettingsTab::Security, "privacy-delivery-receipts"),
  (SettingsTab::Security, "privacy-typing"),
  (SettingsTab::Security, "privacy-last-seen"),
  (SettingsTab::Security, "privacy-away"),
  (SettingsTab::About, "settings-help-version"),
  (SettingsTab::About, "settings-help-copy-debug"),
  (SettingsTab::About, "settings-help-server"),
  (SettingsTab::About, "settings-help-links"),
  (SettingsTab::About, "settings-updates"),
  (SettingsTab::About, "about-title"),
];

/// Rows only the desktop app has; the web app doesn't offer them as hits.
const DESKTOP_APP_ONLY: &[&str] = &[
  "settings-zoom",
  "settings-autostart",
  "settings-send-to",
  "settings-close-to-tray",
  "settings-start-minimized",
  "settings-system-title-bar",
  "settings-tray-icon",
  "notif-ringtone-output",
  "notif-call-window",
  "settings-updates",
  "calls-mute-shortcut",
];

/// One search hit: where it is and what it is called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsHit {
  pub tab: SettingsTab,
  /// The i18n key of the row's label; `None` for a section itself.
  pub maybe_label_key: Option<&'static str>,
  pub text: String,
}

/// Whether `text` has every one of `words` (lower case), or what the page calls it: `synonyms` are
/// `other:word` pairs, and a word finds them from its third letter on.
fn matches_words(text: &str, words: &[String], synonyms: &str) -> bool {
  let text = text.to_lowercase();
  words.iter().all(|word| {
    text.contains(word.as_str())
      || synonyms
        .split_whitespace()
        .filter_map(|pair| pair.split_once(':'))
        .any(|(other, shown)| {
          let is_meant = word.starts_with(other)
            || (word.chars().count() >= MIN_SYNONYM_CHARS && other.starts_with(word.as_str()));
          is_meant && text.contains(shown)
        })
  })
}

/// The sections and rows whose name contains every word of `query` (any case); rows of the
/// desktop app only where `is_desktop_app`.
pub fn search(i18n: I18n, query: &str, is_desktop_app: bool) -> Vec<SettingsHit> {
  let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
  if words.is_empty() {
    return Vec::new();
  }
  let synonyms = i18n.t("settings-search-synonyms");
  let matches = |text: &str| matches_words(text, &words, &synonyms);
  let sections = SettingsTab::ALL.into_iter().filter_map(|tab| {
    let text = i18n.t(&section_label_key(tab));
    matches(&text).then_some(SettingsHit {
      tab,
      maybe_label_key: None,
      text,
    })
  });
  let rows = ENTRIES
    .iter()
    .filter(|(_, key)| is_desktop_app || !DESKTOP_APP_ONLY.contains(key))
    .filter_map(|(tab, key)| {
      let text = i18n.t(key);
      matches(&text).then_some(SettingsHit {
        tab: *tab,
        maybe_label_key: Some(key),
        text,
      })
    });
  sections.chain(rows).take(MAX_HITS).collect()
}

/// The i18n key naming a section in the list.
pub fn section_label_key(tab: SettingsTab) -> String {
  format!("settings-tab-{}", tab.slug())
}

/// Every i18n key the search reads, for the test that they exist.
#[cfg(test)]
pub fn every_key() -> impl Iterator<Item = String> {
  SettingsTab::ALL
    .into_iter()
    .map(section_label_key)
    .chain(ENTRIES.iter().map(|(_, key)| (*key).to_owned()))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn every_section_is_searchable_by_a_row() {
    for tab in SettingsTab::ALL {
      assert!(ENTRIES.iter().any(|(candidate, _)| *candidate == tab), "{tab:?}");
    }
  }

  /// A hit jumps to the element `set-{key}` or the card heading `set-{key}-heading`: every entry
  /// names a row label, a card heading or an explicit `row_id` in the settings sources.
  #[test]
  fn every_entry_has_an_element_to_jump_to() {
    let sources = [
      include_str!("bundle_banner.rs"),
      include_str!("settings_account.rs"),
      include_str!("settings_app_passwords.rs"),
      include_str!("settings_calendar.rs"),
      include_str!("settings_color_theme.rs"),
      include_str!("settings_data_export.rs"),
      include_str!("settings_font.rs"),
      include_str!("settings_keyboard.rs"),
      include_str!("settings_notifications.rs"),
      include_str!("settings_security.rs"),
      include_str!("settings_tabs.rs"),
      include_str!("../mute_shortcut.rs"),
    ]
    .concat();
    for (_, key) in ENTRIES {
      let is_found = [
        format!("label=\"{key}\""),
        format!("heading=\"{key}\""),
        format!("row_id(\"{key}\")"),
        format!("{{ \"{key}\" }}"),
        // The profile's text fields: `text_field(id, label, ..)`.
        format!(", \"{key}\", "),
      ]
      .iter()
      .any(|marker| sources.contains(marker.as_str()));
      assert!(is_found, "{key} has no element to jump to");
    }
  }

  #[test]
  fn desktop_only_rows_are_listed() {
    for key in DESKTOP_APP_ONLY {
      assert!(ENTRIES.iter().any(|(_, entry)| entry == key), "{key}");
    }
  }

  #[test]
  fn a_replaced_word_still_finds_the_row() {
    let pairs = "besprechung:meeting";
    let is_found = |query: &str| matches_words("Vor einem Meeting erinnern", &[query.to_owned()], pairs);
    assert!(is_found("meeting"));
    assert!(is_found("bespr"));
    assert!(is_found("besprechungen"));
    assert!(!is_found("be"));
    assert!(!is_found("anruf"));
  }

  #[test]
  fn labels_are_listed_once() {
    let mut keys: Vec<&str> = ENTRIES.iter().map(|(_, key)| *key).collect();
    keys.sort_unstable();
    let count = keys.len();
    keys.dedup();
    assert_eq!(keys.len(), count);
  }
}
