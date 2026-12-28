//! What the page does when the server refused the access token its core sent (#2835).

use super::{AuthError, Authenticator};

/// The session's access token. If that is still the one the server refused, the session asks the
/// provider for new tokens first: by the page's clock the refused one may look fresh.
pub(crate) async fn token_other_than(
  auth: &dyn Authenticator,
  maybe_refused: Option<String>,
) -> Result<String, AuthError> {
  let token = auth.access_token().await?;
  if maybe_refused.as_ref() != Some(&token) {
    return Ok(token);
  }
  // Renews the access token with it.
  auth.refresh_id_token().await;
  auth.access_token().await
}

#[cfg(test)]
mod tests {
  use std::cell::Cell;

  use futures_util::FutureExt as _;

  use super::*;
  use crate::auth::{ApiMethod, ApiResponse, LocalFuture, SignInLook};

  #[test]
  fn a_refused_token_is_renewed_although_it_looks_fresh() {
    let session = FakeSession::default();
    assert_eq!(ask(&session, Some("token-0")), "token-1");
    assert_eq!(session.renewals.get(), 1);
  }

  #[test]
  fn a_token_renewed_meanwhile_is_used_as_it_is() {
    let session = FakeSession::default();
    assert_eq!(ask(&session, Some("older")), "token-0");
    assert_eq!(ask(&session, None), "token-0");
    assert_eq!(session.renewals.get(), 0);
  }

  fn ask(session: &FakeSession, maybe_refused: Option<&str>) -> String {
    token_other_than(session, maybe_refused.map(str::to_owned))
      .now_or_never()
      .expect("nothing here waits")
      .expect("a token")
  }

  /// A session whose token carries the number of renewals.
  #[derive(Default)]
  struct FakeSession {
    renewals: Cell<u32>,
  }

  impl Authenticator for FakeSession {
    fn restore(&self) -> LocalFuture<'_, Result<bool, AuthError>> {
      Box::pin(async { Ok(true) })
    }

    fn login(&self, _look: SignInLook) -> LocalFuture<'_, Result<(), AuthError>> {
      Box::pin(async { Ok(()) })
    }

    fn logout(&self) -> LocalFuture<'_, Result<(), AuthError>> {
      Box::pin(async { Ok(()) })
    }

    fn access_token(&self) -> LocalFuture<'_, Result<String, AuthError>> {
      Box::pin(async { Ok(format!("token-{}", self.renewals.get())) })
    }

    fn refresh_id_token(&self) -> LocalFuture<'_, ()> {
      Box::pin(async { self.renewals.set(self.renewals.get() + 1) })
    }

    fn api_request(
      &self,
      _method: ApiMethod,
      _path: &str,
      _maybe_body: Option<String>,
    ) -> LocalFuture<'_, Result<ApiResponse, AuthError>> {
      Box::pin(async {
        Ok(ApiResponse {
          status: 200,
          body: String::new(),
        })
      })
    }
  }
}
