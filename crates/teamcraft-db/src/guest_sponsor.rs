//! Who is responsible for a space's guests and open guest invitations, and giving them to somebody
//! else (admin.md §3.2.2, issue #212). Never touches an expiry.

use teamcraft_proto::{SpaceId, SpaceRole, UserId};
use time::OffsetDateTime;

use crate::database::Database;
use crate::error::DbError;
use crate::ids::{from_db, from_db_opt, to_db, to_db_all};

/// Handovers are kept this long: for the new sponsor's notice and for recognizing a retry.
const KEPT_DAYS: i32 = 180;

/// What one sponsor is responsible for in one space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSponsorship {
  pub space: SpaceId,
  pub space_name: String,
  /// `None`: guests nobody was ever named for.
  pub maybe_sponsor: Option<UserId>,
  pub guest_count: i64,
  pub invitation_count: i64,
}

/// Whose sponsorships to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SponsorshipsOf {
  Sponsor(UserId),
  /// Everybody who can't look after a guest any more: nobody, or a deactivated or deleted account.
  Gone,
}

/// An active member of a space who isn't a guest, with the roles that decide whether they may
/// sponsor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SponsorCandidate {
  pub user: UserId,
  pub display_name: String,
  pub space_role: SpaceRole,
  pub maybe_instance_role: Option<String>,
}

/// Guests to give to `sponsor`.
#[derive(Debug, Clone)]
pub struct GuestHandoverOrder {
  pub space: SpaceId,
  pub sponsor: UserId,
  /// The role the caller checked: if it changed since, nothing happens.
  pub sponsor_role: SpaceRole,
  pub selection: GuestSelection,
  /// The new sponsor asked for this themself, so there is nothing to tell them.
  pub is_own_doing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestSelection {
  /// Every guest of this sponsor in the space, and the open guest invitations they sent.
  AllOf(Option<UserId>),
  /// These guests, each with the sponsor the caller saw.
  Selected(Vec<(UserId, Option<UserId>)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuestHandover {
  Done {
    /// Changed by this call; a retry changes nothing.
    guests: Vec<UserId>,
    invitation_count: i64,
    /// An earlier handover the new sponsor hasn't seen yet: they were mailed about that one.
    has_unseen: bool,
  },
  /// The new sponsor left, was deactivated or has another role now.
  SponsorNotEligible,
  /// Somebody else was faster, or a guest is gone. Nothing changed.
  Changed,
}

/// What the new sponsor hasn't acknowledged, per space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSponsorship {
  pub space: SpaceId,
  pub space_name: String,
  pub guest_count: i64,
  pub invitation_count: i64,
  pub handed_over_at: OffsetDateTime,
}

impl Database {
  /// Sponsorships by space and sponsor, ordered by space name. Counts what still needs somebody:
  /// active guests whose membership runs, and guest invitations that can still be accepted.
  pub async fn list_guest_sponsorships(
    &self,
    of: SponsorshipsOf,
    limit: i64,
  ) -> Result<Vec<GuestSponsorship>, DbError> {
    let maybe_sponsor = match of {
      SponsorshipsOf::Sponsor(sponsor) => Some(to_db(sponsor)),
      SponsorshipsOf::Gone => None,
    };
    let rows = sqlx::query!(
      r#"SELECT t.space_id AS "space_id!", s.name AS "space_name!", t.sponsor_user_id,
                count(*) FILTER (WHERE t.is_guest) AS "guest_count!",
                count(*) FILTER (WHERE NOT t.is_guest) AS "invitation_count!"
         FROM (
           SELECT m.space_id, m.sponsor_user_id, true AS is_guest
           FROM space_members m
           JOIN users guest ON guest.id = m.user_id AND guest.deactivated_at IS NULL AND guest.deleted_at IS NULL
           WHERE m.role = 'guest' AND (m.expires_at IS NULL OR m.expires_at > now())
           UNION ALL
           SELECT i.space_id, i.sponsor_user_id, false
           FROM invites i
           WHERE i.space_role = 'guest' AND i.accepted_at IS NULL AND (i.expires_at IS NULL OR i.expires_at > now())
         ) t
         JOIN spaces s ON s.id = t.space_id AND s.deleted_at IS NULL
         LEFT JOIN users sponsor ON sponsor.id = t.sponsor_user_id
         WHERE CASE WHEN $1::bigint IS NULL
                    THEN sponsor.id IS NULL OR sponsor.deactivated_at IS NOT NULL OR sponsor.deleted_at IS NOT NULL
                    ELSE t.sponsor_user_id = $1 END
         GROUP BY t.space_id, s.name, t.sponsor_user_id
         ORDER BY s.name, t.space_id, t.sponsor_user_id
         LIMIT $2"#,
      maybe_sponsor,
      limit,
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(GuestSponsorship {
          space: from_db(row.space_id)?,
          space_name: row.space_name,
          maybe_sponsor: from_db_opt(row.sponsor_user_id)?,
          guest_count: row.guest_count,
          invitation_count: row.invitation_count,
        })
      })
      .collect()
  }

  /// The space's active members who aren't guests, by name. With `maybe_user` only that one.
  pub async fn sponsor_candidates(
    &self,
    space: SpaceId,
    maybe_user: Option<UserId>,
  ) -> Result<Vec<SponsorCandidate>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT u.id, u.display_name, u.oidc_role, m.role
         FROM space_members m
         JOIN users u ON u.id = m.user_id
         WHERE m.space_id = $1 AND ($2::bigint IS NULL OR m.user_id = $2)
           AND m.role <> 'guest' AND u.kind = 'member'
           AND u.deactivated_at IS NULL AND u.deleted_at IS NULL
         ORDER BY u.display_name, u.id"#,
      to_db(space),
      maybe_user.map(to_db),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(SponsorCandidate {
          user: from_db(row.id)?,
          display_name: row.display_name,
          space_role: SpaceRole::from(row.role),
          maybe_instance_role: row.oidc_role,
        })
      })
      .collect()
  }

  /// Gives guests, and for a whole sponsor their open guest invitations, to a new sponsor: all of
  /// it or nothing. Handovers of one space run one after the other. A repeated call finds
  /// everything done and says so; one that comes after somebody else's says `Changed`.
  pub async fn hand_over_guests(&self, order: &GuestHandoverOrder) -> Result<GuestHandover, DbError> {
    let mut tx = self.pool().begin().await?;
    // Not `FOR UPDATE`: that would hold up everybody who joins the space meanwhile.
    sqlx::query!(
      "SELECT id FROM spaces WHERE id = $1 FOR NO KEY UPDATE",
      to_db(order.space)
    )
    .fetch_optional(&mut *tx)
    .await?;
    // A deactivation at the same moment waits for this, or is seen here.
    let eligible = sqlx::query!(
      r#"SELECT u.id FROM users u
         JOIN space_members m ON m.user_id = u.id AND m.space_id = $1
         WHERE u.id = $2 AND m.role = $3 AND m.role <> 'guest' AND u.kind = 'member'
           AND u.deactivated_at IS NULL AND u.deleted_at IS NULL
         FOR SHARE OF u, m"#,
      to_db(order.space),
      to_db(order.sponsor),
      order.sponsor_role.as_str(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if eligible.is_none() {
      return Ok(GuestHandover::SponsorNotEligible);
    }

    let maybe_changed = match &order.selection {
      GuestSelection::AllOf(maybe_from) => move_all(&mut tx, order, *maybe_from).await?,
      GuestSelection::Selected(guests) => move_selected(&mut tx, order, guests)
        .await?
        .map(|guests| (guests, 0)),
    };
    let Some((guests, invitation_count)) = maybe_changed else {
      return Ok(GuestHandover::Changed);
    };
    let has_unseen = sqlx::query_scalar!(
      r#"SELECT EXISTS (SELECT 1 FROM guest_sponsor_handovers
                        WHERE sponsor_user_id = $1 AND seen_at IS NULL) AS "has_unseen!""#,
      to_db(order.sponsor),
    )
    .fetch_one(&mut *tx)
    .await?;
    if !guests.is_empty() || invitation_count > 0 {
      record_handover(&mut tx, order, guests.len(), invitation_count).await?;
    }
    tx.commit().await?;
    Ok(GuestHandover::Done {
      guests,
      invitation_count,
      has_unseen,
    })
  }

  /// What `sponsor` was given and hasn't acknowledged, for the spaces they still belong to.
  pub async fn list_new_sponsorships(&self, sponsor: UserId) -> Result<Vec<NewSponsorship>, DbError> {
    let rows = sqlx::query!(
      r#"SELECT h.space_id, s.name AS space_name, sum(h.guest_count)::bigint AS "guest_count!",
                sum(h.invitation_count)::bigint AS "invitation_count!", max(h.created_at) AS "handed_over_at!"
         FROM guest_sponsor_handovers h
         JOIN spaces s ON s.id = h.space_id AND s.deleted_at IS NULL
         JOIN space_members m ON m.space_id = h.space_id AND m.user_id = h.sponsor_user_id
         WHERE h.sponsor_user_id = $1 AND h.seen_at IS NULL
         GROUP BY h.space_id, s.name
         ORDER BY s.name, h.space_id"#,
      to_db(sponsor),
    )
    .fetch_all(self.pool())
    .await?;
    rows
      .into_iter()
      .map(|row| {
        Ok(NewSponsorship {
          space: from_db(row.space_id)?,
          space_name: row.space_name,
          guest_count: row.guest_count,
          invitation_count: row.invitation_count,
          handed_over_at: row.handed_over_at,
        })
      })
      .collect()
  }

  /// The sponsor closed the notice about everything handed over up to `through`; what came later
  /// still stands.
  pub async fn acknowledge_sponsorships(
    &self,
    sponsor: UserId,
    through: OffsetDateTime,
  ) -> Result<bool, DbError> {
    let result = sqlx::query!(
      "UPDATE guest_sponsor_handovers SET seen_at = now()
       WHERE sponsor_user_id = $1 AND seen_at IS NULL AND created_at <= $2",
      to_db(sponsor),
      through,
    )
    .execute(self.pool())
    .await?;
    Ok(result.rows_affected() > 0)
  }
}

/// Everything of one sponsor in the space. `None`: there was nothing left, and it wasn't this very
/// handover that took it.
async fn move_all(
  tx: &mut sqlx::PgConnection,
  order: &GuestHandoverOrder,
  maybe_from: Option<UserId>,
) -> Result<Option<(Vec<UserId>, i64)>, DbError> {
  // The invitations first: one being accepted right now finishes before this goes on, and the
  // guest it made is found below.
  let invitations = sqlx::query_scalar!(
    r#"UPDATE invites SET sponsor_user_id = $3
       WHERE space_id = $1 AND sponsor_user_id = $2 AND space_role = 'guest' AND accepted_at IS NULL
       RETURNING (expires_at IS NULL OR expires_at > now()) AS "is_open!""#,
    to_db(order.space),
    maybe_from.map(to_db),
    to_db(order.sponsor),
  )
  .fetch_all(&mut *tx)
  .await?;
  let guests = sqlx::query_scalar!(
    r#"UPDATE space_members SET sponsor_user_id = $3
       WHERE space_id = $1 AND sponsor_user_id IS NOT DISTINCT FROM $2 AND role = 'guest'
       RETURNING user_id"#,
    to_db(order.space),
    maybe_from.map(to_db),
    to_db(order.sponsor),
  )
  .fetch_all(&mut *tx)
  .await?;
  if guests.is_empty() && invitations.is_empty() {
    let maybe_last = sqlx::query_scalar!(
      r#"SELECT sponsor_user_id FROM guest_sponsor_handovers
         WHERE space_id = $1 AND from_user_id IS NOT DISTINCT FROM $2 AND is_everything
         ORDER BY id DESC LIMIT 1"#,
      to_db(order.space),
      maybe_from.map(to_db),
    )
    .fetch_optional(&mut *tx)
    .await?;
    if maybe_last != Some(to_db(order.sponsor)) {
      return Ok(None);
    }
  }
  let guests = guests.into_iter().map(from_db).collect::<Result<_, _>>()?;
  let open = invitations.into_iter().filter(|is_open| *is_open).count();
  Ok(Some((guests, i64::try_from(open).unwrap_or(i64::MAX))))
}

/// The chosen guests, if each still has the sponsor the caller saw, or the new one already (a
/// retry). Returns those that changed.
async fn move_selected(
  tx: &mut sqlx::PgConnection,
  order: &GuestHandoverOrder,
  selected: &[(UserId, Option<UserId>)],
) -> Result<Option<Vec<UserId>>, DbError> {
  let ids: Vec<UserId> = selected.iter().map(|(guest, _)| *guest).collect();
  let rows = sqlx::query!(
    r#"SELECT user_id, sponsor_user_id FROM space_members
       WHERE space_id = $1 AND user_id = ANY($2) AND role = 'guest'
       ORDER BY user_id FOR UPDATE"#,
    to_db(order.space),
    &to_db_all(&ids),
  )
  .fetch_all(&mut *tx)
  .await?;
  let mut to_change = Vec::new();
  for (guest, maybe_seen) in selected {
    let Some(row) = rows.iter().find(|row| row.user_id == to_db(*guest)) else {
      return Ok(None);
    };
    if row.sponsor_user_id == Some(to_db(order.sponsor)) {
      continue;
    }
    if row.sponsor_user_id != maybe_seen.map(to_db) {
      return Ok(None);
    }
    to_change.push(*guest);
  }
  sqlx::query!(
    "UPDATE space_members SET sponsor_user_id = $3 WHERE space_id = $1 AND user_id = ANY($2)",
    to_db(order.space),
    &to_db_all(&to_change),
    to_db(order.sponsor),
  )
  .execute(&mut *tx)
  .await?;
  Ok(Some(to_change))
}

async fn record_handover(
  tx: &mut sqlx::PgConnection,
  order: &GuestHandoverOrder,
  guest_count: usize,
  invitation_count: i64,
) -> Result<(), DbError> {
  let (is_everything, maybe_from) = match &order.selection {
    GuestSelection::AllOf(maybe_from) => (true, *maybe_from),
    GuestSelection::Selected(_) => (false, None),
  };
  sqlx::query!(
    r#"INSERT INTO guest_sponsor_handovers
         (space_id, sponsor_user_id, is_everything, from_user_id, guest_count, invitation_count, seen_at)
       VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $7 THEN now() END)"#,
    to_db(order.space),
    to_db(order.sponsor),
    is_everything,
    maybe_from.map(to_db),
    i64::try_from(guest_count).unwrap_or(i64::MAX),
    invitation_count,
    order.is_own_doing,
  )
  .execute(&mut *tx)
  .await?;
  sqlx::query!(
    "DELETE FROM guest_sponsor_handovers WHERE created_at < now() - make_interval(days => $1)",
    KEPT_DAYS,
  )
  .execute(&mut *tx)
  .await?;
  Ok(())
}
