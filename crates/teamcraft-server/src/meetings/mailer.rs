//! Invitation e-mail (iMIP, RFC 6047): `multipart/alternative` with the plain text, the HTML body
//! (where the mail has one) and the calendar object as `text/calendar; method=...`, in that order,
//! as the large calendar vendors send it, so every mail client shows the invitation with
//! accept/decline buttons (docs/meetings.md, "Invitations from your own mail").

use std::time::Duration;

use lettre::message::header::{ContentTransferEncoding, ContentType};
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use secrecy::ExposeSecret;

use super::ical::Method;
use crate::auth::BoxFuture;
use crate::config::{SmtpConfig, SmtpSecurity};

/// One e-mail to one invitee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMail {
  pub to_address: String,
  pub maybe_to_name: Option<String>,
  pub subject: String,
  pub text: String,
  pub method: Method,
  /// The VCALENDAR object (CRLF line endings); empty for a plain text message.
  pub ics: String,
  /// The HTML body next to `text` (same content), for invitations and reminders.
  pub maybe_html: Option<String>,
  /// Sender name and address of the recipient's brand; unset parts come from the mail server's
  /// configuration.
  pub maybe_from_name: Option<String>,
  pub maybe_from_address: Option<String>,
}

impl OutgoingMail {
  /// Sends the mail as `brand` (its sender name and address, where it has them).
  #[must_use]
  pub fn as_brand(mut self, brand: &crate::brand::Brand) -> Self {
    self.maybe_from_name.clone_from(&brand.mail.maybe_sender_name);
    self.maybe_from_address.clone_from(&brand.mail.maybe_from_address);
    self
  }
}

/// Sends invitation e-mail.
pub trait Mailer: Send + Sync {
  fn send<'a>(&'a self, mail: &'a OutgoingMail) -> BoxFuture<'a, Result<(), MailError>>;

  /// Sends also while the server is left alone after an outage
  /// ([`crate::runtime::mail_status::MailTransport`]): a test mail always asks the server.
  fn attempt<'a>(&'a self, mail: &'a OutgoingMail) -> BoxFuture<'a, Result<(), MailError>> {
    self.send(mail)
  }
}

#[derive(Debug, thiserror::Error)]
pub enum MailError {
  #[error("the mail could not be built: {0}")]
  Build(String),
  #[error("the mail server refused or could not be reached: {0}")]
  Send(String),
  /// No conversation with the mail server came about: it did not answer, or the connection or TLS
  /// failed. Unlike a refusal of one address, the next mail would most likely fare the same.
  #[error("the mail server could not be reached: {0}")]
  Unreachable(String),
  /// A mail server that was just unreachable gets a moment before it is tried again
  /// ([`crate::runtime::mail_status::MailTransport`]).
  #[error("the mail server could not be reached a moment ago and is not tried again yet")]
  Paused,
}

/// SMTP through `lettre` with rustls.
pub struct SmtpMailer {
  transport: AsyncSmtpTransport<Tokio1Executor>,
  from: Mailbox,
}

impl SmtpMailer {
  pub fn new(config: &SmtpConfig) -> Result<Self, MailError> {
    let tls =
      |host: &str| TlsParameters::new(host.to_owned()).map_err(|error| MailError::Build(error.to_string()));
    let mut builder = match config.security {
      SmtpSecurity::StartTls => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host)
        .tls(Tls::Required(tls(&config.host)?)),
      SmtpSecurity::Tls => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host)
        .tls(Tls::Wrapper(tls(&config.host)?)),
      SmtpSecurity::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host),
    }
    .port(config.port)
    .timeout(Some(Duration::from_secs(config.timeout_secs)));
    if let (Some(username), Some(password)) = (&config.username, &config.password) {
      builder = builder.credentials(Credentials::new(
        username.clone(),
        password.expose_secret().to_owned(),
      ));
    }
    let from = mailbox(&config.from_address, config.from_name.as_deref())?;
    Ok(Self {
      transport: builder.build(),
      from,
    })
  }
}

impl Mailer for SmtpMailer {
  fn send<'a>(&'a self, mail: &'a OutgoingMail) -> BoxFuture<'a, Result<(), MailError>> {
    Box::pin(async move {
      let message = build_message(&self.from, mail)?;
      self.transport.send(message).await.map(|_| ()).map_err(|error| {
        if error.is_permanent() || error.is_transient() {
          MailError::Send(error.to_string())
        } else {
          MailError::Unreachable(error.to_string())
        }
      })
    })
  }
}

/// The message for one mail: plain text alone, or `multipart/alternative` with the HTML body and,
/// for an invitation, the calendar object (RFC 6047).
fn build_message(default_from: &Mailbox, mail: &OutgoingMail) -> Result<Message, MailError> {
  let from = sender(default_from, mail)?;
  let builder = Message::builder()
    .from(from)
    .to(mailbox(&mail.to_address, mail.maybe_to_name.as_deref())?)
    .subject(mail.subject.clone());
  if mail.ics.is_empty() && mail.maybe_html.is_none() {
    return builder
      .body(mail.text.clone())
      .map_err(|error| MailError::Build(error.to_string()));
  }
  let mut body = MultiPart::alternative().singlepart(
    SinglePart::builder()
      .header(ContentType::TEXT_PLAIN)
      .header(ContentTransferEncoding::QuotedPrintable)
      .body(mail.text.clone()),
  );
  if let Some(html) = &mail.maybe_html {
    body = body.singlepart(
      SinglePart::builder()
        .header(ContentType::TEXT_HTML)
        .header(ContentTransferEncoding::QuotedPrintable)
        .body(html.clone()),
    );
  }
  if !mail.ics.is_empty() {
    let method = match mail.method {
      Method::Request => "REQUEST",
      Method::Cancel => "CANCEL",
    };
    let calendar_type = ContentType::parse(&format!("text/calendar; charset=UTF-8; method={method}"))
      .map_err(|error| MailError::Build(error.to_string()))?;
    body = body.singlepart(
      SinglePart::builder()
        .header(calendar_type)
        .header(ContentTransferEncoding::Base64)
        .body(mail.ics.clone()),
    );
  }
  builder
    .multipart(body)
    .map_err(|error| MailError::Build(error.to_string()))
}

/// The `From` mailbox: the server's, with the brand's name and address where the mail has them.
fn sender(default_from: &Mailbox, mail: &OutgoingMail) -> Result<Mailbox, MailError> {
  if mail.maybe_from_name.is_none() && mail.maybe_from_address.is_none() {
    return Ok(default_from.clone());
  }
  let name = mail.maybe_from_name.clone().or_else(|| default_from.name.clone());
  match &mail.maybe_from_address {
    Some(address) => mailbox(address, name.as_deref()),
    None => Ok(Mailbox::new(name, default_from.email.clone())),
  }
}

fn mailbox(address: &str, maybe_name: Option<&str>) -> Result<Mailbox, MailError> {
  let address = address
    .parse()
    .map_err(|error: lettre::address::AddressError| MailError::Build(error.to_string()))?;
  Ok(Mailbox::new(maybe_name.map(str::to_owned), address))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_message_is_text_html_and_calendar_alternatives_in_that_order() {
    let from = mailbox("meetings@example.com", Some("TeamCraft")).unwrap();
    let mail = OutgoingMail {
      to_address: "gus@example.org".into(),
      maybe_to_name: Some("Gus Guest".into()),
      subject: "Invitation: Sprint review".into(),
      text: "Join soon".into(),
      method: Method::Request,
      ics: "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nEND:VCALENDAR\r\n".into(),
      maybe_html: Some("<p>Join soon</p>".into()),
      maybe_from_name: None,
      maybe_from_address: None,
    };

    let message = build_message(&from, &mail).unwrap();
    let raw = String::from_utf8(message.formatted()).unwrap();

    assert!(raw.contains("Subject: Invitation: Sprint review"), "{raw}");
    assert!(
      raw.contains("To: \"Gus Guest\" <gus@example.org>") || raw.contains("To: Gus Guest <gus@example.org>")
    );
    assert!(raw.contains("multipart/alternative") && !raw.contains("multipart/mixed"));
    let plain = raw.find("text/plain").expect("plain part");
    let html = raw.find("text/html").expect("html part");
    let calendar = raw
      .find("text/calendar; charset=utf-8; method=REQUEST")
      .expect("calendar part");
    assert!(plain < html && html < calendar, "{raw}");
    assert!(
      raw[calendar..].contains("Content-Transfer-Encoding: base64"),
      "{raw}"
    );
  }

  #[test]
  fn a_mail_with_html_and_no_calendar_is_text_and_html() {
    let from = mailbox("noreply@example.com", None).unwrap();
    let mail = OutgoingMail {
      to_address: "gus@example.org".into(),
      maybe_to_name: None,
      subject: "Reminder: Planning".into(),
      text: "Planning".into(),
      method: Method::Request,
      ics: String::new(),
      maybe_html: Some("<b>Planning</b>".into()),
      maybe_from_name: None,
      maybe_from_address: None,
    };
    let raw = String::from_utf8(build_message(&from, &mail).unwrap().formatted()).unwrap();
    let plain = raw.find("text/plain").expect("plain part");
    let html = raw.find("text/html").expect("html part");
    assert!(plain < html && !raw.contains("text/calendar"), "{raw}");
  }

  #[test]
  fn invalid_addresses_are_rejected_before_sending() {
    assert!(mailbox("not an address", None).is_err());
    assert!(mailbox("a@example.org\r\nBcc: x@example.org", None).is_err());
  }

  #[test]
  fn a_brand_changes_the_sender_name_and_optionally_the_address() {
    let default_from = mailbox("noreply@example.com", Some("TeamCraft")).unwrap();
    let mut mail = OutgoingMail {
      to_address: "gus@example.org".into(),
      maybe_to_name: None,
      subject: "s".into(),
      text: "t".into(),
      method: Method::Request,
      ics: String::new(),
      maybe_html: None,
      maybe_from_name: None,
      maybe_from_address: None,
    };
    let raw = |mail: &OutgoingMail| {
      String::from_utf8(build_message(&default_from, mail).unwrap().formatted()).unwrap()
    };
    assert!(
      raw(&mail).contains("From: TeamCraft <noreply@example.com>"),
      "{}",
      raw(&mail)
    );
    mail.maybe_from_name = Some("Brand A Team".into());
    assert!(
      raw(&mail).contains("From: \"Brand A Team\" <noreply@example.com>")
        || raw(&mail).contains("From: Brand A Team <noreply@example.com>"),
      "{}",
      raw(&mail)
    );
    mail.maybe_from_address = Some("chat@brand-a.example.com".into());
    assert!(
      raw(&mail).contains("<chat@brand-a.example.com>"),
      "{}",
      raw(&mail)
    );
    mail.maybe_from_name = None;
    assert!(
      raw(&mail).contains("TeamCraft"),
      "keeps the server's name: {}",
      raw(&mail)
    );
  }
}
