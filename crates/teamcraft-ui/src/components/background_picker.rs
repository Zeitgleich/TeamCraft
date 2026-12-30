//! Radio group of call background effects: blur, shipped presets and the user's own pictures.
//! Own pictures are uploaded through the backend (the host normalizes and encrypts them, the core
//! syncs them to the user's devices) and can be deleted again here.
//!
//! Where space is short (the pre-join screen, the in-call popover) the picker is compact: none,
//! blur and a first row of photos, with a button that shows the whole gallery in place (#820).

use std::sync::atomic::{AtomicU32, Ordering};

use leptos::prelude::*;
use wasm_bindgen_futures::JsFuture;

use teamcraft_proto::BackgroundId;

use crate::admin::format_bytes;
use crate::calls::{BackgroundEffect, BackgroundImageInfo, EffectGroup, EffectsOffer};
use crate::components::icons::{Icon, IconName};
use crate::i18n::use_i18n;
use crate::reactive::SetIfAlive;
use crate::state::AppState;

/// Largest picture the picker offers to upload; matches the server default `max_background_bytes`
/// (teamcraft.example.toml), which stays the authority.
const MAX_PICTURE_BYTES: u64 = 8 * 1024 * 1024;
const CUSTOM_SLUG_PREFIX: &str = "custom-";
/// How many photos the compact picker shows: one row of the grid. The chosen one is among them.
const COMPACT_PHOTOS: usize = 4;
/// Marks in a translated name where it may break; never read out.
const SOFT_HYPHEN: char = '\u{AD}';
/// Gives each picker's grid an element id of its own (the toggle button points at it).
static NEXT_GRID: AtomicU32 = AtomicU32::new(0);

/// How much of the gallery the picker shows at first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PickerSize {
  /// Everything at once: the settings, where the user also manages their own pictures.
  #[default]
  Full,
  /// None, blur and one row of photos (the chosen background always among them), and a button
  /// that shows the rest in place: the pre-join screen and the call, where space is short.
  Compact,
}

/// One cell of the picker's grid, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PickerItem {
  /// The heading of a group of tiles (the i18n key).
  Heading(&'static str),
  Tile(BackgroundEffect),
}

/// Radio group of background effects plus an upload tile. A meeting guest's page before admission
/// has no app state (#1928): it offers the built-in effects only, as `maybe_offer` says.
#[component]
pub fn BackgroundPicker(
  effect: RwSignal<BackgroundEffect>,
  #[prop(optional)] size: PickerSize,
  /// The effects the page can run, where there is no app state to ask.
  #[prop(optional)]
  maybe_offer: Option<EffectsOffer>,
) -> impl IntoView {
  let maybe_state = use_context::<AppState>();
  let i18n = use_i18n();
  // Own pictures are an account's: none without one.
  let own = Memo::new(move |_| {
    maybe_state
      .map(|state| state.read(|backend| backend.background_images()))
      .unwrap_or_default()
  });
  let error = RwSignal::new(None::<String>);
  let file_input = NodeRef::<leptos::html::Input>::new();
  // A browser without the effects' graphics offers none (#439).
  let offer = match maybe_state {
    Some(state) => untrack(|| state.read(|backend| backend.effects_offer())),
    None => maybe_offer.unwrap_or(EffectsOffer::Unavailable),
  };
  let can_upload = maybe_state.is_some();
  let options = Memo::new(move |_| effect_options(&own.get(), offer));
  let is_expanded = RwSignal::new(false);
  let is_collapsed = move || size == PickerSize::Compact && !is_expanded.get();
  // What the grid shows. Compact, it follows the chosen background so that one is never hidden;
  // the memo only tells when the list differs, so choosing a tile in view changes nothing.
  let shown = Memo::new(move |_| {
    let all = options.get();
    if is_collapsed() {
      compact_options(&all, effect.get())
    } else {
      all
    }
  });
  let items = Memo::new(move |_| picker_items(&shown.get()));
  let grid_id = format!("effect-grid-{}", NEXT_GRID.fetch_add(1, Ordering::Relaxed));

  // A picture deleted elsewhere (another device) must not stay selected.
  Effect::new(move |_| {
    if let BackgroundEffect::Custom(id) = effect.get()
      && !own.get().iter().any(|image| image.id == id)
    {
      effect.set(BackgroundEffect::None);
    }
  });

  let move_selection = move |ev: web_sys::KeyboardEvent| {
    // Only the tiles in view: focus can't go to one that isn't there.
    let all = shown.get_untracked();
    let Some(next) = next_effect(&all, effect.get_untracked(), &ev.key()) else {
      return;
    };
    ev.prevent_default();
    effect.set(next);
    focus_effect_tile(next);
  };

  let on_file = move |_| {
    let Some(file) = file_input
      .get_untracked()
      .and_then(|element| element.files())
      .and_then(|files| files.item(0))
    else {
      return;
    };
    if let Some(element) = file_input.get_untracked() {
      element.set_value("");
    }
    if file.size() as u64 > MAX_PICTURE_BYTES {
      error.set(Some(i18n.t_with(
        "effect-upload-too-large",
        &[("limit", &format_bytes(MAX_PICTURE_BYTES))],
      )));
      return;
    }
    error.set(None);
    leptos::task::spawn_local(async move {
      match JsFuture::from(file.array_buffer()).await {
        Ok(buffer) => {
          let picture = js_sys::Uint8Array::new(&buffer).to_vec();
          if let Some(state) = maybe_state {
            state.try_write(|backend| backend.add_background_image(&file.name(), picture));
          }
        },
        Err(_) => error.set_if_alive(Some(i18n.t("effect-upload-unreadable"))),
      }
    });
  };

  view! {
    <div
      id=grid_id.clone()
      class="effect-grid"
      role="radiogroup"
      aria-label=move || i18n.t("prejoin-effects")
      on:keydown=move_selection
    >
      // Keyed, so choosing a tile keeps the others (and the focus on the chosen one) in place.
      <For each=move || items.get() key=|item| *item let:item>
        {match item {
          PickerItem::Heading(key) => {
            view! { <p class="effect-group" role="presentation">{move || i18n.t(key)}</p> }.into_any()
          },
          PickerItem::Tile(option) => {
            let maybe_image = match option {
              BackgroundEffect::Custom(id) => own
                .read_untracked()
                .iter()
                .find(|image| image.id == id)
                .cloned(),
              _ => None,
            };
            view! { <EffectTile effect=effect option=option maybe_image=maybe_image error=error /> }.into_any()
          },
        }}
      </For>
      <Show when=move || can_upload && !is_collapsed() fallback=|| ()>
        <button type="button" class="effect-tile" on:click=move |_| {
          if let Some(element) = file_input.get_untracked() {
            element.click();
          }
        }>
          <span class="effect-swatch effect-upload" aria-hidden="true">
            <Icon name=IconName::Plus />
          </span>
          <span class="effect-name">{move || i18n.t("effect-upload")}</span>
        </button>
      </Show>
      <input
        type="file"
        accept="image/jpeg,image/png"
        hidden
        tabindex="-1"
        node_ref=file_input
        on:change=on_file
      />
    </div>
    <Show when=move || size == PickerSize::Compact fallback=|| ()>
      <button
        type="button"
        class="btn btn-small effect-more"
        aria-expanded=move || is_expanded.get().to_string()
        aria-controls=grid_id.clone()
        on:click=move |_| is_expanded.update(|expanded| *expanded = !*expanded)
      >
        {move || if is_expanded.get() { i18n.t("effect-fewer") } else { i18n.t("effect-more") }}
      </button>
    </Show>
    <Show when=move || error.get().is_some() fallback=|| ()>
      <p class="field-error" role="alert">{move || error.get().unwrap_or_default()}</p>
    </Show>
    <SystemEffectsHint />
  }
}

/// macOS applies its own video effects (Portrait, background replacement, Studio Light) to every
/// camera image before the app sees it. The app can't tell whether they are on, so it says how the
/// two combine and opens the system's panel, where they are turned off.
#[component]
fn SystemEffectsHint() -> impl IntoView {
  let maybe_state = use_context::<AppState>();
  let i18n = use_i18n();
  let is_mac_app = crate::auth::tauri::is_available()
    && web_sys::window()
      .and_then(|window| window.navigator().platform().ok())
      .is_some_and(|platform| platform.to_ascii_lowercase().contains("mac"));
  is_mac_app.then(|| {
    view! {
      <div class="system-effects-hint" role="note">
        <p class="muted-text small">{move || i18n.t("effects-system-hint")}</p>
        <button class="btn btn-small" on:click=move |_| {
          if let Some(state) = maybe_state {
            state.read(|backend| backend.open_system_video_effects());
          }
        }>
          {move || i18n.t("effects-system-open")}
        </button>
      </div>
    }
  })
}

/// One selectable tile; own pictures carry a delete button next to the radio button (a button must
/// not nest inside another one).
#[component]
fn EffectTile(
  effect: RwSignal<BackgroundEffect>,
  option: BackgroundEffect,
  maybe_image: Option<BackgroundImageInfo>,
  error: RwSignal<Option<String>>,
) -> impl IntoView {
  let maybe_state = use_context::<AppState>();
  let i18n = use_i18n();
  let label = match &maybe_image {
    Some(image) => image.name.clone(),
    None => String::new(),
  };
  let name_view = {
    let label = label.clone();
    move || {
      if label.is_empty() {
        i18n.t(&format!("effect-{}", option.slug()))
      } else {
        label.clone()
      }
    }
  };
  // The name as a word: some screen readers stop at a soft hyphen.
  let spoken_name = {
    let name_view = name_view.clone();
    move || name_view().replace(SOFT_HYPHEN, "")
  };
  let delete = maybe_image.map(|image| {
    let name = image.name.clone();
    let id: BackgroundId = image.id;
    view! {
      <button
        type="button"
        class="effect-delete icon-button"
        aria-label=move || i18n.t_with("effect-delete", &[("name", &name)])
        on:click=move |_| {
          error.set(None);
          if let Some(state) = maybe_state {
            state.write(|backend| backend.delete_background_image(id));
          }
        }
      >
        <Icon name=IconName::Trash />
      </button>
    }
  });

  view! {
    <div class="effect-cell">
      <button
        type="button"
        class="effect-tile"
        role="radio"
        aria-label=spoken_name
        id=format!("effect-{}", effect_slug(option))
        aria-checked=move || (effect.get() == option).to_string()
        tabindex=move || if effect.get() == option { "0" } else { "-1" }
        on:click=move |_| effect.set(option)
      >
        <span class=format!("effect-swatch effect-{}", option.slug()) aria-hidden="true">
          {match option {
            BackgroundEffect::Preset(preset) if preset.is_photo() => view! {
              <img
                class="effect-photo"
                src=photo_thumbnail_url(preset.slug())
                loading="lazy"
                decoding="async"
                width="320"
                height="180"
                alt=""
              />
            }
              .into_any(),
            _ => view! { <span class="scene"></span> }.into_any(),
          }}
        </span>
        <span class="effect-name" translate=if label.is_empty() { "yes" } else { "no" }>{name_view}</span>
      </button>
      {delete}
    </div>
  }
}

/// The picture shown for a photo preset: small files the web build serves next to the app
/// (`assets/backgrounds/thumbs`, copied by Trunk), loaded when the tile scrolls into view.
fn photo_thumbnail_url(slug: &str) -> String {
  format!("/backgrounds/thumbs/{slug}.jpg")
}

/// The i18n key of the heading above a group of tiles; the first group needs none.
fn group_heading_key(group: EffectGroup) -> Option<&'static str> {
  match group {
    EffectGroup::Basic | EffectGroup::Own => None,
    EffectGroup::Photos => Some("effect-group-photos"),
    EffectGroup::Illustrations => Some("effect-group-illustrations"),
  }
}

/// All options `offer` has, in display order: the shipped effects, then the user's own pictures.
pub fn effect_options(own: &[BackgroundImageInfo], offer: EffectsOffer) -> Vec<BackgroundEffect> {
  BackgroundEffect::ALL
    .into_iter()
    .chain(own.iter().map(|image| BackgroundEffect::Custom(image.id)))
    .filter(|option| offer.offers(*option))
    .collect()
}

/// The options the compact picker shows: none and blur, the first photos, and the chosen
/// background if it is none of those (a photo takes the last photo's place). Keeps the order of
/// `all`.
fn compact_options(all: &[BackgroundEffect], current: BackgroundEffect) -> Vec<BackgroundEffect> {
  let in_group = |group: EffectGroup| all.iter().copied().filter(move |option| option.group() == group);
  let mut photos: Vec<_> = in_group(EffectGroup::Photos).take(COMPACT_PHOTOS).collect();
  let is_listed = all.contains(&current);
  if is_listed && current.group() == EffectGroup::Photos && !photos.contains(&current) {
    photos.pop();
    photos.push(current);
  }
  let maybe_other =
    (is_listed && !matches!(current.group(), EffectGroup::Basic | EffectGroup::Photos)).then_some(current);
  in_group(EffectGroup::Basic)
    .chain(photos)
    .chain(maybe_other)
    .collect()
}

/// The grid's cells for `options`: a heading wherever a group starts.
fn picker_items(options: &[BackgroundEffect]) -> Vec<PickerItem> {
  let mut previous = EffectGroup::Basic;
  let mut items = Vec::with_capacity(options.len() + 2);
  for option in options {
    if option.group() != previous
      && let Some(key) = group_heading_key(option.group())
    {
      items.push(PickerItem::Heading(key));
    }
    previous = option.group();
    items.push(PickerItem::Tile(*option));
  }
  items
}

/// Stable string for preferences and element ids; own pictures keep their id (`custom-<id>`).
pub fn effect_slug(effect: BackgroundEffect) -> String {
  match effect {
    BackgroundEffect::Custom(id) => format!("{CUSTOM_SLUG_PREFIX}{id}"),
    other => other.slug().to_owned(),
  }
}

/// The option an arrow key moves to, wrapping around. `None` for other keys and for an empty list.
fn next_effect(all: &[BackgroundEffect], current: BackgroundEffect, key: &str) -> Option<BackgroundEffect> {
  if all.is_empty() {
    return None;
  }
  let position = all
    .iter()
    .position(|candidate| *candidate == current)
    .unwrap_or(0);
  let next = match key {
    "ArrowRight" | "ArrowDown" => (position + 1) % all.len(),
    "ArrowLeft" | "ArrowUp" => (position + all.len() - 1) % all.len(),
    _ => return None,
  };
  all.get(next).copied()
}

/// Inverse of [`effect_slug`]; unknown values fall back to no effect.
pub fn effect_from_slug(slug: &str) -> BackgroundEffect {
  if let Some(raw) = slug.strip_prefix(CUSTOM_SLUG_PREFIX) {
    return raw.parse().map(BackgroundEffect::Custom).unwrap_or_default();
  }
  BackgroundEffect::ALL
    .into_iter()
    .find(|candidate| candidate.slug() == slug)
    .unwrap_or_default()
}

fn focus_effect_tile(option: BackgroundEffect) {
  use wasm_bindgen::JsCast;

  let target = web_sys::window()
    .and_then(|window| window.document())
    .and_then(|document| document.get_element_by_id(&format!("effect-{}", effect_slug(option))))
    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
  if let Some(target) = target {
    drop(target.focus());
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calls::BackgroundPreset;
  use crate::i18n::{I18n, Locale, joined_source};

  #[test]
  fn slugs_round_trip_for_every_option() {
    let own = [image(7), image(9)];
    for option in effect_options(&own, EffectsOffer::Full) {
      assert_eq!(effect_from_slug(&effect_slug(option)), option);
    }
  }

  /// #439: a browser that runs the effects offers what the apps do, photos included; one that
  /// can't offers nothing but no effect.
  #[test]
  fn the_browser_picker_offers_what_the_apps_do() {
    let own = [image(3)];
    let options = effect_options(&own, EffectsOffer::Full);
    assert!(options.contains(&BackgroundEffect::Preset(BackgroundPreset::LivingRoom)));
    assert_eq!(
      options.last(),
      Some(&BackgroundEffect::Custom("3".parse().unwrap()))
    );
    assert_eq!(
      effect_options(&own, EffectsOffer::Unavailable),
      vec![BackgroundEffect::None]
    );
  }

  #[test]
  fn unknown_slugs_mean_no_effect() {
    assert_eq!(effect_from_slug("custom-abc"), BackgroundEffect::None);
    assert_eq!(effect_from_slug("hologram"), BackgroundEffect::None);
    assert_eq!(effect_from_slug(""), BackgroundEffect::None);
  }

  #[test]
  fn own_pictures_come_after_the_shipped_effects() {
    let options = effect_options(&[image(3)], EffectsOffer::Full);
    assert_eq!(options.len(), BackgroundEffect::ALL.len() + 1);
    assert_eq!(options[0], BackgroundEffect::None);
    assert!(options.contains(&BackgroundEffect::Preset(BackgroundPreset::Forest)));
    assert!(options.contains(&BackgroundEffect::Preset(BackgroundPreset::LivingRoom)));
    assert_eq!(
      options.last(),
      Some(&BackgroundEffect::Custom("3".parse().unwrap()))
    );
  }

  // Trunk's copy-dir puts the directory's files *into* data-target-path; the thumbnails must land
  // where photo_thumbnail_url looks (#636: they were one level up and every tile was broken).
  #[test]
  fn the_build_copies_the_thumbnails_where_the_picker_loads_them() {
    let index = include_str!("../../index.html");
    let url = photo_thumbnail_url("living-room");
    let directory = url
      .trim_start_matches('/')
      .rsplit_once('/')
      .map(|(dir, _)| dir)
      .unwrap();
    assert!(
      index.contains(&format!(
        r#"href="../../assets/backgrounds/thumbs" data-target-path="{directory}""#
      )),
      "index.html must copy the thumbnails to /{directory}"
    );
    let thumbs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
      .join("../../assets/backgrounds/thumbs/living-room.jpg");
    assert!(thumbs.is_file(), "missing {}", thumbs.display());
  }

  #[test]
  fn photos_get_thumbnails_and_groups_get_headings() {
    assert_eq!(
      photo_thumbnail_url("living-room"),
      "/backgrounds/thumbs/living-room.jpg"
    );
    assert_eq!(
      group_heading_key(EffectGroup::Photos),
      Some("effect-group-photos")
    );
    assert_eq!(
      group_heading_key(EffectGroup::Illustrations),
      Some("effect-group-illustrations")
    );
    assert_eq!(group_heading_key(EffectGroup::Basic), None);
    assert_eq!(group_heading_key(EffectGroup::Own), None);
  }

  #[test]
  fn every_preset_name_and_heading_is_translated() {
    for lang in Locale::ALL.map(joined_source) {
      for option in BackgroundEffect::ALL {
        let key = format!("effect-{} =", option.slug());
        assert!(lang.lines().any(|line| line.starts_with(&key)), "missing {key}");
      }
      for group in [EffectGroup::Photos, EffectGroup::Illustrations] {
        let key = format!("{} =", group_heading_key(group).unwrap());
        assert!(lang.lines().any(|line| line.starts_with(&key)), "missing {key}");
      }
    }
  }

  /// A long German name says where it breaks; the mark is one character, not the escape's text.
  #[test]
  fn a_long_name_says_where_it_breaks() {
    let i18n = I18n::new(Locale::De);
    let name = i18n.t("effect-meeting-room");
    assert_eq!(name, format!("Bespre{SOFT_HYPHEN}chungs{SOFT_HYPHEN}raum"));
  }

  fn photo(index: usize) -> BackgroundEffect {
    BackgroundEffect::Preset(BackgroundPreset::PHOTOS[index])
  }

  #[test]
  fn the_compact_picker_shows_none_blur_and_one_row_of_photos() {
    let all = effect_options(&[image(3)], EffectsOffer::Full);
    let compact = compact_options(&all, BackgroundEffect::None);
    assert_eq!(
      compact,
      vec![
        BackgroundEffect::None,
        BackgroundEffect::BlurLight,
        BackgroundEffect::BlurStrong,
        photo(0),
        photo(1),
        photo(2),
        photo(3),
      ]
    );
  }

  #[test]
  fn the_chosen_background_stays_in_view_whatever_it_is() {
    let all = effect_options(&[image(3)], EffectsOffer::Full);
    let own = BackgroundEffect::Custom("3".parse().unwrap());
    let forest = BackgroundEffect::Preset(BackgroundPreset::Forest);
    for current in [photo(9), forest, own, BackgroundEffect::BlurStrong, photo(0)] {
      assert!(compact_options(&all, current).contains(&current), "{current:?}");
    }
    // A photo out of the row takes the last photo's place, so the row stays one row.
    assert_eq!(
      compact_options(&all, photo(9)),
      vec![
        BackgroundEffect::None,
        BackgroundEffect::BlurLight,
        BackgroundEffect::BlurStrong,
        photo(0),
        photo(1),
        photo(2),
        photo(9),
      ]
    );
    // Other groups follow the photos, where the full gallery has them.
    assert_eq!(compact_options(&all, forest).last(), Some(&forest));
    assert_eq!(compact_options(&all, own).last(), Some(&own));
  }

  #[test]
  fn a_choice_the_picker_does_not_list_adds_nothing() {
    let all = effect_options(&[], EffectsOffer::Full);
    let deleted = BackgroundEffect::Custom("9".parse().unwrap());
    assert_eq!(compact_options(&all, deleted).len(), 3 + COMPACT_PHOTOS);
  }

  #[test]
  fn headings_start_each_group_of_tiles() {
    let all = effect_options(&[image(3)], EffectsOffer::Full);
    let items = picker_items(&all);
    let headings: Vec<_> = items
      .iter()
      .filter_map(|item| match item {
        PickerItem::Heading(key) => Some(*key),
        PickerItem::Tile(_) => None,
      })
      .collect();
    assert_eq!(headings, ["effect-group-photos", "effect-group-illustrations"]);
    assert_eq!(items.first(), Some(&PickerItem::Tile(BackgroundEffect::None)));
    // Compact, with an illustration chosen, it still sits under its own heading.
    let forest = BackgroundEffect::Preset(BackgroundPreset::Forest);
    let items = picker_items(&compact_options(&all, forest));
    assert_eq!(
      items[items.len() - 2..],
      [
        PickerItem::Heading("effect-group-illustrations"),
        PickerItem::Tile(forest)
      ]
    );
  }

  #[test]
  fn the_toggle_is_translated() {
    for lang in Locale::ALL.map(joined_source) {
      for key in ["effect-more =", "effect-fewer ="] {
        assert!(lang.lines().any(|line| line.starts_with(key)), "missing {key}");
      }
    }
  }

  #[test]
  fn arrow_keys_wrap_and_an_empty_list_is_safe() {
    let all = [BackgroundEffect::None, BackgroundEffect::BlurLight];
    assert_eq!(
      next_effect(&all, BackgroundEffect::BlurLight, "ArrowRight"),
      Some(BackgroundEffect::None)
    );
    assert_eq!(
      next_effect(&all, BackgroundEffect::None, "ArrowUp"),
      Some(BackgroundEffect::BlurLight)
    );
    assert_eq!(next_effect(&all, BackgroundEffect::None, "Enter"), None);
    assert_eq!(next_effect(&[], BackgroundEffect::None, "ArrowRight"), None);
    assert_eq!(next_effect(&[], BackgroundEffect::None, "ArrowLeft"), None);
  }

  fn image(raw: u64) -> BackgroundImageInfo {
    BackgroundImageInfo {
      id: raw.to_string().parse().unwrap(),
      name: format!("Picture {raw}"),
      size_bytes: 1024,
    }
  }
}
