use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Mutex;

use jsonwebtoken::errors::ErrorKind;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::Deserialize;
use teamcraft_crypto::dpop::JwkThumbprint;
use teamcraft_proto::Role;

use super::dpop::TokenBinding;
use super::error::AuthError;
use super::jwks::JwksCache;
use super::roles::RoleMapping;

/// Validates OIDC access tokens: signature, issuer, expiry, client binding and role mapping.
pub struct TokenValidator {
  keys: JwksCache,
  roles: RoleMapping,
  options: ValidatorOptions,
  /// Logout tokens seen lately (`jti` -> when), so a captured one cannot be replayed.
  seen_logout_tokens: Mutex<HashMap<String, i64>>,
}

/// A logout token older than this is refused, and its `jti` is remembered this long.
const LOGOUT_TOKEN_MAX_AGE_SECS: i64 = 600;
/// Longest organization label accepted from a token.
const MAX_ORGANIZATION_CHARS: usize = 100;

#[derive(Debug, Clone)]
pub struct ValidatorOptions {
  pub issuer: String,
  pub client_id: String,
  pub algorithms: Vec<Algorithm>,
  pub leeway_secs: u64,
  /// Clients a back-channel logout token may be addressed to (the app client and the server client).
  pub logout_audiences: Vec<String>,
  /// Token claim holding the user's organization, if the server reads one.
  pub maybe_organization_claim: Option<String>,
  /// Top-level token claim with role names, read besides `resource_access.<client_id>.roles`: for
  /// providers that can't nest client roles, such as Dex's `groups` (operations.md, "Demo instance").
  pub maybe_roles_claim: Option<String>,
}

/// What a valid token tells us about the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenIdentity {
  pub issuer: String,
  pub subject: String,
  pub maybe_username: Option<String>,
  pub display_name: String,
  pub maybe_email: Option<String>,
  /// The provider verified the email address (`email_verified` claim).
  pub is_email_verified: bool,
  pub role: Role,
  /// When the provider issued the token (Unix seconds); tokens older than a logout are refused.
  pub issued_at: i64,
  /// When the person signed in at the provider (`auth_time`, else `iat`; Unix seconds). A token
  /// refreshed later keeps it, so sessions from before an account's deletion stay refused.
  pub authenticated_at: i64,
  /// `authenticated_at` is the token's own `iat`, as it has no `auth_time`: a refreshed token then
  /// passes for a new sign-in.
  pub is_sign_in_time_guessed: bool,
  /// The provider's session ID (`sid` claim), if any.
  pub maybe_session_id: Option<String>,
  /// How the user authenticated (`amr` claim) and the assurance level reached (`acr`); used for
  /// the "require MFA" policy.
  pub authentication_methods: Vec<String>,
  pub maybe_acr: Option<String>,
  /// The identity provider vouches for the sign-in; bots and meeting guests are not people at an
  /// identity provider and exempt from sign-in policy.
  pub is_exempt_from_session_policy: bool,
  /// The organization claim of the token (`None`: no claim configured or present).
  pub maybe_organization: Option<String>,
  /// Whether the token is bound to a device's key.
  pub token_binding: TokenBinding,
  /// The token itself, where it comes from the identity provider: its signature is evidence when it
  /// shows a lost role (e2ee.md §3.1.3).
  pub maybe_provider_token: Option<ProviderTokenText>,
  /// The provider's picture of the person (`picture` claim), a URL; imported when the workspace
  /// takes pictures from the provider (issue #2071).
  pub maybe_picture_url: Option<String>,
}

/// A provider's token as it came. Prints as nothing: it is a credential.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderTokenText(std::sync::Arc<str>);

impl ProviderTokenText {
  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl std::fmt::Debug for ProviderTokenText {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("[redacted]")
  }
}

/// Who a back-channel logout token ends sessions of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogoutIdentity {
  pub maybe_subject: Option<String>,
  pub maybe_session_id: Option<String>,
}

#[derive(Deserialize)]
struct AccessClaims {
  sub: String,
  #[serde(default)]
  azp: Option<String>,
  #[serde(default)]
  aud: Option<serde_json::Value>,
  /// `Bearer` for access tokens, or `DPoP` for bound ones; `ID`, `Logout` and `Refresh` tokens must
  /// not be accepted as one.
  #[serde(default)]
  typ: Option<String>,
  /// The key the token is bound to (RFC 9449 §6.1).
  #[serde(default)]
  cnf: Option<Confirmation>,
  #[serde(default)]
  preferred_username: Option<String>,
  #[serde(default)]
  name: Option<String>,
  #[serde(default)]
  email: Option<String>,
  #[serde(default)]
  email_verified: bool,
  /// URL of the person's picture (OIDC standard claim).
  #[serde(default)]
  picture: Option<String>,
  #[serde(default)]
  iat: i64,
  #[serde(default)]
  auth_time: Option<i64>,
  #[serde(default)]
  sid: Option<String>,
  #[serde(default)]
  amr: Vec<String>,
  #[serde(default)]
  acr: Option<String>,
  #[serde(default)]
  resource_access: HashMap<String, ClientAccess>,
  /// Every other claim; the configured organization claim is read from here.
  #[serde(flatten)]
  extra: HashMap<String, serde_json::Value>,
}

const BACKCHANNEL_LOGOUT_EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";

#[derive(Deserialize)]
struct LogoutClaims {
  #[serde(default)]
  sub: Option<String>,
  #[serde(default)]
  sid: Option<String>,
  #[serde(default)]
  iat: i64,
  #[serde(default)]
  jti: Option<String>,
  #[serde(default)]
  nonce: Option<String>,
  #[serde(default)]
  events: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct Confirmation {
  #[serde(default)]
  jkt: Option<String>,
}

#[derive(Deserialize)]
struct ClientAccess {
  #[serde(default)]
  roles: Vec<String>,
}

impl TokenValidator {
  pub fn new(keys: JwksCache, roles: RoleMapping, options: ValidatorOptions) -> Self {
    Self {
      keys,
      roles,
      options,
      seen_logout_tokens: Mutex::new(HashMap::new()),
    }
  }

  /// The issuer tokens must come from.
  /// How long past its expiry a token is still accepted.
  pub fn leeway_secs(&self) -> u64 {
    self.options.leeway_secs
  }

  pub fn issuer(&self) -> &str {
    &self.options.issuer
  }

  /// Parses configured algorithm names such as `RS256`.
  pub fn parse_algorithms(names: &[String]) -> Result<Vec<Algorithm>, String> {
    if names.is_empty() {
      return Err("at least one algorithm is required".into());
    }
    names
      .iter()
      .map(|name| Algorithm::from_str(name).map_err(|_| format!("unsupported algorithm {name:?}")))
      .collect()
  }

  pub async fn validate(&self, token: &str) -> Result<TokenIdentity, AuthError> {
    let header = decode_header(token).map_err(|e| invalid(&e))?;
    let key_id = header
      .kid
      .ok_or_else(|| AuthError::InvalidToken("token has no key ID".into()))?;
    let key = self.keys.key(&key_id).await?;
    self.verify(token, &key)
  }

  /// Validates an OIDC back-channel logout token (OpenID Connect Back-Channel Logout 1.0 §2.4).
  pub async fn validate_logout_token(&self, token: &str) -> Result<LogoutIdentity, AuthError> {
    let header = decode_header(token).map_err(|e| invalid(&e))?;
    let key_id = header
      .kid
      .ok_or_else(|| AuthError::InvalidToken("token has no key ID".into()))?;
    let key = self.keys.key(&key_id).await?;
    self.verify_logout(token, &key)
  }

  fn verify_logout(&self, token: &str, key: &DecodingKey) -> Result<LogoutIdentity, AuthError> {
    let header = decode_header(token).map_err(|e| invalid(&e))?;
    if !self.options.algorithms.contains(&header.alg) {
      return Err(AuthError::InvalidToken(format!(
        "algorithm {:?} is not accepted",
        header.alg
      )));
    }
    let mut validation = Validation::new(header.alg);
    validation.leeway = self.options.leeway_secs;
    validation.set_issuer(&[&self.options.issuer]);
    validation.set_audience(&self.options.logout_audiences);
    validation.set_required_spec_claims(&["iss", "aud"]);
    let claims = decode::<LogoutClaims>(token, key, &validation)
      .map_err(|e| invalid(&e))?
      .claims;

    if claims.iat == 0 || claims.jti.as_deref().is_none_or(str::is_empty) {
      return Err(AuthError::InvalidToken("logout token needs iat and jti".into()));
    }
    // Logout tokens are short-lived by nature: one that is old (or from the future) was kept
    // somewhere it should not have been, and each may be used once.
    let now = i64::try_from(jsonwebtoken::get_current_timestamp()).unwrap_or(i64::MAX);
    let leeway = i64::try_from(self.options.leeway_secs).unwrap_or(0);
    if claims.iat > now.saturating_add(leeway)
      || now.saturating_sub(claims.iat) > LOGOUT_TOKEN_MAX_AGE_SECS + leeway
    {
      return Err(AuthError::InvalidToken("logout token is not recent".into()));
    }
    if let Some(jti) = claims.jti.as_deref() {
      let mut seen = self
        .seen_logout_tokens
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
      seen.retain(|_, at| now.saturating_sub(*at) <= LOGOUT_TOKEN_MAX_AGE_SECS + leeway);
      if seen.insert(jti.to_owned(), now).is_some() {
        return Err(AuthError::InvalidToken("logout token was used already".into()));
      }
    }
    if claims.nonce.is_some() {
      return Err(AuthError::InvalidToken(
        "a logout token must not carry a nonce".into(),
      ));
    }
    if !claims.events.contains_key(BACKCHANNEL_LOGOUT_EVENT) {
      return Err(AuthError::InvalidToken("not a back-channel logout token".into()));
    }
    if claims.sub.is_none() && claims.sid.is_none() {
      return Err(AuthError::InvalidToken(
        "logout token names neither sub nor sid".into(),
      ));
    }
    Ok(LogoutIdentity {
      maybe_subject: claims.sub,
      maybe_session_id: claims.sid,
    })
  }

  /// Everything except fetching the key; separate so it can be tested offline.
  fn verify(&self, token: &str, key: &DecodingKey) -> Result<TokenIdentity, AuthError> {
    let header = decode_header(token).map_err(|e| invalid(&e))?;
    if !self.options.algorithms.contains(&header.alg) {
      return Err(AuthError::InvalidToken(format!(
        "algorithm {:?} is not accepted",
        header.alg
      )));
    }

    let mut validation = Validation::new(header.alg);
    validation.leeway = self.options.leeway_secs;
    validation.validate_nbf = true;
    // The audience of Keycloak access tokens is often "account"; the client binding is checked
    // below against `azp` instead.
    validation.validate_aud = false;
    validation.set_issuer(&[&self.options.issuer]);
    validation.set_required_spec_claims(&["exp", "iss", "sub"]);

    let claims = decode::<AccessClaims>(token, key, &validation)
      .map_err(|e| invalid(&e))?
      .claims;

    // An empty subject would map every such token to one shared account.
    if claims.sub.trim().is_empty() {
      return Err(AuthError::InvalidToken("token has no subject".into()));
    }
    let token_binding = token_binding_of(claims.cnf.as_ref())?;
    let is_bound = matches!(token_binding, TokenBinding::Bound(_));
    if claims.typ.as_deref().is_some_and(|typ| {
      !typ.eq_ignore_ascii_case("Bearer") && !(is_bound && typ.eq_ignore_ascii_case("DPoP"))
    }) {
      return Err(AuthError::InvalidToken("not an access token".into()));
    }
    if !claims.is_issued_to(&self.options.client_id) {
      return Err(AuthError::InvalidToken(
        "token was not issued for this application".into(),
      ));
    }
    let claim_roles = self
      .options
      .maybe_roles_claim
      .as_deref()
      .map(|claim| roles_from(claims.extra.get(claim)))
      .unwrap_or_default();
    let role = self
      .roles
      .resolve(
        claims
          .client_roles(&self.options.client_id)
          .chain(claim_roles.iter().copied()),
      )
      .ok_or(AuthError::NoTeamcraftRole)?;

    let maybe_organization = self
      .options
      .maybe_organization_claim
      .as_deref()
      .and_then(|claim| organization_from(claims.extra.get(claim)));
    let display_name = claims
      .name
      .filter(|name| !name.trim().is_empty())
      .or_else(|| claims.preferred_username.clone())
      .unwrap_or_else(|| claims.sub.clone());
    Ok(TokenIdentity {
      issuer: self.options.issuer.clone(),
      subject: claims.sub,
      maybe_username: claims.preferred_username,
      display_name,
      maybe_email: claims.email,
      is_email_verified: claims.email_verified,
      role,
      issued_at: claims.iat,
      authenticated_at: claims.auth_time.unwrap_or(claims.iat),
      is_sign_in_time_guessed: claims.auth_time.is_none(),
      maybe_session_id: claims.sid,
      authentication_methods: claims.amr,
      maybe_acr: claims.acr,
      is_exempt_from_session_policy: false,
      maybe_organization,
      token_binding,
      maybe_provider_token: Some(ProviderTokenText(token.into())),
      maybe_picture_url: claims.picture.filter(|url| !url.trim().is_empty()),
    })
  }
}

impl AccessClaims {
  /// Only tokens the app's own client asked for count. Another client of the realm gets
  /// `aud: [teamcraft]` once its token carries TeamCraft roles, but its `azp` is its own. Providers
  /// that leave out `azp` for a token with one audience (OIDC Core §2; Dex) name the client as the
  /// sole audience instead; a token for several audiences without `azp` names no party.
  fn is_issued_to(&self, client_id: &str) -> bool {
    match self.azp.as_deref() {
      Some(authorized) => authorized == client_id,
      None => match &self.aud {
        Some(serde_json::Value::String(audience)) => audience == client_id,
        Some(serde_json::Value::Array(audiences)) => {
          matches!(audiences.as_slice(), [serde_json::Value::String(audience)] if audience == client_id)
        },
        _ => false,
      },
    }
  }

  fn client_roles(&self, client_id: &str) -> impl Iterator<Item = &str> {
    self
      .resource_access
      .get(client_id)
      .into_iter()
      .flat_map(|access| access.roles.iter().map(String::as_str))
  }
}

/// What a token's `cnf` claim binds it to. A `cnf` we can't check (no `jkt`, such as a certificate
/// binding, or a thumbprint that isn't one) is refused: taking the token as unbound would throw its
/// binding away.
fn token_binding_of(maybe_confirmation: Option<&Confirmation>) -> Result<TokenBinding, AuthError> {
  let Some(confirmation) = maybe_confirmation else {
    return Ok(TokenBinding::Unbound);
  };
  confirmation
    .jkt
    .as_deref()
    .and_then(|jkt| JwkThumbprint::parse(jkt).ok())
    .map(TokenBinding::Bound)
    .ok_or_else(|| AuthError::InvalidToken("unusable cnf claim".into()))
}

/// Role names out of a claim value: a list of strings, or one string. Anything else names none.
fn roles_from(maybe_value: Option<&serde_json::Value>) -> Vec<&str> {
  match maybe_value {
    Some(serde_json::Value::String(name)) => vec![name.as_str()],
    Some(serde_json::Value::Array(items)) => items.iter().filter_map(serde_json::Value::as_str).collect(),
    _ => Vec::new(),
  }
}

/// The organization out of a claim value: a string, or the first string of a list. Blank values
/// and over-long ones count as absent (a label, not data to shorten).
fn organization_from(maybe_value: Option<&serde_json::Value>) -> Option<String> {
  let text = match maybe_value? {
    serde_json::Value::String(text) => text.as_str(),
    serde_json::Value::Array(items) => items.first()?.as_str()?,
    _ => return None,
  };
  let text = text.trim();
  (!text.is_empty()
    && text.chars().count() <= MAX_ORGANIZATION_CHARS
    && !text.chars().any(|c| c.is_control() || is_format_char(c)))
  .then(|| text.to_owned())
}

/// Invisible and direction-changing characters (Unicode category Cf and the like): zero-width
/// spaces, bidi overrides and isolates, joiners, the byte order mark, tag characters. They can make
/// one organization look like another or reorder the text around the badge.
fn is_format_char(c: char) -> bool {
  matches!(
    c,
    '\u{00AD}'
      | '\u{061C}'
      | '\u{180E}'
      | '\u{200B}'..='\u{200F}'
      | '\u{202A}'..='\u{202E}'
      | '\u{2060}'..='\u{206F}'
      | '\u{FEFF}'
      | '\u{FFF9}'..='\u{FFFB}'
      | '\u{E0000}'..='\u{E007F}'
  )
}

/// Maps library errors to messages that tell the client what is wrong without leaking internals.
fn invalid(error: &jsonwebtoken::errors::Error) -> AuthError {
  let reason = match error.kind() {
    ErrorKind::ExpiredSignature => return AuthError::Expired("token expired".into()),
    ErrorKind::ImmatureSignature => "token is not valid yet",
    ErrorKind::InvalidSignature => "bad signature",
    ErrorKind::InvalidIssuer => "wrong issuer",
    ErrorKind::MissingRequiredClaim(_) => "missing required claim",
    ErrorKind::InvalidAlgorithm => "algorithm not accepted",
    _ => "malformed token",
  };
  AuthError::InvalidToken(reason.into())
}

#[cfg(test)]
mod tests {
  use std::time::Duration;

  use jsonwebtoken::{EncodingKey, Header, encode};
  use serde_json::{Value, json};

  use super::*;
  use crate::auth::jwks::{BoxFuture, JwkSource, JwksCacheOptions};
  use crate::auth::test_keys::{TEST_KEY_ID, TEST_PRIVATE_KEY_PEM, TEST_PUBLIC_KEY_PEM};
  use crate::config::RoleNames;

  const ISSUER: &str = "https://auth.example.com/realms/company";
  const CLIENT: &str = "teamcraft";

  #[test]
  fn accepts_valid_token_and_maps_highest_role() {
    let token = sign(&claims(
      json!({"resource_access": {CLIENT: {"roles": ["guest", "admin"]}}}),
    ));
    let identity = validator().verify(&token, &public_key()).unwrap();
    assert_eq!(identity.role, Role::Admin);
    assert_eq!(identity.subject, "user-1");
    assert_eq!(identity.display_name, "Alice Example");
    assert_eq!(identity.maybe_username.as_deref(), Some("alice"));
    assert_eq!(identity.maybe_email.as_deref(), Some("alice@example.com"));
    assert!(identity.is_email_verified);
  }

  #[test]
  fn a_token_without_auth_time_guesses_the_sign_in_time() {
    let sign_in_of = |overrides: Value| {
      let token = sign(&claims(overrides));
      let identity = validator().verify(&token, &public_key()).unwrap();
      let is_issue_time = identity.authenticated_at == identity.issued_at;
      (is_issue_time, identity.is_sign_in_time_guessed)
    };
    assert_eq!(sign_in_of(json!({"auth_time": 1_000})), (false, false));
    assert_eq!(sign_in_of(json!({"auth_time": null})), (true, true));
  }

  #[test]
  fn unverified_email_is_flagged() {
    let token = sign(&claims(json!({"email_verified": false})));
    assert!(
      !validator()
        .verify(&token, &public_key())
        .unwrap()
        .is_email_verified
    );
    let token = sign(&claims(json!({"email_verified": null, "email": null})));
    let identity = validator().verify(&token, &public_key()).unwrap();
    assert_eq!((identity.maybe_email, identity.is_email_verified), (None, false));
  }

  #[test]
  fn rejects_users_without_teamcraft_role() {
    let token = sign(&claims(
      json!({"resource_access": {CLIENT: {"roles": ["offline_access"]}}}),
    ));
    assert!(matches!(
      validator().verify(&token, &public_key()),
      Err(AuthError::NoTeamcraftRole)
    ));
    // Roles of other clients do not count.
    let token = sign(&claims(
      json!({"resource_access": {"other-app": {"roles": ["owner"]}}}),
    ));
    assert!(matches!(
      validator().verify(&token, &public_key()),
      Err(AuthError::NoTeamcraftRole)
    ));
    let token = sign(&claims(json!({"resource_access": null})));
    assert!(validator().verify(&token, &public_key()).is_err());
  }

  #[test]
  fn rejects_expired_token_beyond_leeway() {
    let token = sign(&claims(json!({"exp": now() - 3600})));
    assert_invalid(validator().verify(&token, &public_key()), "token expired");
  }

  #[test]
  fn rejects_wrong_issuer() {
    let token = sign(&claims(json!({"iss": "https://evil.example.com/realms/company"})));
    assert_invalid(validator().verify(&token, &public_key()), "wrong issuer");
  }

  #[test]
  fn rejects_token_issued_to_another_client() {
    let token = sign(&claims(json!({"azp": "other-app", "aud": "account"})));
    assert!(matches!(
      validator().verify(&token, &public_key()),
      Err(AuthError::InvalidToken(_))
    ));
  }

  #[test]
  fn a_token_of_another_client_is_refused_even_if_this_one_is_in_its_audience() {
    let token = sign(&claims(json!({"azp": "other-app", "aud": ["account", CLIENT]})));
    assert!(validator().verify(&token, &public_key()).is_err());
    let token = sign(&claims(json!({"azp": null, "aud": ["account", CLIENT]})));
    assert!(validator().verify(&token, &public_key()).is_err());
  }

  mod plain_oidc {
    use super::*;

    #[test]
    fn a_token_without_azp_counts_when_this_client_is_its_only_audience() {
      for aud in [json!(CLIENT), json!([CLIENT])] {
        let token = sign(&claims(json!({"azp": null, "aud": aud})));
        assert_eq!(
          validator().verify(&token, &public_key()).unwrap().role,
          Role::Member
        );
      }
      for aud in [json!("other-app"), json!(["other-app"]), json!([]), json!(null)] {
        let token = sign(&claims(json!({"azp": null, "aud": aud})));
        assert_invalid(
          validator().verify(&token, &public_key()),
          "token was not issued for this application",
        );
      }
    }

    #[test]
    fn roles_are_read_from_the_configured_claim() {
      let validator = validator_with(dex_options(), RoleNames::default());
      let token = sign(&dex_claims(json!(["team-a", "owner"])));
      assert_eq!(validator.verify(&token, &public_key()).unwrap().role, Role::Owner);
      let token = sign(&dex_claims(json!("guest")));
      assert_eq!(validator.verify(&token, &public_key()).unwrap().role, Role::Guest);
      // Client roles still count, the highest role wins.
      let mut both = dex_claims(json!(["member"]));
      both["resource_access"] = json!({CLIENT: {"roles": ["admin"]}});
      assert_eq!(
        validator.verify(&sign(&both), &public_key()).unwrap().role,
        Role::Admin
      );
    }

    #[test]
    fn a_claim_without_teamcraft_roles_or_of_another_shape_names_none() {
      let validator = validator_with(dex_options(), RoleNames::default());
      for groups in [json!(["team-a"]), json!({"owner": true}), json!(7), json!(null)] {
        let token = sign(&dex_claims(groups.clone()));
        assert!(
          matches!(
            validator.verify(&token, &public_key()),
            Err(AuthError::NoTeamcraftRole)
          ),
          "{groups}"
        );
      }
    }

    #[test]
    fn the_claim_is_ignored_unless_configured() {
      let token = sign(&dex_claims(json!(["owner"])));
      assert!(matches!(
        validator().verify(&token, &public_key()),
        Err(AuthError::NoTeamcraftRole)
      ));
    }

    fn dex_options() -> ValidatorOptions {
      ValidatorOptions {
        maybe_roles_claim: Some("groups".into()),
        ..options()
      }
    }

    /// A token as Dex issues it: no `azp`, the client as the audience, roles in `groups`.
    fn dex_claims(groups: Value) -> Value {
      claims(json!({"azp": null, "aud": CLIENT, "resource_access": null, "groups": groups}))
    }
  }

  #[test]
  fn id_logout_and_refresh_tokens_are_not_access_tokens() {
    for typ in ["ID", "Logout", "Refresh", "Offline", "id"] {
      let token = sign(&claims(json!({"typ": typ})));
      assert!(validator().verify(&token, &public_key()).is_err(), "{typ}");
    }
    for typ in [json!("Bearer"), json!("bearer"), json!(null)] {
      let token = sign(&claims(json!({"typ": typ})));
      assert!(validator().verify(&token, &public_key()).is_ok(), "{typ}");
    }
  }

  mod token_binding {
    use super::*;

    const JKT: &str = "0ZcOCORZNYy-DWpqq30jZyJGHTN0d2HglBV3uiguA4I";

    #[test]
    fn a_token_without_cnf_is_unbound() {
      let token = sign(&claims(json!({})));
      assert_eq!(
        validator().verify(&token, &public_key()).unwrap().token_binding,
        TokenBinding::Unbound
      );
    }

    #[test]
    fn cnf_jkt_binds_the_token_with_either_typ() {
      for typ in ["Bearer", "DPoP", "dpop"] {
        let token = sign(&claims(json!({"typ": typ, "cnf": {"jkt": JKT}})));
        assert_eq!(
          validator().verify(&token, &public_key()).unwrap().token_binding,
          TokenBinding::Bound(JwkThumbprint::parse(JKT).unwrap()),
          "{typ}"
        );
      }
    }

    #[test]
    fn typ_dpop_without_a_binding_is_no_access_token() {
      let token = sign(&claims(json!({"typ": "DPoP"})));
      assert_invalid(validator().verify(&token, &public_key()), "not an access token");
    }

    #[test]
    fn a_binding_we_cannot_check_is_refused_not_ignored() {
      for cnf in [
        json!({}),
        json!({"x5t#S256": "abc"}),
        json!({"jkt": "short"}),
        json!({"jkt": null}),
      ] {
        let token = sign(&claims(json!({"cnf": cnf})));
        assert_invalid(validator().verify(&token, &public_key()), "unusable cnf claim");
      }
      let token = sign(&claims(json!({"cnf": "text"})));
      assert_invalid(validator().verify(&token, &public_key()), "malformed token");
    }
  }

  #[test]
  fn rejects_tampered_payload() {
    let token = sign(&claims(
      json!({"resource_access": {CLIENT: {"roles": ["guest"]}}}),
    ));
    let forged = sign_parts_swapped(
      &token,
      &claims(json!({"resource_access": {CLIENT: {"roles": ["owner"]}}})),
    );
    assert_invalid(validator().verify(&forged, &public_key()), "bad signature");
  }

  #[test]
  fn rejects_unaccepted_algorithm() {
    let options = ValidatorOptions {
      algorithms: vec![Algorithm::ES256],
      ..options()
    };
    let validator = validator_with(options, RoleNames::default());
    let token = sign(&claims(json!({})));
    assert!(matches!(
      validator.verify(&token, &public_key()),
      Err(AuthError::InvalidToken(_))
    ));
  }

  #[test]
  fn rejects_hmac_token_signed_with_public_key_material() {
    // Classic algorithm confusion: HS256 token "signed" with the public key must not pass.
    let header = Header::new(Algorithm::HS256);
    let token = encode(
      &header,
      &claims(json!({})),
      &EncodingKey::from_secret(TEST_PUBLIC_KEY_PEM.as_bytes()).unwrap(),
    )
    .unwrap();
    assert!(validator().verify(&token, &public_key()).is_err());
  }

  #[test]
  fn rejects_tokens_that_are_not_valid_yet() {
    let token = sign(&claims(json!({"nbf": now() + 3600})));
    assert!(validator().verify(&token, &public_key()).is_err());
  }

  #[test]
  fn rejects_tokens_without_subject_or_expiry() {
    for missing in ["sub", "exp", "iss"] {
      let token = sign(&claims(json!({ missing: null })));
      assert!(
        validator().verify(&token, &public_key()).is_err(),
        "without {missing}"
      );
    }
    let token = sign(&claims(json!({"sub": ""})));
    assert!(
      validator().verify(&token, &public_key()).is_err(),
      "empty subject"
    );
  }

  #[test]
  fn rejects_unsigned_tokens_with_alg_none() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT","kid":"test-key"}"#);
    let payload = URL_SAFE_NO_PAD.encode(claims(json!({})).to_string());
    for token in [format!("{header}.{payload}."), format!("{header}.{payload}.AAAA")] {
      assert!(validator().verify(&token, &public_key()).is_err());
    }
  }

  #[test]
  fn rejects_a_token_signed_by_another_key_even_with_a_known_key_id() {
    let other = EncodingKey::from_secret(b"another key").unwrap();
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(TEST_KEY_ID.into());
    let token = encode(&header, &claims(json!({})), &other).unwrap();
    assert!(validator().verify(&token, &public_key()).is_err());
  }

  #[test]
  fn rejects_garbage() {
    assert!(validator().verify("not-a-jwt", &public_key()).is_err());
    assert!(validator().verify("", &public_key()).is_err());
    assert!(validator().verify("a.b.c", &public_key()).is_err());
  }

  #[test]
  fn display_name_falls_back_to_username_then_subject() {
    let token = sign(&claims(json!({"name": null})));
    assert_eq!(
      validator().verify(&token, &public_key()).unwrap().display_name,
      "alice"
    );
    let token = sign(&claims(json!({"name": null, "preferred_username": null})));
    assert_eq!(
      validator().verify(&token, &public_key()).unwrap().display_name,
      "user-1"
    );
  }

  #[test]
  fn custom_role_names_apply() {
    let names = RoleNames {
      guest: "external".into(),
      ..RoleNames::default()
    };
    let validator = validator_with(options(), names);
    let token = sign(&claims(
      json!({"resource_access": {CLIENT: {"roles": ["external"]}}}),
    ));
    assert_eq!(validator.verify(&token, &public_key()).unwrap().role, Role::Guest);
  }

  #[tokio::test]
  async fn validate_requires_a_key_id() {
    let header = Header::new(Algorithm::RS256);
    let key = EncodingKey::from_rsa_pem(TEST_PRIVATE_KEY_PEM.as_bytes()).unwrap();
    let token = encode(&header, &claims(json!({})), &key).unwrap();
    assert!(matches!(
      validator().validate(&token).await,
      Err(AuthError::InvalidToken(_))
    ));
  }

  #[test]
  fn a_logout_token_works_once_and_only_while_it_is_recent() {
    let validator = validator();
    let token = sign(&logout_claims(json!({"jti": "once"})));
    assert!(validator.verify_logout(&token, &public_key()).is_ok());
    assert_invalid(
      validator.verify_logout(&token, &public_key()),
      "logout token was used already",
    );
    // Another token with another jti is fine.
    let other = sign(&logout_claims(json!({"jti": "twice"})));
    assert!(validator.verify_logout(&other, &public_key()).is_ok());
    for iat in [now() - 3600, now() + 3600] {
      let stale = sign(&logout_claims(json!({"jti": format!("t{iat}"), "iat": iat})));
      assert_invalid(
        validator.verify_logout(&stale, &public_key()),
        "logout token is not recent",
      );
    }
  }

  fn logout_claims(overrides: Value) -> Value {
    let mut claims = json!({
      "iss": ISSUER,
      "aud": CLIENT,
      "iat": now(),
      "jti": "logout-1",
      "sub": "user-1",
      "events": {"http://schemas.openid.net/event/backchannel-logout": {}},
    });
    if let (Some(base), Some(extra)) = (claims.as_object_mut(), overrides.as_object()) {
      for (key, value) in extra {
        if value.is_null() {
          base.remove(key);
        } else {
          base.insert(key.clone(), value.clone());
        }
      }
    }
    claims
  }

  #[test]
  fn accepts_a_valid_logout_token_for_a_subject_or_a_session() {
    let by_sub = validator()
      .verify_logout(&sign(&logout_claims(json!({}))), &public_key())
      .unwrap();
    assert_eq!(
      by_sub,
      LogoutIdentity {
        maybe_subject: Some("user-1".into()),
        maybe_session_id: None
      }
    );
    let by_sid = sign(&logout_claims(
      json!({"sub": null, "sid": "s-1", "aud": "teamcraft-server"}),
    ));
    let identity = validator().verify_logout(&by_sid, &public_key()).unwrap();
    assert_eq!(
      (identity.maybe_subject, identity.maybe_session_id.as_deref()),
      (None, Some("s-1"))
    );
  }

  #[test]
  fn rejects_logout_tokens_that_break_the_spec() {
    for overrides in [
      json!({"nonce": "x"}),
      json!({"events": {}}),
      json!({"events": {"http://schemas.openid.net/event/other": {}}}),
      json!({"sub": null}),
      json!({"jti": null}),
      json!({"iat": null}),
      json!({"aud": "some-other-client"}),
      json!({"iss": "https://evil.example.com/realms/company"}),
    ] {
      let token = sign(&logout_claims(overrides.clone()));
      assert!(
        validator().verify_logout(&token, &public_key()).is_err(),
        "{overrides}"
      );
    }
  }

  #[test]
  fn an_access_token_is_not_a_logout_token() {
    let token = sign(&claims(json!({})));
    assert!(validator().verify_logout(&token, &public_key()).is_err());
  }

  #[test]
  fn access_tokens_carry_issue_time_and_session() {
    let token = sign(&claims(json!({"iat": 1_800_000_000, "sid": "s-9"})));
    let identity = validator().verify(&token, &public_key()).unwrap();
    assert_eq!(
      (identity.issued_at, identity.maybe_session_id.as_deref()),
      (1_800_000_000, Some("s-9"))
    );
  }

  #[test]
  fn parses_algorithm_names() {
    assert_eq!(
      TokenValidator::parse_algorithms(&["RS256".into(), "EdDSA".into()])
        .unwrap()
        .len(),
      2
    );
    assert!(TokenValidator::parse_algorithms(&["none".into()]).is_err());
    assert!(TokenValidator::parse_algorithms(&[]).is_err());
  }

  #[test]
  fn the_organization_claim_is_a_short_plain_string_or_the_first_of_a_list() {
    let some = |value: Value| organization_from(Some(&value));
    assert_eq!(some(json!("Brand A")).as_deref(), Some("Brand A"));
    assert_eq!(some(json!(["  Brand B ", "Other"])).as_deref(), Some("Brand B"));
    for bad in [
      json!(""),
      json!("   "),
      json!([]),
      json!([1]),
      json!({"a": 1}),
      json!(5),
      json!("a\nb"),
      json!("x".repeat(101)),
      json!("Brand\u{202E}A"),
      json!("Br\u{200B}and"),
      json!("\u{FEFF}Brand"),
      json!("Br\u{2066}and"),
    ] {
      assert_eq!(some(bad.clone()), None, "{bad}");
    }
    assert_eq!(organization_from(None), None);
  }

  fn assert_invalid<T: std::fmt::Debug>(result: Result<T, AuthError>, expected: &str) {
    match result {
      Err(AuthError::InvalidToken(reason) | AuthError::Expired(reason)) => assert_eq!(reason, expected),
      other => panic!("expected invalid token ({expected}), got {other:?}"),
    }
  }

  fn options() -> ValidatorOptions {
    ValidatorOptions {
      issuer: ISSUER.into(),
      client_id: CLIENT.into(),
      algorithms: vec![Algorithm::RS256],
      leeway_secs: 30,
      logout_audiences: vec![CLIENT.into(), "teamcraft-server".into()],
      maybe_organization_claim: None,
      maybe_roles_claim: None,
    }
  }

  fn validator() -> TokenValidator {
    validator_with(options(), RoleNames::default())
  }

  fn validator_with(options: ValidatorOptions, names: RoleNames) -> TokenValidator {
    let cache = JwksCache::new(
      Box::new(NoKeys),
      JwksCacheOptions {
        ttl: Duration::from_secs(60),
        min_refresh_interval: Duration::from_secs(1),
      },
    );
    TokenValidator::new(cache, RoleMapping::new(names), options)
  }

  struct NoKeys;

  impl JwkSource for NoKeys {
    fn fetch(&self) -> BoxFuture<'_, Result<jsonwebtoken::jwk::JwkSet, AuthError>> {
      Box::pin(async { Err(AuthError::KeysUnavailable("no network in tests".into())) })
    }
  }

  fn public_key() -> DecodingKey {
    DecodingKey::from_rsa_pem(TEST_PUBLIC_KEY_PEM.as_bytes()).unwrap()
  }

  fn now() -> i64 {
    i64::try_from(jsonwebtoken::get_current_timestamp()).unwrap()
  }

  /// A valid claim set; `overrides` replaces or (with `null`) removes top-level claims.
  fn claims(overrides: Value) -> Value {
    let mut claims = json!({
      "iss": ISSUER,
      "sub": "user-1",
      "azp": CLIENT,
      "aud": "account",
      "exp": now() + 300,
      "preferred_username": "alice",
      "name": "Alice Example",
      "email": "alice@example.com",
      "email_verified": true,
      "resource_access": {CLIENT: {"roles": ["member"]}},
    });
    if let (Some(base), Some(extra)) = (claims.as_object_mut(), overrides.as_object()) {
      for (key, value) in extra {
        if value.is_null() {
          base.remove(key);
        } else {
          base.insert(key.clone(), value.clone());
        }
      }
    }
    claims
  }

  fn sign(claims: &Value) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(TEST_KEY_ID.into());
    let key = EncodingKey::from_rsa_pem(TEST_PRIVATE_KEY_PEM.as_bytes()).unwrap();
    encode(&header, claims, &key).unwrap()
  }

  /// Header and signature of `token` with the payload of a differently signed token.
  fn sign_parts_swapped(token: &str, other_claims: &Value) -> String {
    let other = sign(other_claims);
    let parts: Vec<&str> = token.split('.').collect();
    let other_parts: Vec<&str> = other.split('.').collect();
    format!("{}.{}.{}", parts[0], other_parts[1], parts[2])
  }
}
