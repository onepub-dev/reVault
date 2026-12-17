use crate::store::{ServerConfig, SmtpTlsMode};
use lettre::message::{header::ContentType, Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::{authentication::Credentials, Error};
use lettre::{Message, SmtpTransport, Transport};

// Never log raw relay replies. They can contain addresses, tokens or credentials.
fn diagnostic(err: Error) -> String {
    match err.status().map(u16::from) {
        Some(code @ (534 | 535)) => format!(
            "SMTP authentication rejected ({code}). Check smtp_username and smtp_password or app password."
        ),
        Some(530) => "SMTP requires authentication or TLS (530). Check smtp_tls and credentials.".into(),
        Some(code) => format!("SMTP relay returned {code}. Check relay policy and sender permissions."),
        None if err.is_timeout() => "SMTP timed out. Check relay connectivity and smtp_timeout_seconds.".into(),
        None if err.is_tls() => "SMTP TLS failed. Check smtp_tls, smtp_port and the relay certificate.".into(),
        None => "SMTP connection or negotiation failed. Check smtp_host, smtp_port, TLS and authentication settings.".into(),
    }
}

fn relay(config: &ServerConfig) -> Result<(SmtpTransport, Mailbox), String> {
    let host = config.smtp_host.as_deref().ok_or("Set smtp_host.")?;
    let from = config
        .smtp_from
        .as_deref()
        .or(config.smtp_username.as_deref())
        .ok_or("Set smtp_from or an email address as smtp_username.")?
        .parse()
        .map_err(|_| "Invalid SMTP sender. Check smtp_from or smtp_username.")?;
    if config.smtp_timeout.is_zero() {
        return Err("Set smtp_timeout_seconds to a positive value.".into());
    }
    if config.smtp_tls != SmtpTlsMode::None
        && futures_rustls::rustls::crypto::CryptoProvider::get_default().is_none()
    {
        return Err("SMTP TLS requires an installed rustls crypto provider.".into());
    }
    let mut builder = match config.smtp_tls {
        SmtpTlsMode::StartTls => SmtpTransport::starttls_relay(host).map_err(diagnostic)?,
        SmtpTlsMode::Tls => SmtpTransport::relay(host).map_err(diagnostic)?,
        SmtpTlsMode::None => SmtpTransport::builder_dangerous(host),
    }
    .port(config.smtp_port)
    .timeout(Some(config.smtp_timeout));
    match (&config.smtp_username, &config.smtp_password) {
        (Some(user), Some(password)) => {
            builder = builder.credentials(Credentials::new(user.clone(), password.clone()));
        }
        (None, None) => {}
        _ => {
            return Err("Set both smtp_username and smtp_password for SMTP authentication.".into())
        }
    }
    Ok((builder.build(), from))
}

/// Check the same transport and authentication as publication using NOOP, without sending mail.
pub fn check(config: &ServerConfig) -> Result<(), String> {
    let (transport, _) = relay(config)?;
    if !transport.test_connection().map_err(diagnostic)? {
        return Err("SMTP relay failed the NOOP connection check.".into());
    }
    Ok(())
}

fn verification_html(body: &str, url: &str, id: &str) -> String {
    use crate::server::escape_html;
    let text = escape_html(body).replace('\n', "<br>");
    let link = escape_html(url);
    let text = if url.starts_with("https://") || url.starts_with("http://") {
        text.replace(&link, &format!(
            r#"<a href="{link}" style="display:inline-block;background:#3520cf;color:white;font-weight:bold;padding:13px 20px;border-radius:8px;text-decoration:none">Verify my email</a>"#
        ))
    } else {
        text
    };
    format!(
        r#"<!doctype html><html lang="en"><body style="margin:0;background:#f4f6fc">
<div style="max-width:480px;margin:24px auto;padding:28px;background:white;color:#121630;font:16px/1.55 Arial,sans-serif;border-radius:12px">
<img src="cid:{id}" width="168" height="56" alt="reVault">
<h1 style="font-size:23px;line-height:1.25">Confirm your email to share your public key</h1>
<p>{text}</p>
<p style="border-top:1px solid #dddfea;padding-top:16px;color:#535970;font-size:14px">If you didn’t request this, ignore this email. Keep the verification link private.</p>
</div></body></html>"#
    )
}

fn verification_body(body: String, url: &str) -> MultiPart {
    let id = "logo@revault";
    let html = verification_html(&body, url, id);
    let logo = Attachment::new_inline(id.into()).body(
        crate::LOGO.to_vec(),
        ContentType::parse("image/png").expect("valid PNG content type"),
    );
    MultiPart::alternative()
        .singlepart(SinglePart::plain(body))
        .multipart(
            MultiPart::related()
                .singlepart(SinglePart::html(html))
                .singlepart(logo),
        )
}

pub(crate) fn send(
    config: &ServerConfig,
    email: &str,
    subject: String,
    body: String,
    verification_url: &str,
) -> Result<(), String> {
    let (transport, from) = relay(config)?;
    let message = Message::builder()
        .from(from)
        .to(email
            .parse()
            .map_err(|_| "Invalid verification recipient address.")?)
        .subject(subject)
        .multipart(verification_body(body, verification_url))
        .map_err(|_| "Could not build verification email. Check the mail template.")?;
    transport.send(&message).map_err(diagnostic)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn branded_email_embeds_logo_and_preserves_text_and_link() {
        let url = "https://example.test/v1/verify?code=123&token=abc";
        let text = format!("Confirm <runner>\n{url}");
        let html = super::verification_html(&text, url, "logo@revault");
        assert!(html.contains("Confirm &lt;runner&gt;<br>"));
        assert!(html.contains("href=\"https://example.test/v1/verify?code=123&amp;token=abc\""));
        assert!(html.contains("src=\"cid:logo@revault\""));
        let mime = String::from_utf8(super::verification_body(text, url).formatted()).unwrap();
        for header in [
            "multipart/alternative",
            "text/plain",
            "multipart/related",
            "text/html",
            "Content-ID: <logo@revault>",
            "image/png",
        ] {
            assert!(mime.contains(header), "missing {header}");
        }
    }
}
