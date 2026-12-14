//! The settings sections Appearance, Preferences, Audio & video and Help & about. Preferences are
//! edited in `Settings::prefs`; see `prefs.rs` for what each value means. The other sections have
//! files of their own (`settings_account`, `settings_notifications`, `settings_security`,
//! `settings_keyboard`).

use leptos::prelude::*;
use teamcraft_client_api::call_mini::CallMiniPolicy;
use teamcraft_client_api::calls::{CallPresenceSounds, CallStatusSounds, VideoQuality};
use teamcraft_client_api::window_chrome::{TitleBar, TrayIconStyle, WindowPlatform};
use teamcraft_proto::BrandLinks;

use crate::auth::tauri;
use crate::calls::{AudioEntryRole, AudioInUse, AudioKind, audio_in_use, audio_menu_entries};
use crate::components::background_picker::{BackgroundPicker, effect_from_slug, effect_slug};
use crate::components::bundle_banner::AboutSection;
use crate::components::call_audio_menu::{audio_entry_name, remembered_name};
use crate::components::call_video::can_choose_speakers;
use crate::components::icons::{Icon, IconName};
use crate::components::message_actions::copy_and_confirm;
use crate::components::settings_calendar::CalendarSettingsCard;
use crate::components::settings_color_theme::ColorThemeCard;
use crate::components::settings_font::FontRow;
use crate::components::settings_rows::{
  SegmentedRow, SelectRow, SettingRow, SettingsCard, SwitchRow, row_id, slug_options,
};
use crate::components::update_notice::UpdatesSection;
use crate::feedback::{ActionFailure, FailureKind, PendingAction, report_failure};
use crate::i18n::{Locale, use_i18n};
use crate::keys::t_with_shortcuts;
use crate::prefs::{
  AnimatedImages, CallPrefs, Density, DmSort, ImageSize, ListGrouping, SidebarLayout, SidebarSort, TextSize,
  Zoom,
};
use crate::reactive::SetIfAlive;
use crate::settings::{AudioLimit, MediaCacheLimit, MediaCacheMaxAge, PreviewLimit, SendMode, Theme};
use crate::state::use_app_state;

/// The tray icon styles' values in the settings' choices (their wire names).
const TRAY_ICON_SLUGS: [(TrayIconStyle, &str); 3] = [
  (TrayIconStyle::Colour, "colour"),
  (TrayIconStyle::White, "white"),
  (TrayIconStyle::Black, "black"),
];

#[component]
pub fn AppearanceSection() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let settings = state.settings;
  let prefs = settings.prefs;
  let display = Memo::new(move |_| prefs.get().display);

  view! {
    <SettingsCard heading="settings-theme">
      <FontRow />
      <ThemeTiles />
    </SettingsCard>
    <ColorThemeCard />
    <SettingsCard heading="settings-tab-sidebar">
      <SegmentedRow
        label="settings-sidebar-layout"
        hint="settings-sidebar-layout-hint"
        options=slug_options(&SidebarLayout::ALL.map(SidebarLayout::slug), "settings-sidebar-layout-")
        value=Signal::derive(move || prefs.with(|all| all.sidebar.layout.slug().to_owned()))
        on_change=Callback::new(move |slug: String| {
          if let Some(layout) = SidebarLayout::from_slug(&slug) {
            prefs.update(|all| all.sidebar.layout = layout);
          }
        })
      />
      // Only the list has this order to choose (#1345).
      <Show when=move || prefs.with(|all| all.sidebar.layout == SidebarLayout::List) fallback=|| ()>
        <SegmentedRow
          label="settings-list-grouping"
          hint="settings-list-grouping-hint"
          options=slug_options(&ListGrouping::ALL.map(ListGrouping::slug), "settings-list-grouping-")
          value=Signal::derive(move || prefs.with(|all| all.sidebar.list_grouping.slug().to_owned()))
          on_change=Callback::new(move |slug: String| {
            if let Some(grouping) = ListGrouping::from_slug(&slug) {
              prefs.update(|all| all.sidebar.list_grouping = grouping);
            }
          })
        />
      </Show>
    </SettingsCard>
    <SettingsCard heading="settings-messages-look" hint="settings-messages-look-hint">
      <MessagePreview />
      <SegmentedRow
        label="settings-density"
        options=slug_options(&["bubbles", "comfortable", "compact"], "settings-density-")
        value=Signal::derive(move || display.get().density.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(density) = Density::from_slug(&slug) {
            prefs.update(|all| all.display.density = density);
          }
        })
      />
      <SegmentedRow
        label="settings-image-size"
        options=slug_options(&["standard", "large"], "settings-image-size-")
        value=Signal::derive(move || display.get().image_size.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(size) = ImageSize::from_slug(&slug) {
            prefs.update(|all| all.display.image_size = size);
          }
        })
      />
      <SegmentedRow
        label="settings-animated-images"
        hint="settings-animated-images-hint"
        options=slug_options(&["autoplay", "hover", "tap"], "settings-animated-images-")
        value=Signal::derive(move || display.get().animated_images.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(choice) = AnimatedImages::from_slug(&slug) {
            prefs.update(|all| all.display.animated_images = choice);
          }
        })
      />
      <TextSizeRow />
      // Desktop app only: browsers zoom with their own Ctrl/Cmd + +/-/0.
      {tauri::is_available().then(|| view! {
        <SettingRow label="settings-zoom" live_hint=Signal::derive(move || t_with_shortcuts(i18n, "settings-zoom-hint"))>
          <select
            id="setting-zoom"
            class="input set-select"
            aria-label=move || i18n.t("settings-zoom")
            on:change=move |ev| {
              if let Ok(percent) = event_target_value(&ev).parse::<u16>() {
                prefs.update(|all| all.display.zoom = Zoom::from_percent(percent));
              }
            }
          >
            {Zoom::STEPS
              .into_iter()
              .map(|percent| {
                view! {
                  <option value=percent.to_string() selected=move || display.get().zoom.percent() == percent>
                    {move || i18n.t_with("settings-zoom-percent", &[("percent", &percent.to_string())])}
                  </option>
                }
              })
              .collect_view()}
          </select>
        </SettingRow>
      })}
    </SettingsCard>
    <SettingsCard heading="settings-messages-show">
      <SwitchRow
        label="settings-join-leave"
        hint="settings-join-leave-hint"
        value=settings.show_join_leave
        on_change=Callback::new(move |value: bool| settings.show_join_leave.set(value))
      />
      <SwitchRow
        label="settings-status-in-messages"
        value=Signal::derive(move || display.get().show_status_in_messages)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.display.show_status_in_messages = value))
      />
      <SelectRow
        label="settings-divider-dwell"
        hint="settings-divider-dwell-hint"
        options=slug_options(&["5", "10", "30", "never"], "settings-divider-dwell-")
        value=Signal::derive(move || {
          display.get().maybe_divider_dwell_secs.map_or_else(|| "never".to_owned(), |secs| secs.to_string())
        })
        on_change=Callback::new(move |slug: String| {
          let maybe_secs = slug.parse::<u16>().ok();
          prefs.update(|all| all.display.maybe_divider_dwell_secs = maybe_secs);
        })
      />
    </SettingsCard>
  }
}

/// Light, dark and system as small pictures of the app, a radio group.
#[component]
fn ThemeTiles() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let theme = state.settings.theme;
  view! {
    <div class="set-themes" role="radiogroup" id=row_id("settings-theme") aria-labelledby=format!("{}-heading", row_id("settings-theme"))>
      {Theme::ALL
        .into_iter()
        .map(|candidate| {
          view! {
            <label class="set-theme" class:is-chosen=move || theme.get() == candidate>
              <input
                type="radio"
                name="theme"
                class="visually-hidden"
                prop:checked=move || theme.get() == candidate
                on:change=move |_| theme.set(candidate)
              />
              <span class=format!("set-theme-preview is-{}", candidate.slug()) aria-hidden="true">
                <span class="set-theme-rail"></span>
                <span class="set-theme-body">
                  <span class="set-theme-line is-strong"></span>
                  <span class="set-theme-line"></span>
                  <span class="set-theme-line is-short"></span>
                  <span class="set-theme-bubble"></span>
                </span>
              </span>
              <span class="set-theme-name">
                <span class="set-theme-check" aria-hidden="true"><Icon name=IconName::Check /></span>
                {move || i18n.t(&format!("settings-theme-{}", candidate.slug()))}
              </span>
            </label>
          }
        })
        .collect_view()}
    </div>
  }
}

/// Two messages as the conversation would show them with the chosen layout and image size (one
/// from someone else, one of the user's own, so bubbles make sense), to see the choices before
/// going back. The text size scales the whole app, this preview too.
#[component]
fn MessagePreview() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let display = Memo::new(move |_| state.settings.prefs.get().display);
  view! {
    <div
      class="set-preview"
      data-density=move || display.get().density.slug()
      class:is-large-image=move || display.get().image_size == ImageSize::Large
      aria-hidden="true"
    >
      <div class="set-preview-msg">
        <span class="set-preview-avatar"></span>
        <div class="set-preview-body">
          <div class="set-preview-head">
            <strong>{move || i18n.t("settings-preview-name")}</strong>
            <span class="set-preview-time">"9:41"</span>
          </div>
          <p class="set-preview-text">{move || i18n.t("settings-preview-text")}</p>
          <span class="set-preview-image"></span>
        </div>
      </div>
      <div class="set-preview-msg is-own">
        <div class="set-preview-body">
          <div class="set-preview-head">
            <strong>{move || i18n.t("settings-preview-own-name")}</strong>
            <span class="set-preview-time">"9:42"</span>
          </div>
          <p class="set-preview-text">{move || i18n.t("settings-preview-own-text")}</p>
        </div>
      </div>
    </div>
  }
}

/// The text size as a slider over [`TextSize::STEPS`] with its value; the app, the preview above
/// included, follows it while dragging (`--text-scale`, issue #370).
#[component]
fn TextSizeRow() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let prefs = state.settings.prefs;
  let size = Memo::new(move |_| prefs.get().display.text_size);
  let max_position = (TextSize::STEPS.len() - 1).to_string();
  let set_position = move |ev: leptos::ev::Event| {
    if let Ok(position) = event_target_value(&ev).parse::<usize>() {
      let chosen = text_size_at(position);
      if chosen != size.get_untracked() {
        prefs.update(|all| all.display.text_size = chosen);
      }
    }
  };
  let percent = move || {
    i18n.t_with(
      "settings-zoom-percent",
      &[("percent", &size.get().percent().to_string())],
    )
  };
  view! {
    <SettingRow label="settings-text-size" hint="settings-text-size-hint">
      <div class="set-slider">
        <span class="set-slider-end is-small" aria-hidden="true">"A"</span>
        <input
          type="range"
          min="0"
          max=max_position
          step="1"
          aria-label=move || i18n.t("settings-text-size")
          aria-valuetext=percent
          prop:value=move || slider_position(size.get()).to_string()
          on:input=set_position
        />
        <span class="set-slider-end is-large" aria-hidden="true">"A"</span>
        <output class="set-slider-value">{percent}</output>
      </div>
    </SettingRow>
  }
}

/// The slider position of a text size.
fn slider_position(size: TextSize) -> usize {
  TextSize::STEPS
    .iter()
    .position(|step| *step == size.percent())
    .unwrap_or_default()
}

/// The text size at a slider position; positions past the end are the largest.
fn text_size_at(position: usize) -> TextSize {
  let last = TextSize::STEPS.len() - 1;
  TextSize::from_percent(TextSize::STEPS[position.min(last)])
}

#[component]
pub fn PreferencesSection() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let settings = state.settings;
  let prefs = settings.prefs;
  let media_cache_limit = RwSignal::new(MediaCacheLimit::load());
  let media_cache_max_age = RwSignal::new(MediaCacheMaxAge::load());
  let preview_limit = RwSignal::new(PreviewLimit::load());
  let audio_limit = RwSignal::new(AudioLimit::load());
  let language_options: Vec<(String, String)> = Locale::ALL
    .into_iter()
    .map(|locale| (locale.tag().to_owned(), format!("language-{}", locale.tag())))
    .collect();

  view! {
    <SettingsCard heading="settings-language" hint="settings-language-translate">
      <SelectRow
        label="settings-app-language"
        hint="settings-language-hint"
        options=language_options
        value=Signal::derive(move || settings.locale.get().tag().to_owned())
        on_change=Callback::new(move |tag: String| {
          if let Some(locale) = Locale::from_tag(&tag) {
            settings.locale.set(locale);
          }
        })
      />
    </SettingsCard>
    <SettingsCard heading="settings-composer">
      <SettingRow label="settings-send-mode" is_stacked=true>
        <div class="set-choices" role="radiogroup" aria-label=move || i18n.t("settings-send-mode")>
          {SendMode::ALL
            .into_iter()
            .map(|mode| {
              view! {
                <label class="set-choice">
                  <input
                    type="radio"
                    name="send-mode"
                    prop:checked=move || settings.send_mode.get() == mode
                    on:change=move |_| settings.send_mode.set(mode)
                  />
                  <span>{move || t_with_shortcuts(i18n, &format!("settings-send-{}", mode.slug()))}</span>
                </label>
              }
            })
            .collect_view()}
        </div>
      </SettingRow>
      <SwitchRow
        label="settings-convert-emoticons"
        value=Signal::derive(move || prefs.get().composer.convert_emoticons)
        on_change=Callback::new(move |on: bool| prefs.update(|all| all.composer.convert_emoticons = on))
      />
      <SwitchRow
        label="settings-show-formatting"
        value=Signal::derive(move || prefs.get().composer.show_formatting)
        on_change=Callback::new(move |on: bool| prefs.update(|all| all.composer.show_formatting = on))
      />
    </SettingsCard>
    <SettingsCard heading="settings-tab-sidebar">
      <SwitchRow
        label="settings-unreads-group"
        hint="settings-unreads-group-hint"
        value=Signal::derive(move || prefs.get().sidebar.shows_unreads_section)
        on_change=Callback::new(move |on: bool| prefs.update(|all| all.sidebar.shows_unreads_section = on))
      />
      <SwitchRow
        label="settings-space-dms"
        hint="settings-space-dms-hint"
        value=Signal::derive(move || prefs.get().sidebar.shows_space_dms)
        on_change=Callback::new(move |on: bool| prefs.update(|all| all.sidebar.shows_space_dms = on))
      />
      <SwitchRow
        label="settings-sidebar-grouped"
        hint="settings-sidebar-grouped-hint"
        value=Signal::derive(move || prefs.get().sidebar.is_grouped_by_space)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.sidebar.is_grouped_by_space = value))
        // The one list replaces the grouping; it comes back with the Spaces layout.
        is_disabled=Signal::derive(move || prefs.get().sidebar.layout == SidebarLayout::List)
      />
      <SwitchRow
        label="settings-reopen-last"
        hint="settings-reopen-last-hint"
        value=Signal::derive(move || prefs.get().sidebar.reopen_last_conversation)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.sidebar.reopen_last_conversation = value))
      />
      <SelectRow
        label="settings-sidebar-sort"
        options=slug_options(&["default", "alphabetical"], "settings-sort-")
        value=Signal::derive(move || prefs.get().sidebar.sort.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(sort) = SidebarSort::from_slug(&slug) {
            prefs.update(|all| all.sidebar.sort = sort);
          }
        })
      />
      <SelectRow
        label="settings-favorites-sort"
        hint="settings-favorites-sort-hint"
        options=slug_options(&DmSort::ALL.map(DmSort::slug), "dm-sort-")
        value=Signal::derive(move || prefs.get().sidebar.favorites_sort.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(sort) = DmSort::from_slug(&slug) {
            prefs.update(|all| all.sidebar.favorites_sort = sort);
          }
        })
      />
    </SettingsCard>
    // The calendar's settings (docs/calendar.md §10.4); a guest has no calendar of their own.
    <Show when=move || !crate::channel_access::is_guest(state) fallback=|| ()>
      <CalendarSettingsCard />
    </Show>
    <SettingsCard heading="settings-storage">
      <SelectRow
        label="settings-media-cache"
        hint="settings-media-cache-hint"
        options=slug_options(
          &MediaCacheLimit::ALL.map(MediaCacheLimit::slug),
          "settings-media-cache-",
        )
        value=Signal::derive(move || media_cache_limit.get().slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(limit) = MediaCacheLimit::from_slug(&slug) {
            limit.save();
            media_cache_limit.set(limit);
          }
        })
      />
      <SelectRow
        label="settings-media-cache-age"
        options=slug_options(
          &MediaCacheMaxAge::ALL.map(MediaCacheMaxAge::slug),
          "settings-media-cache-age-",
        )
        value=Signal::derive(move || media_cache_max_age.get().slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(age) = MediaCacheMaxAge::from_slug(&slug) {
            age.save();
            media_cache_max_age.set(age);
          }
        })
      />
      <SelectRow
        label="settings-preview-limit"
        hint="settings-preview-limit-hint"
        options=slug_options(&PreviewLimit::ALL.map(PreviewLimit::slug), "settings-preview-limit-")
        value=Signal::derive(move || preview_limit.get().slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(limit) = PreviewLimit::from_slug(&slug) {
            limit.save();
            preview_limit.set(limit);
          }
        })
      />
      <SelectRow
        label="settings-audio-limit"
        hint="settings-audio-limit-hint"
        options=slug_options(&AudioLimit::ALL.map(AudioLimit::slug), "settings-audio-limit-")
        value=Signal::derive(move || audio_limit.get().slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          if let Some(limit) = AudioLimit::from_slug(&slug) {
            limit.save();
            audio_limit.set(limit);
          }
        })
      />
    </SettingsCard>
    {tauri::is_available().then(|| view! { <DesktopCard /> })}
  }
}

/// Desktop app only: start at login, close to the tray, start minimized, the title bar. The shell
/// stores them; a refused change is reported and the switch goes back. The shell options are saved
/// as one snapshot, so their rows wait while one is saving: two saves could land out of order.
#[component]
fn DesktopCard() -> impl IntoView {
  let prefs = RwSignal::new(None::<tauri::ShellPrefs>);
  let autostart = RwSignal::new(None::<bool>);
  // Hidden where the system can't start the app at login; shown (and waiting) until that is known.
  let is_autostart_supported = RwSignal::new(true);
  // The tray icon's look can be chosen on Linux and Windows; macOS colours its template icon itself.
  let has_tray_icon_style = RwSignal::new(false);
  // Spell checking is the shell's to set up on Linux only (webview_spellcheck.rs); elsewhere the
  // system's own languages apply.
  let has_spell_check_language = RwSignal::new(false);
  let saving_prefs = PendingAction::new();
  let saving_autostart = PendingAction::new();
  // "Send to TeamCraft" in the file manager exists on Linux only; shown where the shell answers.
  let send_to = RwSignal::new(None::<bool>);
  let saving_send_to = PendingAction::new();
  leptos::task::spawn_local(async move {
    prefs.set_if_alive(tauri::shell_prefs().await);
    let platform = tauri::window_chrome().await.map(|chrome| chrome.platform);
    let is_mac = platform.is_none_or(|platform| platform == WindowPlatform::Macos);
    has_tray_icon_style.set_if_alive(!is_mac);
    has_spell_check_language.set_if_alive(platform == Some(WindowPlatform::Linux));
    match tauri::autostart().await {
      Ok(Some(is_on)) => autostart.set_if_alive(Some(is_on)),
      Ok(None) => is_autostart_supported.set_if_alive(false),
      // The switch stays disabled; the toast says why.
      Err(error) => report_failure(ActionFailure::new(FailureKind::Other, error)),
    }
    match tauri::file_manager_entries().await {
      Ok(maybe_on) => send_to.set_if_alive(maybe_on),
      Err(error) => report_failure(ActionFailure::new(FailureKind::Other, error)),
    }
  });
  let save_with = move |change: &dyn Fn(&mut tauri::ShellPrefs)| {
    let Some(before) = prefs.get_untracked() else {
      return;
    };
    let mut next = before.clone();
    change(&mut next);
    prefs.set(Some(next.clone()));
    saving_prefs.spawn(async move {
      if let Err(error) = tauri::set_shell_prefs(next).await {
        prefs.set_if_alive(Some(before));
        return Err(ActionFailure::new(FailureKind::Other, error));
      }
      Ok(())
    });
  };
  let save = move |change: fn(&mut tauri::ShellPrefs, bool), value: bool| {
    save_with(&|prefs: &mut tauri::ShellPrefs| change(prefs, value));
  };
  let set_autostart = move |on: bool| {
    autostart.set(Some(on));
    saving_autostart.spawn(async move {
      match tauri::set_autostart(on).await {
        // What the system reports: the user may have refused (the Flatpak portal asks).
        Ok(is_on) => {
          autostart.set_if_alive(Some(is_on));
          Ok(())
        },
        Err(error) => {
          autostart.set_if_alive(Some(!on));
          Err(ActionFailure::new(FailureKind::Other, error))
        },
      }
    });
  };
  let set_send_to = move |on: bool| {
    send_to.set(Some(on));
    saving_send_to.spawn(async move {
      match tauri::set_file_manager_entries(on).await {
        Ok(is_on) => {
          send_to.set_if_alive(Some(is_on));
          Ok(())
        },
        // Written files may be half there; the switch goes back and the toast says why.
        Err(error) => {
          send_to.set_if_alive(Some(!on));
          Err(ActionFailure::new(FailureKind::Other, error))
        },
      }
    });
  };
  let is_busy = Signal::derive(move || prefs.get().is_none() || saving_prefs.is_pending());
  let current = move || prefs.get().unwrap_or_default();
  let i18n = use_i18n();
  // The system's language first, then the languages dictionaries usually exist for, by their own name.
  let spell_check_options = move || {
    std::iter::once((String::new(), i18n.t("settings-spell-check-system")))
      .chain(
        SPELL_CHECK_LANGUAGES
          .iter()
          .map(|(locale, name)| ((*locale).to_owned(), (*name).to_owned())),
      )
      .collect::<Vec<_>>()
  };

  view! {
    <SettingsCard heading="settings-desktop">
      <Show when=move || is_autostart_supported.get()>
        <SwitchRow
          label="settings-autostart"
          is_disabled=Signal::derive(move || autostart.get().is_none() || saving_autostart.is_pending())
          value=Signal::derive(move || autostart.get().unwrap_or(false))
          on_change=Callback::new(set_autostart)
        />
      </Show>
      <Show when=move || send_to.get().is_some()>
        <SwitchRow
          label="settings-send-to"
          hint="settings-send-to-hint"
          is_disabled=Signal::derive(move || saving_send_to.is_pending())
          value=Signal::derive(move || send_to.get().unwrap_or(false))
          on_change=Callback::new(set_send_to)
        />
      </Show>
      <SwitchRow
        label="settings-close-to-tray"
        hint="settings-close-to-tray-hint"
        is_disabled=is_busy
        value=Signal::derive(move || current().is_close_to_tray)
        on_change=Callback::new(move |on: bool| save(|prefs, on| prefs.is_close_to_tray = on, on))
      />
      <SwitchRow
        label="settings-start-minimized"
        is_disabled=is_busy
        value=Signal::derive(move || current().is_start_minimized)
        on_change=Callback::new(move |on: bool| save(|prefs, on| prefs.is_start_minimized = on, on))
      />
      <SwitchRow
        label="settings-system-title-bar"
        hint="settings-system-title-bar-hint"
        is_disabled=is_busy
        value=Signal::derive(move || current().title_bar == TitleBar::System)
        on_change=Callback::new(move |on: bool| {
          save(|prefs, on| prefs.title_bar = if on { TitleBar::System } else { TitleBar::Custom }, on)
        })
      />
      <Show when=move || has_spell_check_language.get()>
        <SelectRow
          label="settings-spell-check-language"
          hint="settings-spell-check-language-hint"
          options=spell_check_options()
          is_raw_labels=true
          is_disabled=is_busy
          value=Signal::derive(move || current().spell_check_language)
          on_change=Callback::new(move |locale: String| {
            save_with(&move |prefs: &mut tauri::ShellPrefs| prefs.spell_check_language.clone_from(&locale));
          })
        />
      </Show>
      <Show when=move || has_tray_icon_style.get()>
        <SegmentedRow
          label="settings-tray-icon"
          hint="settings-tray-icon-hint"
          options=TrayIconStyle::CHOICES
            .iter()
            .map(|style| (tray_icon_slug(*style).to_owned(), format!("settings-tray-icon-{}", tray_icon_slug(*style))))
            .collect()
          value=Signal::derive(move || tray_icon_slug(current().tray_icon).to_owned())
          on_change=Callback::new(move |slug: String| {
            let style = tray_icon_from_slug(&slug);
            save_with(&move |prefs: &mut tauri::ShellPrefs| prefs.tray_icon = style);
          })
        />
      </Show>
    </SettingsCard>
  }
}

/// Languages the spell checking setting offers: the locale WebKit's dictionaries are found by, and
/// the language's own name.
const SPELL_CHECK_LANGUAGES: [(&str, &str); 12] = [
  ("en_US", "English (US)"),
  ("en_GB", "English (UK)"),
  ("de_DE", "Deutsch"),
  ("fr_FR", "Français"),
  ("es_ES", "Español"),
  ("it_IT", "Italiano"),
  ("nl_NL", "Nederlands"),
  ("pt_BR", "Português (Brasil)"),
  ("pl_PL", "Polski"),
  ("sv_SE", "Svenska"),
  ("cs_CZ", "Čeština"),
  ("tr_TR", "Türkçe"),
];

/// The tray icon style's value in the settings' choices; a style of a newer app shows as colour.
fn tray_icon_slug(style: TrayIconStyle) -> &'static str {
  TRAY_ICON_SLUGS
    .iter()
    .find(|(known, _)| *known == style)
    .map_or(TRAY_ICON_SLUGS[0].1, |(_, slug)| *slug)
}

fn tray_icon_from_slug(slug: &str) -> TrayIconStyle {
  TRAY_ICON_SLUGS
    .iter()
    .find(|(_, known)| *known == slug)
    .map_or_else(TrayIconStyle::default, |(style, _)| *style)
}

#[component]
pub fn AudioVideoSection() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let prefs = state.settings.prefs;
  let calls = Memo::new(move |_| prefs.get().calls);
  let devices = Memo::new(move |_| state.read(|backend| backend.media_devices()));
  // The desktop app lists its devices on request; the lists come in after a change notification.
  state.call.emit(crate::calls::CallEvent::RefreshDevices);
  let device_options = |list: &[crate::calls::MediaDevice]| -> Vec<(String, String)> {
    std::iter::once((String::new(), String::new()))
      .chain(
        list
          .iter()
          .map(|device| (device.id.clone(), device.label.clone())),
      )
      .collect()
  };
  // A remembered microphone or speakers that isn't connected stays the choice, and says so: the
  // system default is used until it is back (#2706).
  let audio_options = move |list: &[crate::calls::MediaDevice], kind: AudioKind| -> Vec<(String, String)> {
    let mut options = device_options(list);
    // Windows' communications device reads as such, named after the device it is now (#2708).
    for entry in audio_menu_entries(list, "") {
      if entry.role == AudioEntryRole::Communications
        && let Some(option) = options.iter_mut().find(|(id, _)| *id == entry.id)
      {
        option.1 = audio_entry_name(i18n, &entry);
      }
    }
    let prefs = calls.get();
    let remembered = kind.remembered(&prefs);
    if audio_in_use(list, remembered, &[]) == AudioInUse::StandIn {
      let name = remembered_name(i18n, remembered);
      let label = if name.is_empty() {
        i18n.t("calls-device-not-connected")
      } else {
        i18n.t_with("calls-named-device-not-connected", &[("device", name.as_str())])
      };
      options.push((remembered.id.to_owned(), label));
    }
    options
  };
  let effect = RwSignal::new(effect_from_slug(&calls.get_untracked().background));
  // Picker changes flow into the preferences.
  Effect::new(move |previous: Option<()>| {
    let slug = effect_slug(effect.get());
    if previous.is_some() {
      prefs.update(|all| all.calls.background = slug);
    }
  });

  view! {
    <SettingsCard heading="calls-devices" hint="calls-devices-hint">
      {move || {
        let devices = devices.get();
        view! {
          <DeviceRow
            label="prejoin-camera"
            options=device_options(&devices.cameras)
            value=Signal::derive(move || calls.get().camera_id)
            on_change=Callback::new(move |id: String| prefs.update(|all| all.calls.camera_id = id))
          />
          <DeviceRow
            label="prejoin-microphone"
            options=audio_options(&devices.microphones, AudioKind::Microphone)
            value=Signal::derive(move || calls.get().microphone_id)
            on_change=Callback::new(move |id: String| state.call.choose_audio_device(AudioKind::Microphone, id, prefs))
          />
          // Not in a browser that can't route sound (Safari): the choice would do nothing (#841).
          {can_choose_speakers().then(|| view! {
            <DeviceRow
              label="prejoin-speaker"
              options=audio_options(&devices.speakers, AudioKind::Speakers)
              value=Signal::derive(move || calls.get().speaker_id)
              on_change=Callback::new(move |id: String| state.call.choose_audio_device(AudioKind::Speakers, id, prefs))
            />
          })}
          // Which sound system the desktop app uses (#1072), for when a device is missing.
          {devices.audio_system.name().map(|system| view! {
            <p class="set-note">{move || i18n.t_with("calls-audio-system", &[("system", system)])}</p>
          })}
        }
      }}
    </SettingsCard>
    <SettingsCard heading="calls-joining">
      <SwitchRow
        label="calls-start-muted"
        value=Signal::derive(move || calls.get().start_muted)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.start_muted = value))
      />
      <SwitchRow
        label="calls-start-camera-off"
        value=Signal::derive(move || calls.get().start_camera_off)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.start_camera_off = value))
      />
      <SwitchRow
        label="prejoin-mirror"
        hint="settings-mirror-hint"
        value=Signal::derive(move || calls.get().mirror_self_view)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.mirror_self_view = value))
      />
      <SwitchRow
        label="calls-direct"
        hint="calls-direct-hint"
        value=Signal::derive(move || calls.get().direct_connections)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.direct_connections = value))
      />
    </SettingsCard>
    <SettingsCard heading="calls-video">
      <SelectRow
        label="calls-camera-quality"
        hint="calls-camera-quality-hint"
        options=VideoQuality::CAMERA_CHOICES
          .into_iter()
          .map(|quality| (quality.slug(), format!("calls-camera-quality-{}", quality.slug())))
          .collect()
        value=Signal::derive(move || calls.get().camera_quality.slug())
        on_change=Callback::new(move |slug: String| {
          prefs.update(|all| all.calls.camera_quality = VideoQuality::from_slug(&slug))
        })
      />
    </SettingsCard>
    <SettingsCard heading="calls-audio">
      <SwitchRow
        label="calls-noise"
        hint="calls-noise-hint"
        value=Signal::derive(move || calls.get().noise_suppression)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.noise_suppression = value))
      />
      <SwitchRow
        label="calls-echo"
        hint="calls-echo-hint"
        value=Signal::derive(move || calls.get().echo_cancellation)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.echo_cancellation = value))
      />
      <SwitchRow
        label="calls-ptt"
        hint="calls-ptt-hint"
        value=Signal::derive(move || calls.get().push_to_talk)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.push_to_talk = value))
      />
      {tauri::is_available().then(|| view! { <crate::mute_shortcut::MuteShortcutRows /> })}
      // The small call window of the desktop app (#2077).
      {tauri::is_available().then(|| view! {
        <SelectRow
          label="calls-small-window"
          hint="calls-small-window-hint"
          options=CallMiniPolicy::ALL
            .into_iter()
            .map(|policy| (policy.slug().to_owned(), format!("calls-small-window-{}", policy.slug())))
            .collect()
          value=Signal::derive(move || calls.get().small_window.slug().to_owned())
          on_change=Callback::new(move |slug: String| {
            prefs.update(|all| all.calls.small_window = CallMiniPolicy::from_slug(&slug))
          })
        />
      })}
      <SwitchRow
        label="calls-ringback"
        hint="calls-ringback-hint"
        value=Signal::derive(move || calls.get().plays_ringback)
        on_change=Callback::new(move |value: bool| prefs.update(|all| all.calls.plays_ringback = value))
      />
      <SelectRow
        label="calls-ringback-volume"
        options=["25", "50", "75", "100"]
          .into_iter()
          .map(|percent| (percent.to_owned(), format!("calls-ringback-volume-{percent}")))
          .collect()
        is_disabled=Signal::derive(move || !calls.get().plays_ringback)
        value=Signal::derive(move || calls.get().ringback_volume_percent.to_string())
        on_change=Callback::new(move |value: String| {
          if let Ok(percent) = value.parse::<u8>() {
            prefs.update(|all| all.calls.ringback_volume_percent = percent);
          }
        })
      />
      <SelectRow
        label="calls-status-sounds"
        hint="calls-status-sounds-hint"
        options=[CallStatusSounds::All, CallStatusSounds::OwnOnly, CallStatusSounds::Off]
          .into_iter()
          .map(|sounds| (sounds.slug().to_owned(), format!("calls-status-sounds-{}", sounds.slug().replace('_', "-"))))
          .collect()
        value=Signal::derive(move || calls.get().status_sounds.slug().to_owned())
        on_change=Callback::new(move |slug: String| {
          prefs.update(|all| all.calls.status_sounds = CallStatusSounds::from_slug(&slug))
        })
      />
    </SettingsCard>
    <PresenceSoundsCard />
    <SettingsCard heading="calls-background" hint="calls-background-hint">
      <BackgroundPicker effect=effect />
    </SettingsCard>
  }
}

/// The thresholds the "join and leave sounds" choice offers (#2493); a value synced from elsewhere
/// is listed besides.
const PRESENCE_LIMITS: [u16; 6] = [5, 10, 15, 25, 50, 100];

/// The sounds of people answering, joining and leaving, and of somebody waiting in the lobby
/// (#2493): each on or off, how loud, and up to how many people joins and leaves sound.
#[component]
fn PresenceSoundsCard() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let prefs = state.settings.prefs;
  let sounds = Memo::new(move |_| prefs.with(|all| all.calls.presence_sounds));
  let edit = move |change: fn(&mut CallPresenceSounds, bool)| {
    Callback::new(move |value: bool| prefs.update(|all| change(&mut all.calls.presence_sounds, value)))
  };
  let percent = move || {
    i18n.t_with(
      "settings-zoom-percent",
      &[("percent", &sounds.get().volume_percent.to_string())],
    )
  };
  let set_volume = move |ev: leptos::ev::Event| {
    if let Ok(volume) = event_target_value(&ev).parse::<u8>() {
      prefs.update(|all| all.calls.presence_sounds.volume_percent = volume.min(100));
    }
  };
  // Rebuilt when the threshold or the language changes, not while the volume slider moves.
  let limit = Memo::new(move |_| sounds.get().max_participants);
  let limit_options = move || {
    let current = limit.get();
    let mut limits = PRESENCE_LIMITS.to_vec();
    if !limits.contains(&current) {
      limits.push(current);
      limits.sort_unstable();
    }
    limits
      .into_iter()
      .map(|limit| {
        (
          limit.to_string(),
          i18n.t_count("calls-presence-limit-option", usize::from(limit)),
        )
      })
      .collect::<Vec<_>>()
  };
  // Neither joins nor leaves sound: the threshold has nothing to limit, but stays in place.
  let is_limit_idle = Signal::derive(move || {
    let sounds = sounds.get();
    !sounds.joined && !sounds.left
  });
  view! {
    <SettingsCard heading="calls-presence-sounds" hint="calls-presence-sounds-hint">
      <SwitchRow
        label="calls-presence-answered"
        hint="calls-presence-answered-hint"
        value=Signal::derive(move || sounds.get().answered)
        on_change=edit(|sounds, value| sounds.answered = value)
      />
      <SwitchRow
        label="calls-presence-joined"
        value=Signal::derive(move || sounds.get().joined)
        on_change=edit(|sounds, value| sounds.joined = value)
      />
      <SwitchRow
        label="calls-presence-left"
        value=Signal::derive(move || sounds.get().left)
        on_change=edit(|sounds, value| sounds.left = value)
      />
      <SwitchRow
        label="calls-presence-lobby"
        hint="calls-presence-lobby-hint"
        value=Signal::derive(move || sounds.get().lobby)
        on_change=edit(|sounds, value| sounds.lobby = value)
      />
      <SettingRow label="calls-presence-volume">
        <div class="set-slider">
          <input
            type="range"
            min="0"
            max="100"
            step="10"
            aria-label=move || i18n.t("calls-presence-volume")
            aria-valuetext=percent
            prop:value=move || sounds.get().volume_percent.to_string()
            on:input=set_volume
          />
          <output class="set-slider-value">{percent}</output>
        </div>
      </SettingRow>
      {move || view! {
        <SelectRow
          label="calls-presence-limit"
          hint="calls-presence-limit-hint"
          options=limit_options()
          value=Signal::derive(move || limit.get().to_string())
          on_change=Callback::new(move |value: String| {
            if let Ok(limit) = value.parse::<u16>() {
              prefs.update(|all| all.calls.presence_sounds.max_participants = limit);
            }
          })
          is_disabled=is_limit_idle
          is_raw_labels=true
        />
      }}
    </SettingsCard>
  }
}

/// A device choice; the empty value is "system default".
#[component]
fn DeviceRow(
  label: &'static str,
  options: Vec<(String, String)>,
  #[prop(into)] value: Signal<String>,
  on_change: Callback<String>,
) -> impl IntoView {
  let i18n = use_i18n();
  let options = options
    .into_iter()
    .map(|(id, name)| {
      let shown = if id.is_empty() {
        i18n.t("calls-system-default")
      } else {
        name
      };
      (id, shown)
    })
    .collect();
  view! { <SelectRow label=label options=options value=value on_change=on_change is_raw_labels=true /> }
}

/// Applies call preferences to the call session (start state, effect, mirror, devices): all of
/// them first (`maybe_previous` is `None`), then only the ones that changed. A setting saved during
/// a call (a camera picked in the call, the share options) must not reset the microphone, the
/// camera or the device the call uses now.
///
/// "Start muted" and "start with the camera off" are about the next call, so they wait while a call
/// or its pre-join screen is open: setting the signals alone would show a state the media layer
/// doesn't have. Returns what was applied, to pass as `maybe_previous` next time, so they apply once
/// the call is over; the caller re-runs on `call.phase`. A background or mirror chosen in Settings
/// applies at once. Other devices' changes don't get here during a call (`settings_sync`).
pub fn apply_call_prefs(
  call: crate::calls::CallState,
  maybe_previous: Option<&CallPrefs>,
  calls: &CallPrefs,
) -> CallPrefs {
  let is_new =
    |same: fn(&CallPrefs, &CallPrefs) -> bool| maybe_previous.is_none_or(|previous| !same(previous, calls));
  let mut applied = calls.clone();
  match maybe_previous {
    Some(previous) if call.phase.get_untracked() != crate::calls::CallPhase::Idle => {
      applied.start_muted = previous.start_muted;
      applied.start_camera_off = previous.start_camera_off;
    },
    _ => {
      if is_new(|a, b| a.start_muted == b.start_muted) {
        call.is_mic_on.set(!calls.start_muted);
      }
      if is_new(|a, b| a.start_camera_off == b.start_camera_off) {
        call.is_camera_on.set(!calls.start_camera_off);
      }
    },
  }
  if is_new(|a, b| a.mirror_self_view == b.mirror_self_view) {
    call.mirror_self_view.set(calls.mirror_self_view);
  }
  if is_new(|a, b| a.background == b.background) {
    call.effect.set(effect_from_slug(&calls.background));
  }
  if is_new(|a, b| a.camera_id == b.camera_id) {
    call.camera_id.set(calls.camera_id.clone());
  }
  if is_new(|a, b| a.microphone_id == b.microphone_id) {
    call.microphone_id.set(calls.microphone_id.clone());
  }
  if is_new(|a, b| a.speaker_id == b.speaker_id) {
    call.speaker_id.set(calls.speaker_id.clone());
  }
  if is_new(|a, b| a.share_sound == b.share_sound) {
    call.share_sound.set(calls.share_sound);
  }
  if is_new(|a, b| a.screen_mode == b.screen_mode) {
    call.screen_mode.set(calls.screen_mode);
  }
  if is_new(|a, b| a.screen_resolution == b.screen_resolution) {
    call.screen_resolution.set(calls.screen_resolution.clone());
  }
  applied
}

/// Help & about: versions of the app and the server, debug info for a support request, the
/// instance's help links, updates (desktop) and notices.
#[component]
pub fn HelpSection() -> impl IntoView {
  let state = use_app_state();
  let i18n = use_i18n();
  let version = env!("CARGO_PKG_VERSION");
  let server = ServerVersion::load();
  let copy_debug = move |_| {
    let layout = format!("{:?}", state.layout.get_untracked());
    copy_and_confirm(debug_info(
      version,
      server.maybe_version().as_deref(),
      &platform_text(),
      &layout,
      i18n.locale().tag(),
    ));
  };
  let server_hint = Signal::derive(move || match server.0.get() {
    ServerVersionState::Loading => i18n.t("settings-help-server-loading"),
    ServerVersionState::Known(version) => format!("TeamCraft Server {version}"),
    ServerVersionState::Unknown => i18n.t("settings-help-server-unknown"),
  });
  view! {
    <SettingsCard heading="settings-help-app">
      <SettingRow label="settings-help-version" live_hint=Signal::derive(move || format!("TeamCraft {version}"))>
        <button type="button" class="btn btn-small" id=row_id("settings-help-copy-debug") on:click=copy_debug>
          <Icon name=IconName::Copy />
          <span>{move || i18n.t("settings-help-copy-debug")}</span>
        </button>
      </SettingRow>
      <SettingRow label="settings-help-server" live_hint=server_hint>""</SettingRow>
      <p class="set-note">{move || i18n.t("settings-help-copy-debug-hint")}</p>
    </SettingsCard>
    <HelpLinks />
    {tauri::is_available().then(|| view! { <div class="set-card" id=row_id("settings-updates")><UpdatesSection /></div> })}
    <div class="set-card set-about" id=row_id("about-title")><AboutSection /></div>
    {demo_tools()}
  }
}

/// The server's version as Help & about shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ServerVersionState {
  Loading,
  Known(String),
  /// Not reachable, or not a TeamCraft answer.
  Unknown,
}

#[derive(Clone, Copy)]
struct ServerVersion(RwSignal<ServerVersionState>);

impl ServerVersion {
  /// Asks the server (its public `server-info`) once the section opens.
  fn load() -> Self {
    let state = RwSignal::new(ServerVersionState::Loading);
    leptos::task::spawn_local(async move {
      let server_url = crate::auth::AppConfig::load().server_url;
      let next = match crate::sign_in_page::server_version(&server_url).await {
        Some(version) => ServerVersionState::Known(version),
        None => ServerVersionState::Unknown,
      };
      state.set_if_alive(next);
    });
    Self(state)
  }

  fn maybe_version(self) -> Option<String> {
    match self.0.get_untracked() {
      ServerVersionState::Known(version) => Some(version),
      ServerVersionState::Loading | ServerVersionState::Unknown => None,
    }
  }
}

/// The instance's documentation, support, privacy, terms and imprint links (the brand's, set in the
/// admin console or the server configuration); each opens in the browser. Default: none.
#[component]
fn HelpLinks() -> impl IntoView {
  let i18n = use_i18n();
  let brand = crate::brand::Brand::use_current().0;
  let links = Memo::new(move |_| brand.with(|view| help_links(&view.links)));
  view! {
    <SettingsCard heading="settings-help-links">
      <Show
        when=move || !links.with(Vec::is_empty)
        fallback=move || view! { <p class="set-empty">{move || i18n.t("settings-help-links-none")}</p> }
      >
        <ul class="set-links">
          <For each=move || links.get() key=|(key, link)| (*key, link.clone()) let:item>
            <li>
              <a class="set-link" href=item.1.clone() target="_blank" rel="noopener noreferrer">
                <span>{move || i18n.t(item.0)}</span>
                <Icon name=IconName::External />
              </a>
            </li>
          </For>
        </ul>
      </Show>
    </SettingsCard>
  }
}

/// The links to offer, in the order people look for them: help first, legal last.
fn help_links(links: &BrandLinks) -> Vec<(&'static str, String)> {
  [
    ("settings-help-documentation", &links.maybe_documentation),
    ("settings-help-support", &links.maybe_support),
    ("login-brand-privacy", &links.maybe_privacy),
    ("login-brand-terms", &links.maybe_terms),
    ("login-brand-imprint", &links.maybe_imprint),
  ]
  .into_iter()
  .filter_map(|(key, maybe_link)| maybe_link.clone().map(|link| (key, link)))
  .collect()
}

/// What a support request needs to know about this app, as plain text. Nothing personal: no
/// names, IDs or server address; the server's version is the release it runs.
fn debug_info(
  version: &str,
  maybe_server_version: Option<&str>,
  platform: &str,
  layout: &str,
  locale: &str,
) -> String {
  let server = maybe_server_version.unwrap_or("unknown");
  format!(
    "TeamCraft {version}\nServer: {server}\nPlatform: {platform}\nLayout: {layout}\nLanguage: {locale}\n"
  )
}

/// The desktop app or the browser's user agent.
fn platform_text() -> String {
  if tauri::is_available() {
    return "desktop app".to_owned();
  }
  web_sys::window()
    .and_then(|window| window.navigator().user_agent().ok())
    .unwrap_or_default()
}

#[cfg(not(feature = "demo"))]
fn demo_tools() -> impl IntoView {}

/// Development builds only: the data source and triggers that stand in for events from the server.
#[cfg(feature = "demo")]
fn demo_tools() -> impl IntoView {
  use crate::calls::IncomingCall;
  use crate::model::id_from_raw;
  use crate::security::DeviceApproval;
  use crate::settings::BackendMode;
  use crate::state::Overlay;

  let state = use_app_state();
  let i18n = use_i18n();
  view! {
    <SettingsCard heading="settings-demo-title" hint="settings-demo-hint">
      <SelectRow
        label="settings-backend"
        hint="settings-backend-hint"
        options=[BackendMode::Mock, BackendMode::Server]
          .into_iter()
          .map(|mode| (mode.slug().to_owned(), format!("settings-backend-{}", mode.slug())))
          .collect()
        value=Signal::derive(|| BackendMode::load().slug().to_owned())
        on_change=Callback::new(|slug: String| {
          if let Some(mode) = BackendMode::from_slug(&slug) {
            mode.save();
            if let Some(window) = web_sys::window() {
              drop(window.location().reload());
            }
          }
        })
      />
      <div class="set-card-actions">
        <button
          class="btn btn-small"
          on:click=move |_| {
            state.close_overlay();
            state.call.incoming.set(Some(IncomingCall {
              caller: id_from_raw(2),
              conversation: id_from_raw(30),
              call: id_from_raw(99),
              with_video: true,
            }));
          }
        >
          {move || i18n.t("settings-demo-incoming")}
        </button>
        <button
          class="btn btn-small"
          on:click=move |_| {
            state.device_prompt.set(Some(DeviceApproval {
              device: id_from_raw(777),
              device_name: "Firefox on Linux".into(),
              location: "Berlin, Germany".into(),
              requested_at: 0,
              code: "4719".into(),
            }));
            state.overlay.set(Overlay::DeviceApproval);
          }
        >
          {move || i18n.t("settings-demo-login")}
        </button>
        <button class="btn btn-small" on:click=move |_| state.overlay.set(Overlay::LinkDevice)>
          {move || i18n.t("settings-demo-link")}
        </button>
        <button class="btn btn-small" on:click=move |_| state.open_conversation(id_from_raw(32))>
          {move || i18n.t("settings-demo-key-change")}
        </button>
      </div>
    </SettingsCard>
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_slider_walks_the_text_size_steps() {
    for size in TextSize::STEPS.map(TextSize::from_percent) {
      assert_eq!(text_size_at(slider_position(size)), size);
    }
    assert_eq!(
      text_size_at(99).percent(),
      *TextSize::STEPS.last().unwrap_or(&100)
    );
  }

  #[test]
  fn debug_info_names_the_build_and_nothing_personal() {
    let info = debug_info("1.0.3", Some("1.0.9"), "Linux", "Wide", "de");
    assert!(info.starts_with("TeamCraft 1.0.3\n"));
    assert!(info.contains("Server: 1.0.9\n"));
    assert!(info.contains("Platform: Linux"));
    assert!(info.contains("Language: de"));
    assert!(debug_info("1.0.3", None, "Linux", "Wide", "de").contains("Server: unknown\n"));
  }

  #[test]
  fn help_links_list_only_what_the_instance_set_help_first() {
    assert!(help_links(&BrandLinks::default()).is_empty());
    let links = BrandLinks {
      maybe_imprint: Some("https://example.com/imprint".into()),
      maybe_documentation: Some("https://docs.example.com".into()),
      maybe_download: Some("https://example.com/apps".into()),
      ..BrandLinks::default()
    };
    assert_eq!(
      help_links(&links),
      [
        (
          "settings-help-documentation",
          "https://docs.example.com".to_owned()
        ),
        ("login-brand-imprint", "https://example.com/imprint".to_owned()),
      ]
    );
  }

  /// #819: a camera picked in the call is saved in the preferences; that must not unmute the
  /// microphone or turn the camera back to the start setting.
  #[test]
  fn saving_one_call_setting_leaves_the_others_as_the_call_has_them() {
    let owner = leptos::prelude::Owner::new();
    owner.with(|| {
      let call = crate::calls::CallState::new();
      let saved = CallPrefs::default();
      apply_call_prefs(call, None, &saved);
      assert!(call.is_mic_on.get_untracked());
      // In the call: muted, camera off, a camera that stood in for the chosen one.
      call.is_mic_on.set(false);
      call.is_camera_on.set(false);
      let picked = CallPrefs {
        camera_id: "built-in".into(),
        ..saved.clone()
      };
      apply_call_prefs(call, Some(&saved), &picked);
      assert_eq!(call.camera_id.get_untracked(), "built-in");
      assert!(!call.is_mic_on.get_untracked(), "still muted");
      assert!(!call.is_camera_on.get_untracked(), "camera still off");
    });
  }

  /// Chosen in Settings during a call: the running call shows it at once, as it always did.
  #[test]
  fn a_background_or_mirror_changed_here_applies_in_the_call() {
    let owner = leptos::prelude::Owner::new();
    owner.with(|| {
      let call = crate::calls::CallState::new();
      let saved = CallPrefs::default();
      let applied = apply_call_prefs(call, None, &saved);
      call.phase.set(crate::calls::CallPhase::Active);
      let changed = CallPrefs {
        background: "blur-light".into(),
        mirror_self_view: !saved.mirror_self_view,
        ..saved.clone()
      };
      apply_call_prefs(call, Some(&applied), &changed);
      assert_eq!(call.effect.get_untracked(), effect_from_slug("blur-light"));
      assert_eq!(call.mirror_self_view.get_untracked(), changed.mirror_self_view);
    });
  }

  /// "Start muted" must not show the button as muted while the microphone keeps sending.
  #[test]
  fn new_start_defaults_leave_the_running_call_as_it_is() {
    for phase in [crate::calls::CallPhase::Active, crate::calls::CallPhase::PreJoin] {
      let owner = leptos::prelude::Owner::new();
      owner.with(|| {
        let call = crate::calls::CallState::new();
        let events = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = events.clone();
        call.set_handler(move |_| counted.set(counted.get() + 1));
        let saved = CallPrefs::default();
        let applied = apply_call_prefs(call, None, &saved);
        call.phase.set(phase);
        let changed = CallPrefs {
          start_muted: true,
          start_camera_off: true,
          ..saved.clone()
        };
        let applied = apply_call_prefs(call, Some(&applied), &changed);
        assert!(call.is_mic_on.get_untracked(), "{phase:?}");
        assert!(call.is_camera_on.get_untracked(), "{phase:?}");
        assert_eq!(events.get(), 0, "nothing reaches the media layer");

        call.phase.set(crate::calls::CallPhase::Idle);
        apply_call_prefs(call, Some(&applied), &changed);
        assert!(!call.is_mic_on.get_untracked(), "the next call starts muted");
        assert!(!call.is_camera_on.get_untracked(), "and with the camera off");
      });
    }
  }

  #[test]
  fn the_first_run_applies_the_defaults_whatever_the_phase() {
    let owner = leptos::prelude::Owner::new();
    owner.with(|| {
      let call = crate::calls::CallState::new();
      call.phase.set(crate::calls::CallPhase::PreJoin);
      let muted = CallPrefs {
        start_muted: true,
        ..CallPrefs::default()
      };
      apply_call_prefs(call, None, &muted);
      assert!(!call.is_mic_on.get_untracked());
    });
  }
}
