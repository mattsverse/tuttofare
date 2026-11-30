//! A software passkey: answers WebAuthn options the way a browser and authenticator would, with a
//! P-256 key and `none` attestation, so tests can register and sign in without a browser.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED_CREDENTIAL: u8 = 0x40;

pub(crate) struct SoftPasskey {
    pub origin: String,
    pub credential_id: Vec<u8>,
    key: SigningKey,
    /// The signature counter the next assertion reports.
    pub counter: u32,
    /// The user handle, kept from registration like a real discoverable credential.
    pub user_handle: Vec<u8>,
}

impl SoftPasskey {
    pub(crate) fn new(origin: &str, seed: u8) -> Self {
        Self {
            origin: origin.to_owned(),
            credential_id: vec![seed; 16],
            key: SigningKey::from_slice(&[seed.max(1); 32]).unwrap(),
            counter: 1,
            user_handle: Vec::new(),
        }
    }

    pub(crate) fn credential_id_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.credential_id)
    }

    /// The `toJSON()` of `navigator.credentials.create({ publicKey })` for `options`.
    pub(crate) fn create(&mut self, options: &Value) -> Value {
        let public_key = &options["publicKey"];
        self.user_handle = b64(&public_key["user"]["id"]);
        let rp_id = public_key["rp"]["id"].as_str().unwrap();
        let client_data = self.client_data("webauthn.create", public_key);

        let point = VerifyingKey::from(&self.key).to_sec1_point(false);
        let mut cose_key = map(5);
        cose_key.extend([0x01, 0x02]); // kty: EC2
        cose_key.extend([0x03, 0x26]); // alg: ES256 (-7)
        cose_key.extend([0x20, 0x01]); // crv: P-256
        cose_key.push(0x21); // x
        cose_key.extend(bytes(point.x().unwrap()));
        cose_key.push(0x22); // y
        cose_key.extend(bytes(point.y().unwrap()));

        let mut auth_data = authenticator_data(
            rp_id,
            FLAG_USER_PRESENT | FLAG_USER_VERIFIED | FLAG_ATTESTED_CREDENTIAL,
            0,
        );
        auth_data.extend([0; 16]); // AAGUID
        auth_data.extend(
            u16::try_from(self.credential_id.len())
                .unwrap()
                .to_be_bytes(),
        );
        auth_data.extend(&self.credential_id);
        auth_data.extend(cose_key);

        let mut attestation = map(3);
        attestation.extend(text("fmt"));
        attestation.extend(text("none"));
        attestation.extend(text("attStmt"));
        attestation.extend(map(0));
        attestation.extend(text("authData"));
        attestation.extend(bytes(&auth_data));

        json!({
            "id": self.credential_id_b64(),
            "rawId": self.credential_id_b64(),
            "type": "public-key",
            "response": {
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "attestationObject": URL_SAFE_NO_PAD.encode(attestation),
                "transports": ["internal"],
            },
            "clientExtensionResults": {},
            "authenticatorAttachment": "platform",
        })
    }

    /// The `toJSON()` of `navigator.credentials.get({ publicKey })` for `options`.
    pub(crate) fn get(&mut self, options: &Value) -> Value {
        let public_key = &options["publicKey"];
        let rp_id = public_key["rpId"].as_str().unwrap();
        let client_data = self.client_data("webauthn.get", public_key);
        let auth_data =
            authenticator_data(rp_id, FLAG_USER_PRESENT | FLAG_USER_VERIFIED, self.counter);
        self.counter += 1;
        let mut signed = auth_data.clone();
        signed.extend(Sha256::digest(&client_data));
        let signature: Signature = self.key.sign(&signed);
        json!({
            "id": self.credential_id_b64(),
            "rawId": self.credential_id_b64(),
            "type": "public-key",
            "response": {
                "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
                "authenticatorData": URL_SAFE_NO_PAD.encode(auth_data),
                "signature": URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes()),
                "userHandle": URL_SAFE_NO_PAD.encode(&self.user_handle),
            },
            "clientExtensionResults": {},
        })
    }

    fn client_data(&self, kind: &str, public_key: &Value) -> Vec<u8> {
        json!({
            "type": kind,
            "challenge": public_key["challenge"],
            "origin": self.origin,
            "crossOrigin": false,
        })
        .to_string()
        .into_bytes()
    }
}

fn b64(value: &Value) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(value.as_str().unwrap()).unwrap()
}

fn authenticator_data(rp_id: &str, flags: u8, counter: u32) -> Vec<u8> {
    let mut data = Sha256::digest(rp_id.as_bytes()).to_vec();
    data.push(flags);
    data.extend(counter.to_be_bytes());
    data
}

// Just enough CBOR for an attestation object and a COSE key.

/// Additional-information values: the length follows in one byte, or in two.
const ONE_BYTE_LENGTH: u8 = 0x18;
const TWO_BYTE_LENGTH: u8 = 0x19;

fn head(major: u8, len: usize) -> Vec<u8> {
    let major = major << 5;
    match u8::try_from(len) {
        Ok(len) if len < ONE_BYTE_LENGTH => vec![major | len],
        Ok(len) => vec![major | ONE_BYTE_LENGTH, len],
        Err(_) => {
            let mut out = vec![major | TWO_BYTE_LENGTH];
            out.extend(u16::try_from(len).unwrap().to_be_bytes());
            out
        }
    }
}

fn map(entries: usize) -> Vec<u8> {
    head(5, entries)
}

fn bytes(value: &[u8]) -> Vec<u8> {
    let mut out = head(2, value.len());
    out.extend(value);
    out
}

fn text(value: &str) -> Vec<u8> {
    let mut out = head(3, value.len());
    out.extend(value.as_bytes());
    out
}
