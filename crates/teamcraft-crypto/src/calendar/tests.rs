use rand_core::OsRng;

use super::*;
use crate::secret::SymmetricKey;

const CALENDAR: CalendarId = CalendarId::new(500);
const OWNER: UserId = UserId::new(1);
const EVENT: CalendarEventId = CalendarEventId::from_bytes([7; 16]);
const BODY: &[u8] = b"BEGIN:VEVENT\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\n";
const RECURRENCE_ID: &str = "20270105T090000Z";

mod objects {
  use super::*;

  #[test]
  fn a_series_round_trips_and_returns_its_secret() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_series(&ring, &secret, basis(0));
    let opened = open_series(&ring, &sealed).unwrap();
    assert_eq!(opened.body.expose_secret(), BODY);
    assert_eq!(
      *opened.maybe_series_secret.unwrap().to_bytes(),
      *secret.to_bytes()
    );
    assert_eq!(opened.info.based_on_revision, 0);
    assert_eq!(opened.info.maybe_epoch, None);
  }

  #[test]
  fn ciphertext_length_shows_only_the_bucket() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let short = seal_object(
      SealingKey::Personal(&ring),
      &series_address(),
      CalendarEntryKind::Event,
      writer(),
      basis(0),
      ObjectContent::Series {
        series_secret: &secret,
        body: b"x",
      },
      &device(),
      &mut OsRng,
    )
    .unwrap();
    let longer = seal_series(&ring, &secret, basis(0));
    assert_eq!(short.envelope.len(), longer.envelope.len());
  }

  #[test]
  fn an_override_round_trips_and_names_its_occurrence() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let address = override_address(&secret, RECURRENCE_ID);
    let sealed = seal_override(&ring, &secret, &address, RECURRENCE_ID);
    let opened = open_object(
      OpeningKeys::Personal(&ring),
      &address,
      CalendarEntryKind::Event,
      writer(),
      &sealed,
      &device_key(),
      Some(&secret),
    )
    .unwrap();
    assert_eq!(opened.maybe_recurrence_id.as_deref(), Some(RECURRENCE_ID));
    assert!(opened.maybe_series_secret.is_none());
    assert_eq!(opened.body.expose_secret(), BODY);
  }

  #[test]
  fn a_team_object_carries_its_epoch() {
    let mut ring = ContentKeyRing::new(crate::ids::ConversationId::new(9));
    ring.rotate(&mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_object(
      SealingKey::Team {
        ring: &ring,
        epoch: 4,
      },
      &series_address(),
      CalendarEntryKind::Task,
      writer(),
      basis(3),
      ObjectContent::Series {
        series_secret: &secret,
        body: BODY,
      },
      &device(),
      &mut OsRng,
    )
    .unwrap();
    assert_eq!(sealed.maybe_epoch, Some(4));
    let opened = open_object(
      OpeningKeys::Team(&ring),
      &series_address(),
      CalendarEntryKind::Task,
      writer(),
      &sealed,
      &device_key(),
      None,
    )
    .unwrap();
    assert_eq!(opened.info.maybe_epoch, Some(4));
    // A team object never opens as a personal one.
    let personal = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&personal),
        &series_address(),
        CalendarEntryKind::Task,
        writer(),
        &sealed,
        &device_key(),
        None,
      ),
      Err(CalendarCryptoError::EpochMismatch)
    ));
  }

  #[test]
  fn old_keys_open_after_a_rotation_and_new_seals_use_the_new_key() {
    let mut ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let old = seal_series(&ring, &secret, basis(0));
    ring.rotate(&mut OsRng);
    let new = seal_series(&ring, &secret, basis(5));
    assert_ne!(old.content_key_id, new.content_key_id);
    assert!(open_series(&ring, &old).is_ok());
    assert!(open_series(&ring, &new).is_ok());
  }
}

mod tampering {
  use super::*;

  #[test]
  fn every_bound_field_is_checked() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_series(&ring, &secret, basis(2));
    let other_calendar_ring = {
      let mut other = CalendarKeyRing::empty(CalendarId::new(501));
      other.insert(ring.current().unwrap().duplicate()).unwrap();
      other.set_current(ring.current().unwrap().id()).unwrap();
      other
    };
    let other_event = ObjectAddress {
      event_id: CalendarEventId::from_bytes([8; 16]),
      ..series_address()
    };
    let as_override = ObjectAddress {
      maybe_occurrence: Some(OccurrenceKey::parse("abc").unwrap()),
      ..series_address()
    };
    let other_writer = Writer {
      device_id: DeviceId::new(11),
      ..writer()
    };

    // Moved to another calendar (same key material under the other calendar's ring).
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&other_calendar_ring),
        &ObjectAddress {
          calendar_id: CalendarId::new(501),
          ..series_address()
        },
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &device_key(),
        None,
      ),
      Err(CalendarCryptoError::InvalidSignature)
    ));
    for (address, kind, who) in [
      (other_event, CalendarEntryKind::Event, writer()),
      (as_override, CalendarEntryKind::Event, writer()),
      (series_address(), CalendarEntryKind::Task, writer()),
      (series_address(), CalendarEntryKind::Event, other_writer),
    ] {
      assert!(matches!(
        open_object(
          OpeningKeys::Personal(&ring),
          &address,
          kind,
          who,
          &sealed,
          &device_key(),
          None
        ),
        Err(CalendarCryptoError::InvalidSignature)
      ));
    }
  }

  #[test]
  fn relabelled_revision_counter_key_or_epoch_fail() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_series(&ring, &secret, basis(2));
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.based_on_revision = 9;
    assert!(open_with_envelope(&ring, &sealed, &envelope).is_err());
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.protection_counter = 1;
    assert!(open_with_envelope(&ring, &sealed, &envelope).is_err());
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.state = ObjectState::Deleted;
    assert!(open_with_envelope(&ring, &sealed, &envelope).is_err());
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.ciphertext[0] ^= 1;
    assert!(matches!(
      open_with_envelope(&ring, &sealed, &envelope),
      Err(CalendarCryptoError::InvalidSignature)
    ));

    let with_epoch = SealedObject {
      maybe_epoch: Some(1),
      ..sealed.clone()
    };
    assert!(open_series(&ring, &with_epoch).is_err());
    let mut team_ring = ContentKeyRing::new(crate::ids::ConversationId::new(9));
    team_ring.insert(ring.current().unwrap().duplicate()).unwrap();
    assert!(matches!(
      open_object(
        OpeningKeys::Team(&team_ring),
        &series_address(),
        CalendarEntryKind::Event,
        writer(),
        &with_epoch,
        &device_key(),
        None
      ),
      Err(CalendarCryptoError::InvalidSignature)
    ));
  }

  #[test]
  fn a_wrong_key_or_unknown_key_does_not_open() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_series(&ring, &secret, basis(0));
    let mut wrong = CalendarKeyRing::empty(CALENDAR);
    wrong
      .insert(ContentKey::from_parts(
        sealed.content_key_id,
        SymmetricKey::generate(&mut OsRng),
      ))
      .unwrap();
    assert!(matches!(
      open_series(&wrong, &sealed),
      Err(CalendarCryptoError::DecryptionFailed)
    ));
    let unknown = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    assert!(matches!(
      open_series(&unknown, &sealed),
      Err(CalendarCryptoError::UnknownKey(_))
    ));
  }

  #[test]
  fn another_members_signature_or_signer_is_refused() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let other = DeviceKeyPair::generate(UserId::new(2), DeviceId::new(20), &mut OsRng);
    assert!(matches!(
      seal_object(
        SealingKey::Personal(&ring),
        &series_address(),
        CalendarEntryKind::Event,
        writer(),
        basis(0),
        ObjectContent::Series {
          series_secret: &secret,
          body: BODY
        },
        &other,
        &mut OsRng,
      ),
      Err(CalendarCryptoError::SignerMismatch)
    ));
    let sealed = seal_series(&ring, &secret, basis(0));
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&ring),
        &series_address(),
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &other.public_keys().signing_key,
        None
      ),
      Err(CalendarCryptoError::InvalidSignature)
    ));
  }

  #[test]
  fn malformed_envelopes_and_versions_are_refused() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let sealed = seal_series(&ring, &secret, basis(0));
    for envelope in [Vec::new(), vec![1; 10], sealed.envelope[..20].to_vec()] {
      let broken = SealedObject {
        envelope,
        ..sealed.clone()
      };
      assert!(open_series(&ring, &broken).is_err());
    }
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.version = 9;
    assert!(matches!(
      open_with_envelope(&ring, &sealed, &envelope),
      Err(CalendarCryptoError::UnsupportedVersion(9))
    ));
  }
}

mod overrides {
  use super::*;

  #[test]
  fn an_override_moved_to_another_event_or_occurrence_fails() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let address = override_address(&secret, RECURRENCE_ID);
    let sealed = seal_override(&ring, &secret, &address, RECURRENCE_ID);

    // The server files it under another occurrence key of the same series.
    let other_occurrence = override_address(&secret, "20270112T090000Z");
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&ring),
        &other_occurrence,
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &device_key(),
        Some(&secret)
      ),
      Err(CalendarCryptoError::InvalidSignature)
    ));
    // Under another event with the same occurrence key.
    let other_event = ObjectAddress {
      event_id: CalendarEventId::from_bytes([9; 16]),
      ..address.clone()
    };
    assert!(
      open_object(
        OpeningKeys::Personal(&ring),
        &other_event,
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &device_key(),
        Some(&secret)
      )
      .is_err()
    );
    // Opened with another series' secret: the sealed RECURRENCE-ID doesn't derive to the key.
    let other_secret = SeriesSecret::generate(&mut OsRng);
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&ring),
        &address,
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &device_key(),
        Some(&other_secret)
      ),
      Err(CalendarCryptoError::OccurrenceMismatch)
    ));
    assert!(matches!(
      open_object(
        OpeningKeys::Personal(&ring),
        &address,
        CalendarEntryKind::Event,
        writer(),
        &sealed,
        &device_key(),
        None
      ),
      Err(CalendarCryptoError::MissingSeriesSecret)
    ));
  }

  #[test]
  fn sealing_refuses_content_that_does_not_fit_the_address() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let address = override_address(&secret, RECURRENCE_ID);
    for (address, content) in [
      (
        address.clone(),
        ObjectContent::Override {
          series_secret: &secret,
          recurrence_id: "20270112T090000Z",
          body: BODY,
        },
      ),
      (
        address,
        ObjectContent::Series {
          series_secret: &secret,
          body: BODY,
        },
      ),
      (
        series_address(),
        ObjectContent::Override {
          series_secret: &secret,
          recurrence_id: RECURRENCE_ID,
          body: BODY,
        },
      ),
    ] {
      assert!(matches!(
        seal_object(
          SealingKey::Personal(&ring),
          &address,
          CalendarEntryKind::Event,
          writer(),
          basis(0),
          content,
          &device(),
          &mut OsRng
        ),
        Err(CalendarCryptoError::OccurrenceMismatch)
      ));
    }
  }

  #[test]
  fn occurrence_keys_are_opaque_stable_and_valid_on_the_wire() {
    let secret = SeriesSecret::generate(&mut OsRng);
    let key = OccurrenceKey::derive(&secret, CALENDAR, EVENT, RECURRENCE_ID).unwrap();
    assert_eq!(
      key,
      OccurrenceKey::derive(&secret, CALENDAR, EVENT, RECURRENCE_ID).unwrap()
    );
    assert!(!key.as_str().contains("2027"));
    assert_eq!(OccurrenceKey::parse(key.as_str()).unwrap(), key);
    assert_ne!(
      key,
      OccurrenceKey::derive(&secret, CalendarId::new(501), EVENT, RECURRENCE_ID).unwrap()
    );
    assert!(OccurrenceKey::derive(&secret, CALENDAR, EVENT, &"x".repeat(300)).is_err());
    assert!(OccurrenceKey::parse("").is_err());
    assert!(OccurrenceKey::parse("a b").is_err());
  }
}

mod tombstones {
  use super::*;

  #[test]
  fn a_tombstone_verifies_and_is_no_live_object() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let tombstone = seal_tombstone(
      SealingKey::Personal(&ring),
      &series_address(),
      writer(),
      basis(6),
      &device(),
      &mut OsRng,
    )
    .unwrap();
    let info = open_tombstone(
      OpeningKeys::Personal(&ring),
      &series_address(),
      writer(),
      &tombstone,
      &device_key(),
    )
    .unwrap();
    assert_eq!(info.based_on_revision, 6);
    assert!(matches!(
      open_series(&ring, &tombstone),
      Err(CalendarCryptoError::IsTombstone)
    ));
    // Relabelled as live, the signature no longer holds.
    let mut envelope = SealedEnvelope::tls_deserialize_exact_bytes(&tombstone.envelope).unwrap();
    envelope.state = ObjectState::Live;
    assert!(matches!(
      open_with_envelope(&ring, &tombstone, &envelope),
      Err(CalendarCryptoError::InvalidSignature)
    ));
    let secret = SeriesSecret::generate(&mut OsRng);
    let live = seal_series(&ring, &secret, basis(0));
    assert!(matches!(
      open_tombstone(
        OpeningKeys::Personal(&ring),
        &series_address(),
        writer(),
        &live,
        &device_key()
      ),
      Err(CalendarCryptoError::NotTombstone)
    ));
  }

  #[test]
  fn a_tombstone_for_another_object_or_unsigned_fails() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let tombstone = seal_tombstone(
      SealingKey::Personal(&ring),
      &series_address(),
      writer(),
      basis(6),
      &device(),
      &mut OsRng,
    )
    .unwrap();
    let other = ObjectAddress {
      event_id: CalendarEventId::from_bytes([1; 16]),
      ..series_address()
    };
    assert!(
      open_tombstone(
        OpeningKeys::Personal(&ring),
        &other,
        writer(),
        &tombstone,
        &device_key()
      )
      .is_err()
    );
    let stranger = DeviceKeyPair::generate(OWNER, DeviceId::new(99), &mut OsRng);
    assert!(
      open_tombstone(
        OpeningKeys::Personal(&ring),
        &series_address(),
        writer(),
        &tombstone,
        &stranger.public_keys().signing_key
      )
      .is_err()
    );
  }

  #[test]
  fn a_dropped_deletion_cant_bring_the_event_back() {
    // The device saw the tombstone based on revision 6; the server serves the live revision again.
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    let live = open_series(&ring, &seal_series(&ring, &secret, basis(2))).unwrap();
    assert!(matches!(
      check_revision(Some(6), 6, &live.info),
      Err(CalendarCryptoError::RolledBack { floor: 6, offered: 2 })
    ));
  }
}

mod revisions {
  use super::*;

  #[test]
  fn a_lower_revision_is_refused_and_the_same_one_accepted() {
    let info = info_based_on(5, None);
    assert!(check_revision(None, 6, &info).is_ok());
    assert!(check_revision(Some(5), 6, &info).is_ok(), "the same write again");
    assert!(check_revision(Some(4), 6, &info).is_ok());
    assert!(matches!(
      check_revision(Some(7), 9, &info),
      Err(CalendarCryptoError::RolledBack { floor: 7, offered: 5 })
    ));
    assert!(matches!(
      check_revision(None, 5, &info),
      Err(CalendarCryptoError::RevisionNotAfterBase { .. })
    ));
  }
}

mod writers {
  use super::*;

  #[test]
  fn a_signer_must_be_a_member_at_the_sealing_epoch() {
    let info = info_based_on(10, Some(5));
    assert_eq!(
      judge_team_writer(&info, facts(Some(member()))).unwrap(),
      Authorship::Verified
    );
    let joined_later = SignerStanding {
      joined_epoch: 6,
      maybe_removed_epoch: None,
    };
    assert!(matches!(
      judge_team_writer(&info, facts(Some(joined_later))),
      Err(CalendarCryptoError::SignerNotMember { epoch: 5 })
    ));
    let removed_before = SignerStanding {
      joined_epoch: 1,
      maybe_removed_epoch: Some(5),
    };
    assert!(matches!(
      judge_team_writer(&info, facts(Some(removed_before))),
      Err(CalendarCryptoError::SignerNotMember { epoch: 5 })
    ));
    assert!(matches!(
      judge_team_writer(&info_based_on(1, None), facts(Some(member()))),
      Err(CalendarCryptoError::EpochMismatch)
    ));
  }

  /// Crypto review 2, point 1(c): the key must be the group's key of the epoch the object claims.
  #[test]
  fn a_key_from_another_epoch_is_refused_and_an_unknown_one_marked() {
    let info = info_based_on(10, Some(5));
    for epochs in [
      KeyEpochs {
        introduced_epoch: 6,
        maybe_replaced_epoch: None,
      },
      KeyEpochs {
        introduced_epoch: 1,
        maybe_replaced_epoch: Some(5),
      },
    ] {
      let mut wrong = facts(Some(member()));
      wrong.key.maybe_epochs = Some(epochs);
      assert!(matches!(
        judge_team_writer(&info, wrong),
        Err(CalendarCryptoError::KeyNotOfEpoch { epoch: 5 })
      ));
    }
    let mut unknown = facts(Some(member()));
    unknown.key.maybe_epochs = None;
    assert_eq!(
      judge_team_writer(&info, unknown).unwrap(),
      Authorship::UnverifiableAuthor
    );
  }

  #[test]
  fn a_removed_device_writing_with_an_old_key_is_refused() {
    // Removed in epoch 8; it still holds the key of epoch 5 and writes after a newer key sealed
    // revision 12.
    let mut removed = facts(Some(removed_in_8()));
    removed.key.maybe_superseded_at_revision = Some(12);
    assert!(matches!(
      judge_team_writer(&info_based_on(15, Some(5)), removed),
      Err(CalendarCryptoError::SealedAfterRemoval)
    ));
    // Its writes from before the replacement stay.
    assert_eq!(
      judge_team_writer(&info_based_on(11, Some(5)), removed).unwrap(),
      Authorship::Verified
    );
    // A member who is still in but used a superseded key is marked, not refused.
    let mut stale = facts(Some(member()));
    stale.key.maybe_superseded_at_revision = Some(12);
    assert_eq!(
      judge_team_writer(&info_based_on(15, Some(5)), stale).unwrap(),
      Authorship::StaleKey
    );
  }

  /// Crypto review 2, point 1: a new object (base 0) carries the writer's sync position, so a
  /// removed device creating one after the replacement is caught; claiming an old position only
  /// helps while this device saw the object before the removal.
  #[test]
  fn a_removed_device_creating_a_new_object_under_its_last_key_is_not_verified() {
    let mut removed = facts(Some(removed_in_8()));
    removed.key.maybe_superseded_at_revision = Some(12);
    let honest_position = SealInfo {
      synced_revision: 20,
      ..info_based_on(0, Some(5))
    };
    assert!(matches!(
      judge_team_writer(&honest_position, removed),
      Err(CalendarCryptoError::SealedAfterRemoval)
    ));
    // It claims an old sync position, but this device sees the object only after the removal.
    let claimed_old = SealInfo {
      synced_revision: 3,
      ..info_based_on(0, Some(5))
    };
    removed.is_first_seen_after_removal = true;
    assert_eq!(
      judge_team_writer(&claimed_old, removed).unwrap(),
      Authorship::StaleKey
    );
  }

  /// Crypto review 2, point 5: a joiner never saw a former member in the group; their events are
  /// shown, marked, not dropped.
  #[test]
  fn a_writer_who_left_before_this_device_joined_is_unverifiable_not_refused() {
    assert_eq!(
      judge_team_writer(&info_based_on(4, Some(5)), facts(None)).unwrap(),
      Authorship::UnverifiableAuthor
    );
  }

  #[test]
  fn a_personal_object_is_from_a_listed_device_of_the_owner() {
    let superseded = KeyStanding {
      maybe_superseded_at_revision: Some(3),
      maybe_epochs: None,
    };
    let revoked = DeviceListing::Revoked {
      is_first_seen_after_revocation: false,
    };
    assert_eq!(
      judge_personal_writer(&info_based_on(1, None), OWNER, writer(), revoked, superseded).unwrap(),
      Authorship::Verified
    );
    assert!(matches!(
      judge_personal_writer(&info_based_on(4, None), OWNER, writer(), revoked, superseded),
      Err(CalendarCryptoError::SealedAfterRemoval)
    ));
    assert_eq!(
      judge_personal_writer(
        &info_based_on(1, None),
        OWNER,
        writer(),
        DeviceListing::Revoked {
          is_first_seen_after_revocation: true
        },
        superseded
      )
      .unwrap(),
      Authorship::StaleKey
    );
    assert!(matches!(
      judge_personal_writer(
        &info_based_on(1, None),
        OWNER,
        writer(),
        DeviceListing::Unlisted,
        superseded
      ),
      Err(CalendarCryptoError::DeviceNotListed)
    ));
    assert!(matches!(
      judge_personal_writer(
        &info_based_on(1, None),
        UserId::new(2),
        writer(),
        DeviceListing::Listed,
        superseded
      ),
      Err(CalendarCryptoError::WrongOwner)
    ));
    assert!(matches!(
      judge_personal_writer(
        &info_based_on(1, Some(2)),
        OWNER,
        writer(),
        DeviceListing::Listed,
        superseded
      ),
      Err(CalendarCryptoError::EpochMismatch)
    ));
  }

  #[test]
  fn a_sync_position_below_the_base_is_refused() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let secret = SeriesSecret::generate(&mut OsRng);
    assert!(matches!(
      seal_object(
        SealingKey::Personal(&ring),
        &series_address(),
        CalendarEntryKind::Event,
        writer(),
        WriteBasis {
          based_on_revision: 5,
          synced_revision: 4,
          protection_counter: 0
        },
        ObjectContent::Series {
          series_secret: &secret,
          body: BODY
        },
        &device(),
        &mut OsRng,
      ),
      Err(CalendarCryptoError::SyncedBeforeBase)
    ));
    // The server numbers a write after the writer's sync position.
    let info = SealInfo {
      synced_revision: 9,
      ..info_based_on(0, None)
    };
    assert!(check_revision(None, 9, &info).is_err());
    assert!(check_revision(None, 10, &info).is_ok());
  }

  fn member() -> SignerStanding {
    SignerStanding {
      joined_epoch: 3,
      maybe_removed_epoch: None,
    }
  }

  fn removed_in_8() -> SignerStanding {
    SignerStanding {
      joined_epoch: 1,
      maybe_removed_epoch: Some(8),
    }
  }

  fn facts(maybe_signer: Option<SignerStanding>) -> TeamWriterFacts {
    TeamWriterFacts {
      maybe_signer,
      key: KeyStanding {
        maybe_superseded_at_revision: None,
        maybe_epochs: Some(KeyEpochs {
          introduced_epoch: 1,
          maybe_replaced_epoch: None,
        }),
      },
      is_first_seen_after_removal: false,
    }
  }
}

mod protection {
  use super::*;
  use crate::ids::{ConversationId, SpaceId};

  #[test]
  fn a_signed_switch_verifies_and_round_trips() {
    let signed = switch(CalendarProtection::ServerReadable, 3)
      .sign(&device())
      .unwrap();
    let decoded = SignedProtectionSwitch::from_bytes(&signed.to_bytes().unwrap()).unwrap();
    assert_eq!(decoded.signer_device_id(), DeviceId::new(10));
    let verified = decoded.verify(CALENDAR, OWNER, &device_key()).unwrap();
    assert_eq!(verified.counter, 3);
  }

  #[test]
  fn a_switch_for_another_calendar_owner_or_signer_fails() {
    let signed = switch(CalendarProtection::ServerReadable, 3)
      .sign(&device())
      .unwrap();
    assert!(signed.verify(CalendarId::new(9), OWNER, &device_key()).is_err());
    assert!(signed.verify(CALENDAR, UserId::new(2), &device_key()).is_err());
    let other = DeviceKeyPair::generate(OWNER, DeviceId::new(12), &mut OsRng);
    assert!(
      signed
        .verify(CALENDAR, OWNER, &other.public_keys().signing_key)
        .is_err()
    );
    let not_owner = DeviceKeyPair::generate(UserId::new(2), DeviceId::new(20), &mut OsRng);
    assert!(
      switch(CalendarProtection::ServerReadable, 3)
        .sign(&not_owner)
        .is_err()
    );
    assert!(SignedProtectionSwitch::from_bytes(&[0; 5000]).is_err());
  }

  #[test]
  fn a_counter_rollback_is_refused() {
    let readable = switch(CalendarProtection::ServerReadable, 3);
    assert_eq!(
      accept_protection_switch(&readable, None).unwrap(),
      ProtectionAdvance::Newer
    );
    assert_eq!(
      accept_protection_switch(&readable, Some((2, CalendarProtection::Encrypted))).unwrap(),
      ProtectionAdvance::Newer
    );
    assert_eq!(
      accept_protection_switch(&readable, Some((3, CalendarProtection::ServerReadable))).unwrap(),
      ProtectionAdvance::Same
    );
    assert!(matches!(
      accept_protection_switch(&readable, Some((3, CalendarProtection::Encrypted))),
      Err(CalendarCryptoError::CounterConflict(3))
    ));
    // The server serves the old "readable" after the device saw the switch back at 4.
    assert!(matches!(
      accept_protection_switch(&readable, Some((4, CalendarProtection::Encrypted))),
      Err(CalendarCryptoError::CounterRolledBack { seen: 4, offered: 3 })
    ));
  }

  #[test]
  fn the_policy_decides_only_the_way_to_readable() {
    use CalendarProtection::{Encrypted, ServerReadable};
    assert!(CaldavPolicy::Forbidden.allows(Encrypted, true));
    assert!(!CaldavPolicy::Forbidden.allows(ServerReadable, true));
    assert!(CaldavPolicy::Allowed.allows(ServerReadable, false));
    assert!(CaldavPolicy::TeamCalendarsOnly.allows(ServerReadable, true));
    assert!(!CaldavPolicy::TeamCalendarsOnly.allows(ServerReadable, false));
  }

  #[test]
  fn team_protections_take_only_the_next_counter() {
    let conversation = ConversationId::new(70);
    let space = SpaceId::new(3);
    let empty = TeamCalendarProtections::default();
    assert_eq!(empty.get(CALENDAR).protection, CalendarProtection::Encrypted);
    let change = TeamProtectionChange {
      conversation_id: conversation,
      scope: CalendarScope::Space { space_id: space },
      calendar_id: CALENDAR,
      protection: CalendarProtection::ServerReadable,
      counter: 1,
      signed_for_epoch: 4,
      policy_version: 1,
      roster_version: 1,
      signed_at_ms: 1,
    };
    empty
      .check_change(&change, conversation, CalendarScope::Space { space_id: space }, 5)
      .unwrap();
    let changed = empty.with_change(&change, UserId::new(1));
    assert_eq!(
      TeamCalendarProtections::from_bytes(&changed.to_bytes().unwrap()).unwrap(),
      changed
    );
    assert_eq!(changed.get(CALENDAR).counter, 1);
    // Replayed, skipping a counter, no actual switch, another group or space, stale.
    assert!(
      changed
        .check_change(&change, conversation, CalendarScope::Space { space_id: space }, 5)
        .is_err()
    );
    let skip = TeamProtectionChange {
      counter: 3,
      protection: CalendarProtection::Encrypted,
      ..change
    };
    assert!(
      changed
        .check_change(&skip, conversation, CalendarScope::Space { space_id: space }, 5)
        .is_err()
    );
    let back = TeamProtectionChange {
      counter: 2,
      protection: CalendarProtection::Encrypted,
      ..change
    };
    changed
      .check_change(&back, conversation, CalendarScope::Space { space_id: space }, 5)
      .unwrap();
    assert!(
      changed
        .check_change(
          &back,
          ConversationId::new(71),
          CalendarScope::Space { space_id: space },
          5
        )
        .is_err()
    );
    assert!(
      changed
        .check_change(&back, conversation, CalendarScope::Workspace, 5)
        .is_err()
    );
    assert!(
      changed
        .check_change(&back, conversation, CalendarScope::Space { space_id: space }, 100)
        .is_err()
    );
    assert!(
      changed
        .check_change(&back, conversation, CalendarScope::Space { space_id: space }, 3)
        .is_err()
    );
  }

  #[test]
  fn unsorted_team_protections_are_refused() {
    let entries = TeamCalendarProtections {
      entries: vec![
        TeamCalendarProtection {
          calendar_id: CalendarId::new(2),
          protection: CalendarProtection::Encrypted,
          counter: 1,
          maybe_readable_by: None,
          readable_since_ms: 0,
        },
        TeamCalendarProtection {
          calendar_id: CalendarId::new(1),
          protection: CalendarProtection::Encrypted,
          counter: 1,
          maybe_readable_by: None,
          readable_since_ms: 0,
        },
      ],
    };
    assert!(TeamCalendarProtections::from_bytes(&entries.to_bytes().unwrap()).is_err());
  }

  fn switch(protection: CalendarProtection, counter: u64) -> ProtectionSwitch {
    ProtectionSwitch {
      calendar_id: CALENDAR,
      owner: OWNER,
      protection,
      counter,
      signed_at_ms: 1,
    }
  }
}

mod anchors {
  use super::*;
  use crate::calendar::anchor::SealedDetails;
  use crate::ids::{ConversationId, SpaceId};
  use crate::membership::tests::{TestDirectory, TestUser};

  const SPACE: SpaceId = SpaceId::new(3);
  const SCOPE: CalendarScope = CalendarScope::Space { space_id: SPACE };
  const GROUP: ConversationId = ConversationId::new(70);

  #[test]
  fn an_anchor_verifies_and_names_its_calendar_space_group_and_name() {
    let member = TestUser::new(1);
    let anchor = sign(&member, "Team", 1);
    let decoded = SignedTeamCalendarAnchor::from_bytes(&anchor.to_bytes().unwrap()).unwrap();
    let verified = decoded.verify(&TestDirectory::with(&[&member])).unwrap();
    assert_eq!(verified.signer_user, member.user_id);
    verified
      .properties
      .check(CALENDAR, SCOPE, Some(GROUP), "Team")
      .unwrap();
    // The server lists it elsewhere, under another name, group, or as another calendar.
    for (calendar, space, group, name) in [
      (CalendarId::new(501), SCOPE, Some(GROUP), "Team"),
      (CALENDAR, CalendarScope::Workspace, Some(GROUP), "Team"),
      (CALENDAR, SCOPE, Some(ConversationId::new(71)), "Team"),
      (CALENDAR, SCOPE, None, "Team"),
      (CALENDAR, SCOPE, Some(GROUP), "Team "),
    ] {
      assert!(matches!(
        verified.properties.check(calendar, space, group, name),
        Err(CalendarCryptoError::AnchorMismatch)
      ));
    }
  }

  #[test]
  fn an_anchor_another_key_signed_or_changed_after_signing_fails() {
    let member = TestUser::new(1);
    let anchor = sign(&member, "Team", 1);
    // The directory pins another identity key for the claimed signer.
    let same_id_other_key = TestUser::new(1);
    assert!(
      anchor
        .verify(&TestDirectory::with(&[&same_id_other_key]))
        .is_err()
    );
    let mut renamed = anchor.clone();
    renamed.properties.name_hash = team_calendar_name_hash("Other");
    assert!(renamed.verify(&TestDirectory::with(&[&member])).is_err());
    assert!(SignedTeamCalendarAnchor::from_bytes(&[0; 9000]).is_err());
  }

  #[test]
  fn a_whole_team_anchor_carries_its_scope_and_edit_rule_under_the_signature() {
    let admin = TestUser::new(1);
    let anchor = SignedTeamCalendarAnchor::sign(
      TeamCalendarProperties {
        calendar_id: CALENDAR,
        scope: CalendarScope::Workspace,
        conversation_id: GROUP,
        name_hash: team_calendar_name_hash("Vacation"),
        edit_rule: CalendarEditRule::CreatorAndAdmins,
        version: 1,
      },
      1,
      &admin.device,
      admin.certificate.clone(),
    )
    .unwrap();
    let verified = SignedTeamCalendarAnchor::from_bytes(&anchor.to_bytes().unwrap())
      .unwrap()
      .verify(&TestDirectory::with(&[&admin]))
      .unwrap();
    assert_eq!(verified.properties.edit_rule, CalendarEditRule::CreatorAndAdmins);
    verified
      .properties
      .check(CALENDAR, CalendarScope::Workspace, Some(GROUP), "Vacation")
      .unwrap();
    // The server can't list it as a space's, nor relax who edits.
    assert!(
      verified
        .properties
        .check(CALENDAR, SCOPE, Some(GROUP), "Vacation")
        .is_err()
    );
    let mut relaxed = anchor.clone();
    relaxed.properties.edit_rule = CalendarEditRule::Everyone;
    assert!(relaxed.verify(&TestDirectory::with(&[&admin])).is_err());
    let mut moved = anchor;
    moved.properties.scope = SCOPE;
    assert!(moved.verify(&TestDirectory::with(&[&admin])).is_err());
  }

  #[test]
  fn sealed_details_open_only_for_their_calendar() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let sealed = seal_calendar_details(
      SealingKey::Personal(&ring),
      CALENDAR,
      b"{\"name\":\"Sport\"}",
      1,
      &device(),
      &mut OsRng,
    )
    .unwrap();
    assert_eq!(calendar_details_writer(&sealed).unwrap(), writer());
    let opened =
      open_calendar_details(OpeningKeys::Personal(&ring), CALENDAR, &sealed, &device_key()).unwrap();
    assert_eq!(opened.body.expose_secret(), b"{\"name\":\"Sport\"}");
    assert_eq!((opened.version, opened.writer), (1, writer()));
    let mut other = CalendarKeyRing::empty(CalendarId::new(501));
    other.insert(ring.current().unwrap().duplicate()).unwrap();
    assert!(
      open_calendar_details(
        OpeningKeys::Personal(&other),
        CalendarId::new(501),
        &sealed,
        &device_key()
      )
      .is_err()
    );
    // Short and long names fill the same bucket.
    let long = seal_calendar_details(
      SealingKey::Personal(&ring),
      CALENDAR,
      &[b'x'; 100],
      1,
      &device(),
      &mut OsRng,
    )
    .unwrap();
    assert_eq!(long.envelope.len(), sealed.envelope.len());
  }

  /// Review note on sealed details: a removed device that kept the ring key can seal details, but
  /// not as a listed device of the owner: its signature is checked against the key the caller
  /// takes from the owner's signed device list.
  #[test]
  fn sealed_details_signed_by_another_device_fail() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let removed = DeviceKeyPair::generate(OWNER, DeviceId::new(66), &mut OsRng);
    let sealed = seal_calendar_details(
      SealingKey::Personal(&ring),
      CALENDAR,
      b"x",
      2,
      &removed,
      &mut OsRng,
    )
    .unwrap();
    // Claims to be the listed device: the listed key doesn't verify it.
    let mut envelope = SealedDetails::tls_deserialize_exact_bytes(&sealed.envelope).unwrap();
    envelope.writer_device_id = DeviceId::new(10);
    let relabelled = SealedObject {
      envelope: envelope.tls_serialize_detached().unwrap(),
      ..sealed.clone()
    };
    assert!(matches!(
      open_calendar_details(OpeningKeys::Personal(&ring), CALENDAR, &relabelled, &device_key()),
      Err(CalendarCryptoError::InvalidSignature)
    ));
    // Under its own ID it opens only with its own key, which an unlisted device has none of on
    // the owner's list (the caller refuses it).
    assert_eq!(
      calendar_details_writer(&sealed).unwrap().device_id,
      DeviceId::new(66)
    );
  }

  /// Once the calendar is shared, its name is sealed for the group, and neither form passes for the
  /// other.
  #[test]
  fn a_shared_calendars_details_are_sealed_for_its_group() {
    let personal = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let mut group = ContentKeyRing::new(crate::ids::ConversationId::new(9));
    group.rotate(&mut OsRng);
    let key = SealingKey::Team {
      ring: &group,
      epoch: 4,
    };
    let sealed = seal_calendar_details(key, CALENDAR, b"Sport", 3, &device(), &mut OsRng).unwrap();
    assert_eq!(sealed.maybe_epoch, Some(4));
    let opened = open_calendar_details(OpeningKeys::Team(&group), CALENDAR, &sealed, &device_key()).unwrap();
    assert_eq!(opened.body.expose_secret(), b"Sport");
    assert!(
      open_calendar_details(OpeningKeys::Personal(&personal), CALENDAR, &sealed, &device_key()).is_err()
    );
    let elsewhere = CalendarId::new(501);
    assert!(open_calendar_details(OpeningKeys::Team(&group), elsewhere, &sealed, &device_key()).is_err());
    let unmarked = SealedObject {
      maybe_epoch: None,
      ..sealed
    };
    assert!(open_calendar_details(OpeningKeys::Team(&group), CALENDAR, &unmarked, &device_key()).is_err());
  }

  /// Review note on sealed details: a rename can't be rolled back by serving the older details.
  #[test]
  fn older_sealed_details_are_refused() {
    let ring = CalendarKeyRing::generate(CALENDAR, &mut OsRng);
    let old = seal_calendar_details(
      SealingKey::Personal(&ring),
      CALENDAR,
      b"old",
      1,
      &device(),
      &mut OsRng,
    )
    .unwrap();
    let new = seal_calendar_details(
      SealingKey::Personal(&ring),
      CALENDAR,
      b"new",
      2,
      &device(),
      &mut OsRng,
    )
    .unwrap();
    let opened_new =
      open_calendar_details(OpeningKeys::Personal(&ring), CALENDAR, &new, &device_key()).unwrap();
    check_details_version(None, &opened_new).unwrap();
    let opened_old =
      open_calendar_details(OpeningKeys::Personal(&ring), CALENDAR, &old, &device_key()).unwrap();
    assert!(matches!(
      check_details_version(Some(opened_new.version), &opened_old),
      Err(CalendarCryptoError::RolledBack { floor: 2, offered: 1 })
    ));
    check_details_version(Some(2), &opened_new).unwrap();
    // The version is bound: relabelling it breaks the signature.
    let mut envelope = SealedDetails::tls_deserialize_exact_bytes(&old.envelope).unwrap();
    envelope.version = 3;
    let relabelled = SealedObject {
      envelope: envelope.tls_serialize_detached().unwrap(),
      ..old
    };
    assert!(
      open_calendar_details(OpeningKeys::Personal(&ring), CALENDAR, &relabelled, &device_key()).is_err()
    );
  }

  fn sign(member: &TestUser, name: &str, version: u64) -> SignedTeamCalendarAnchor {
    SignedTeamCalendarAnchor::sign(
      TeamCalendarProperties {
        calendar_id: CALENDAR,
        scope: SCOPE,
        edit_rule: CalendarEditRule::Everyone,
        conversation_id: GROUP,
        name_hash: team_calendar_name_hash(name),
        version,
      },
      1,
      &member.device,
      member.certificate.clone(),
    )
    .unwrap()
  }
}

fn device() -> DeviceKeyPair {
  DeviceKeyPair::from_secrets(
    OWNER,
    DeviceId::new(10),
    &SymmetricKey::from_bytes([3; 32]),
    &SymmetricKey::from_bytes([4; 32]),
  )
}

fn device_key() -> DeviceSigningPublicKey {
  device().public_keys().signing_key
}

fn writer() -> Writer {
  Writer {
    user_id: OWNER,
    device_id: DeviceId::new(10),
  }
}

fn basis(based_on_revision: u64) -> WriteBasis {
  WriteBasis {
    based_on_revision,
    synced_revision: based_on_revision,
    protection_counter: 0,
  }
}

fn series_address() -> ObjectAddress {
  ObjectAddress {
    calendar_id: CALENDAR,
    event_id: EVENT,
    maybe_occurrence: None,
  }
}

fn override_address(secret: &SeriesSecret, recurrence_id: &str) -> ObjectAddress {
  ObjectAddress {
    calendar_id: CALENDAR,
    event_id: EVENT,
    maybe_occurrence: Some(OccurrenceKey::derive(secret, CALENDAR, EVENT, recurrence_id).unwrap()),
  }
}

fn seal_series(ring: &CalendarKeyRing, secret: &SeriesSecret, basis: WriteBasis) -> SealedObject {
  seal_object(
    SealingKey::Personal(ring),
    &series_address(),
    CalendarEntryKind::Event,
    writer(),
    basis,
    ObjectContent::Series {
      series_secret: secret,
      body: BODY,
    },
    &device(),
    &mut OsRng,
  )
  .unwrap()
}

fn seal_override(
  ring: &CalendarKeyRing,
  secret: &SeriesSecret,
  address: &ObjectAddress,
  recurrence_id: &str,
) -> SealedObject {
  seal_object(
    SealingKey::Personal(ring),
    address,
    CalendarEntryKind::Event,
    writer(),
    basis(1),
    ObjectContent::Override {
      series_secret: secret,
      recurrence_id,
      body: BODY,
    },
    &device(),
    &mut OsRng,
  )
  .unwrap()
}

fn open_series(ring: &CalendarKeyRing, sealed: &SealedObject) -> Result<OpenedObject, CalendarCryptoError> {
  open_object(
    OpeningKeys::Personal(ring),
    &series_address(),
    CalendarEntryKind::Event,
    writer(),
    sealed,
    &device_key(),
    None,
  )
}

fn open_with_envelope(
  ring: &CalendarKeyRing,
  sealed: &SealedObject,
  envelope: &SealedEnvelope,
) -> Result<OpenedObject, CalendarCryptoError> {
  let changed = SealedObject {
    envelope: envelope.tls_serialize_detached().unwrap(),
    ..sealed.clone()
  };
  open_series(ring, &changed)
}

fn info_based_on(based_on_revision: u64, maybe_epoch: Option<u64>) -> SealInfo {
  SealInfo {
    based_on_revision,
    synced_revision: based_on_revision,
    protection_counter: 0,
    content_key_id: ContentKeyId::from_bytes([0; 16]),
    maybe_epoch,
  }
}
