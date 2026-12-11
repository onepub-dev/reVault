use base64::prelude::*;
use rind::digest::{digest, Digest, SHA256};
use rind::ecdsa::KeyPair as EcdsaKeyPair;
use serde::Serialize;
use thiserror::Error;

pub(crate) fn sign(
    key: &EcdsaKeyPair,
    kid: Option<&str>,
    nonce: String,
    url: &str,
    payload: &str,
) -> Result<String, JoseError> {
    let jwk = match kid {
        None => Some(Jwk::new(key)),
        Some(_) => None,
    };
    let protected = Protected::base64(jwk, kid, nonce, url)?;
    let payload = BASE64_URL_SAFE_NO_PAD.encode(payload);
    let combined = format!("{}.{}", protected, payload);
    let signature = key.sign(combined.as_bytes())?;
    let signature = BASE64_URL_SAFE_NO_PAD.encode(signature.as_ref());
    let body = Body {
        protected,
        payload,
        signature,
    };
    Ok(serde_json::to_string(&body)?)
}

pub(crate) fn key_authorization(key: &EcdsaKeyPair, token: &str) -> Result<String, JoseError> {
    let jwk = Jwk::new(key);
    Ok(format!("{}.{}", token, jwk.thumb_sha256_base64()?))
}

pub(crate) fn key_authorization_sha256(
    key: &EcdsaKeyPair,
    token: &str,
) -> Result<Digest, JoseError> {
    let key_authorization = key_authorization(key, token)?;
    Ok(digest(&SHA256, key_authorization.as_bytes()))
}

#[derive(Serialize)]
struct Body {
    protected: String,
    payload: String,
    signature: String,
}

#[derive(Serialize)]
struct Protected<'a> {
    alg: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    jwk: Option<Jwk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kid: Option<&'a str>,
    nonce: String,
    url: &'a str,
}

impl<'a> Protected<'a> {
    fn base64(
        jwk: Option<Jwk>,
        kid: Option<&'a str>,
        nonce: String,
        url: &'a str,
    ) -> Result<String, JoseError> {
        let protected = Self {
            alg: "ES256",
            jwk,
            kid,
            nonce,
            url,
        };
        let protected = serde_json::to_vec(&protected)?;
        Ok(BASE64_URL_SAFE_NO_PAD.encode(protected))
    }
}

#[derive(Serialize)]
struct Jwk {
    alg: &'static str,
    crv: &'static str,
    kty: &'static str,
    #[serde(rename = "use")]
    u: &'static str,
    x: String,
    y: String,
}

impl Jwk {
    pub(crate) fn new(key: &EcdsaKeyPair) -> Self {
        let public_key = key.public_key();
        let (x, y) = public_key.as_ref()[1..].split_at(32);
        Self {
            alg: "ES256",
            crv: "P-256",
            kty: "EC",
            u: "sig",
            x: BASE64_URL_SAFE_NO_PAD.encode(x),
            y: BASE64_URL_SAFE_NO_PAD.encode(y),
        }
    }
    pub(crate) fn thumb_sha256_base64(&self) -> Result<String, JoseError> {
        let jwk_thumb = JwkThumb {
            crv: self.crv,
            kty: self.kty,
            x: &self.x,
            y: &self.y,
        };
        let json = serde_json::to_vec(&jwk_thumb)?;
        let hash = digest(&SHA256, &json);
        Ok(BASE64_URL_SAFE_NO_PAD.encode(hash))
    }
}

#[derive(Serialize)]
struct JwkThumb<'a> {
    crv: &'a str,
    kty: &'a str,
    x: &'a str,
    y: &'a str,
}

#[derive(Error, Debug)]
pub enum JoseError {
    #[error("json serialization failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("crypto error: {0}")]
    Crypto(#[from] rind::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    #[test]
    fn native_es256_accepts_historical_account_keys_and_signs_valid_jws() {
        revault_lockbox_api::check_crypto_support().unwrap();
        let rng = ring::rand::SystemRandom::new();
        let der = ring::signature::EcdsaKeyPair::generate_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &rng,
        )
        .unwrap();
        let old = ring::signature::EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            der.as_ref(),
            &rng,
        )
        .unwrap();
        let native =
            EcdsaKeyPair::from_pkcs8(&rind::ecdsa::sign::P256_SHA256_FIXED, der.as_ref()).unwrap();
        assert_eq!(native.public_key().as_ref(), old.public_key().as_ref());
        let encoded = native.to_pkcs8();
        let reopened = ring::signature::EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            encoded.as_ref(),
            &rng,
        )
        .unwrap();
        assert_eq!(reopened.public_key().as_ref(), old.public_key().as_ref());

        let body = sign(
            &native,
            None,
            "nonce-1".into(),
            "https://ca.invalid/new-account",
            "{\"termsOfServiceAgreed\":true}",
        )
        .unwrap();
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        let protected = body["protected"].as_str().unwrap();
        let payload = body["payload"].as_str().unwrap();
        let signature = BASE64_URL_SAFE_NO_PAD
            .decode(body["signature"].as_str().unwrap())
            .unwrap();
        assert_eq!(signature.len(), 64);
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            old.public_key().as_ref(),
        )
        .verify(format!("{protected}.{payload}").as_bytes(), &signature)
        .unwrap();
        let protected: serde_json::Value =
            serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(protected).unwrap()).unwrap();
        assert_eq!(protected["alg"], "ES256");
        assert_eq!(protected["nonce"], "nonce-1");
        assert!(protected.get("kid").is_none());
        let public = old.public_key().as_ref();
        let canonical = format!(
            "{{\"crv\":\"P-256\",\"kty\":\"EC\",\"x\":\"{}\",\"y\":\"{}\"}}",
            BASE64_URL_SAFE_NO_PAD.encode(&public[1..33]),
            BASE64_URL_SAFE_NO_PAD.encode(&public[33..])
        );
        let thumb = ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes());
        assert_eq!(
            key_authorization(&native, "challenge-token").unwrap(),
            format!("challenge-token.{}", BASE64_URL_SAFE_NO_PAD.encode(thumb))
        );
    }

    #[test]
    fn native_csr_and_certificate_signatures_verify_with_ring() {
        use x509_parser::prelude::*;
        revault_lockbox_api::check_crypto_support().unwrap();
        let key = rind_rcgen::KeyPair::generate().unwrap();
        let mut params = rcgen::CertificateParams::new(vec!["keyshare.test".into()]).unwrap();
        let request = params.serialize_request(&key).unwrap();
        let (remaining, parsed) = X509CertificationRequest::from_der(request.der()).unwrap();
        assert!(remaining.is_empty());
        let info = &parsed.certification_request_info;
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_ASN1,
            info.subject_pki.subject_public_key.data.as_ref(),
        )
        .verify(info.raw, parsed.signature_value.data.as_ref())
        .unwrap();
        let extensions: Vec<_> = parsed.requested_extensions().unwrap().collect();
        assert!(extensions.iter().any(|extension| matches!(extension,
            ParsedExtension::SubjectAlternativeName(san) if san.general_names.contains(&GeneralName::DNSName("keyshare.test")))));
        // Serial numbers belong to issued certificates and are invalid in a CSR.
        crate::acme_native::acme::set_certificate_ids(&mut params, &key).unwrap();
        let certificate = params.self_signed(&key).unwrap();
        let (_, parsed) = X509Certificate::from_der(certificate.der()).unwrap();
        ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_ASN1,
            parsed.public_key().subject_public_key.data.as_ref(),
        )
        .verify(
            parsed.tbs_certificate.as_ref(),
            parsed.signature_value.data.as_ref(),
        )
        .unwrap();
    }
}
