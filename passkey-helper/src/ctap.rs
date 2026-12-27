//! The two CTAP2 commands a phone needs, and checks on its answers. The site
//! verifies the signature; what's checked here is that the phone answered the
//! question that was asked.

use std::collections::BTreeMap;

use serde::Deserialize as _;
use serde_cbor_2::Value as Cbor;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::Failure;
use crate::request::{EDDSA, ES256, Kind, Need, Request, base64url};

const MAKE_CREDENTIAL: u8 = 1;
const GET_ASSERTION: u8 = 2;

// Authenticator data flags.
const USER_PRESENT: u8 = 1;
const USER_VERIFIED: u8 = 1 << 2;
const ATTESTED: u8 = 1 << 6;

// `Cbor` sorts map keys the way CTAP wants them: `BTreeMap` with its `Ord`.
fn map<const N: usize>(entries: [(Cbor, Cbor); N]) -> Cbor {
    Cbor::Map(BTreeMap::from(entries))
}

fn text(text: &str) -> Cbor {
    Cbor::Text(text.into())
}

fn int(n: impl Into<i128>) -> Cbor {
    Cbor::Integer(n.into())
}

fn credentials(ids: &[Vec<u8>]) -> Cbor {
    let one = |id: &Vec<u8>| {
        map([
            (text("id"), Cbor::Bytes(id.clone())),
            (text("type"), text("public-key")),
        ])
    };
    Cbor::Array(ids.iter().map(one).collect())
}

/// The command for `request`: its number, then its parameters.
pub fn command(request: &Request) -> Result<Vec<u8>, Failure> {
    let hash = Cbor::Bytes(Sha256::digest(&request.client_data).to_vec());
    let mut options = BTreeMap::new();
    if request.uv != Need::Discouraged {
        options.insert(text("uv"), Cbor::Bool(true));
    }
    let mut parameters = BTreeMap::new();
    let number = match &request.kind {
        Kind::Create {
            rp_name,
            user_id,
            user_name,
            user_display_name,
            algorithms,
            exclude,
            resident,
        } => {
            if *resident != Need::Discouraged {
                options.insert(text("rk"), Cbor::Bool(true));
            }
            let types = algorithms
                .iter()
                .map(|a| map([(text("alg"), int(*a)), (text("type"), text("public-key"))]));
            parameters.insert(int(1), hash);
            parameters.insert(
                int(2),
                map([
                    (text("id"), text(&request.rp_id)),
                    (text("name"), text(rp_name)),
                ]),
            );
            parameters.insert(
                int(3),
                map([
                    (text("id"), Cbor::Bytes(user_id.clone())),
                    (text("name"), text(user_name)),
                    (text("displayName"), text(user_display_name)),
                ]),
            );
            parameters.insert(int(4), Cbor::Array(types.collect()));
            if !exclude.is_empty() {
                parameters.insert(int(5), credentials(exclude));
            }
            if !options.is_empty() {
                parameters.insert(int(7), Cbor::Map(options));
            }
            MAKE_CREDENTIAL
        }
        Kind::Get { allow } => {
            parameters.insert(int(1), text(&request.rp_id));
            parameters.insert(int(2), hash);
            if !allow.is_empty() {
                parameters.insert(int(3), credentials(allow));
            }
            if !options.is_empty() {
                parameters.insert(int(5), Cbor::Map(options));
            }
            GET_ASSERTION
        }
    };
    let mut frame = vec![number];
    frame.extend(serde_cbor_2::to_vec(&Cbor::Map(parameters)).map_err(|_| Failure::INVALID)?);
    Ok(frame)
}

/// Checks the phone's answer to `request` and turns it into what
/// assets/webauthn.js takes.
pub fn answer(request: &Request, frame: &[u8]) -> Result<Value, Failure> {
    let (status, body) = frame.split_first().ok_or(Failure::PHONE)?;
    match status {
        0 => {}
        0x19 => return Err(Failure::REGISTERED),
        0x26 => return Err(Failure::UNSUPPORTED),
        // Denied, and cancelled while it was asking.
        0x27 | 0x2d => return Err(Failure::DECLINED),
        0x2e => return Err(Failure::NO_PASSKEY),
        // The user didn't act in time.
        0x2f | 0x3a => return Err(Failure::TIMEOUT),
        _ => return Err(Failure::PHONE),
    }
    let Ok(Cbor::Map(mut body)) = serde_cbor_2::from_slice(body) else {
        return Err(Failure::PHONE);
    };
    let mut answer = match &request.kind {
        Kind::Create {
            algorithms,
            resident,
            ..
        } => {
            let data = bytes(body.remove(&int(2)))?;
            let auth = AuthData::check(request, &data)?;
            let credential = auth.credential.ok_or(Failure::PHONE)?;
            if !algorithms.contains(&credential.algorithm) {
                return Err(Failure::PHONE);
            }
            // The page can't ask for attestation, so it isn't given any.
            let attestation = map([
                (text("fmt"), text("none")),
                (text("attStmt"), map([])),
                (text("authData"), Cbor::Bytes(data.clone())),
            ]);
            json!({
                "id": base64url(credential.id),
                "attestationObject":
                    base64url(&serde_cbor_2::to_vec(&attestation).map_err(|_| Failure::PHONE)?),
                "authenticatorData": base64url(&data),
                "publicKey": base64url(&credential.public_key),
                "publicKeyAlgorithm": credential.algorithm,
                "resident": *resident != Need::Discouraged,
                "transports": ["hybrid", "internal"],
            })
        }
        Kind::Get { allow } => {
            let data = bytes(body.remove(&int(2)))?;
            AuthData::check(request, &data)?;
            let id = match body.remove(&int(1)) {
                Some(Cbor::Map(mut credential)) => bytes(credential.remove(&text("id")))?,
                // CTAP lets this out when there was only one to choose from.
                None if allow.len() == 1 => allow[0].clone(),
                _ => return Err(Failure::PHONE),
            };
            if id.is_empty() || !allow.is_empty() && !allow.contains(&id) {
                return Err(Failure::PHONE);
            }
            let user = match body.remove(&int(4)) {
                Some(Cbor::Map(mut user)) => Some(bytes(user.remove(&text("id")))?),
                None => None,
                _ => return Err(Failure::PHONE),
            };
            json!({
                "id": base64url(&id),
                "authenticatorData": base64url(&data),
                "signature": base64url(&bytes(body.remove(&int(3)))?),
                "userHandle": user.map(|u| base64url(&u)),
            })
        }
    };
    answer["clientDataJSON"] = base64url(request.client_data.as_bytes()).into();
    Ok(answer)
}

fn bytes(value: Option<Cbor>) -> Result<Vec<u8>, Failure> {
    match value {
        Some(Cbor::Bytes(bytes)) => Ok(bytes),
        _ => Err(Failure::PHONE),
    }
}

struct AuthData<'a> {
    credential: Option<Credential<'a>>,
}

struct Credential<'a> {
    id: &'a [u8],
    algorithm: i64,
    /// As a DER SubjectPublicKeyInfo.
    public_key: Vec<u8>,
}

impl<'a> AuthData<'a> {
    /// Parses authenticator data and checks it's for this site, with the user
    /// verified if the site insists.
    fn check(request: &Request, data: &'a [u8]) -> Result<Self, Failure> {
        let (rp_id_hash, rest) = data.split_at_checked(32).ok_or(Failure::PHONE)?;
        let (flags_and_count, rest) = rest.split_at_checked(5).ok_or(Failure::PHONE)?;
        let flags = flags_and_count[0];
        if rp_id_hash != &Sha256::digest(&request.rp_id)[..]
            || flags & USER_PRESENT == 0
            || request.uv == Need::Required && flags & USER_VERIFIED == 0
        {
            return Err(Failure::PHONE);
        }
        let credential = if flags & ATTESTED == 0 {
            None
        } else {
            let (_aaguid, rest) = rest.split_at_checked(16).ok_or(Failure::PHONE)?;
            let (length, rest) = rest.split_at_checked(2).ok_or(Failure::PHONE)?;
            let length = u16::from_be_bytes([length[0], length[1]]).into();
            let (id, rest) = rest.split_at_checked(length).ok_or(Failure::PHONE)?;
            if id.is_empty() || id.len() > 1023 {
                return Err(Failure::PHONE);
            }
            // Extensions may follow the key, so this reads one value only.
            let mut key = serde_cbor_2::Deserializer::from_slice(rest);
            let Ok(Cbor::Map(key)) = Cbor::deserialize(&mut key) else {
                return Err(Failure::PHONE);
            };
            let (algorithm, public_key) = public_key_der(&key)?;
            Some(Credential {
                id,
                algorithm,
                public_key,
            })
        };
        Ok(Self { credential })
    }
}

/// A COSE key's algorithm, and the key as a DER SubjectPublicKeyInfo.
fn public_key_der(key: &BTreeMap<Cbor, Cbor>) -> Result<(i64, Vec<u8>), Failure> {
    /// id-ecPublicKey on prime256v1, and the start of an uncompressed point.
    const P256: &[u8] = b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00\x04";
    /// id-Ed25519.
    const ED25519: &[u8] = b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00";
    let is = |label: i64, value: i64| key.get(&int(label)) == Some(&int(value));
    let part = |label: i64| match key.get(&int(label)) {
        Some(Cbor::Bytes(b)) if b.len() == 32 => Ok(&b[..]),
        _ => Err(Failure::PHONE),
    };
    if is(1, 2) && is(3, ES256) && is(-1, 1) {
        Ok((ES256, [P256, part(-2)?, part(-3)?].concat()))
    } else if is(1, 1) && is(3, EDDSA) && is(-1, 6) {
        Ok((EDDSA, [ED25519, part(-2)?].concat()))
    } else {
        Err(Failure::PHONE)
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::prelude::BASE64_URL_SAFE_NO_PAD;
    use p256::ecdsa::signature::{Signer as _, Verifier as _};
    use p256::ecdsa::{Signature, SigningKey, VerifyingKey};
    use p256::pkcs8::DecodePublicKey as _;

    use super::*;
    use crate::request::tests::{create, get, parse};

    const ORIGIN: &str = "https://example.com";
    const ID: [u8; 3] = [1, 2, 3];

    fn decode(value: &Value) -> Vec<u8> {
        BASE64_URL_SAFE_NO_PAD
            .decode(value.as_str().unwrap())
            .unwrap()
    }

    fn encode(value: &Cbor) -> Vec<u8> {
        serde_cbor_2::to_vec(value).unwrap()
    }

    /// A phone with one passkey, that can be made to misbehave.
    struct Phone {
        key: SigningKey,
        rp_id: &'static str,
        flags: u8,
        id: &'static [u8],
        algorithm: i64,
    }

    impl Phone {
        fn new() -> Self {
            Self {
                key: SigningKey::from_slice(&[0x42; 32]).unwrap(),
                rp_id: "example.com",
                flags: USER_PRESENT | USER_VERIFIED,
                id: &ID,
                algorithm: ES256,
            }
        }

        fn auth_data(&self, attested: bool) -> Vec<u8> {
            let mut data = Sha256::digest(self.rp_id).to_vec();
            data.push(self.flags | if attested { ATTESTED } else { 0 });
            data.extend([0; 4]);
            if attested {
                data.extend([9; 16]);
                data.extend((self.id.len() as u16).to_be_bytes());
                data.extend(self.id);
                let point = self.key.verifying_key().to_encoded_point(false);
                data.extend(encode(&map([
                    (int(1), int(2)),
                    (int(3), int(self.algorithm)),
                    (int(-1), int(1)),
                    (int(-2), Cbor::Bytes(point.x().unwrap().to_vec())),
                    (int(-3), Cbor::Bytes(point.y().unwrap().to_vec())),
                ])));
            }
            data
        }

        fn reply(&self, frame: &[u8]) -> Vec<u8> {
            let Cbor::Map(asked) = serde_cbor_2::from_slice(&frame[1..]).unwrap() else {
                panic!("not a map")
            };
            let body = if frame[0] == MAKE_CREDENTIAL {
                map([
                    (int(1), text("packed")),
                    (int(2), Cbor::Bytes(self.auth_data(true))),
                    (int(3), map([(text("x5c"), Cbor::Bytes(vec![1]))])),
                ])
            } else {
                let data = self.auth_data(false);
                let Cbor::Bytes(hash) = &asked[&int(2)] else {
                    panic!("no hash")
                };
                let signature: Signature = self.key.sign(&[&data[..], hash].concat());
                map([
                    (int(1), map([(text("id"), Cbor::Bytes(self.id.to_vec()))])),
                    (int(2), Cbor::Bytes(data)),
                    (int(3), Cbor::Bytes(signature.to_der().as_bytes().to_vec())),
                    (int(4), map([(text("id"), Cbor::Bytes(vec![1]))])),
                ])
            };
            [vec![0], encode(&body)].concat()
        }

        fn ask(&self, ceremony: Value) -> Result<Value, Failure> {
            let request = parse(ORIGIN, ceremony).unwrap();
            answer(&request, &self.reply(&command(&request).unwrap()))
        }
    }

    #[test]
    fn commands_are_canonical_cbor() {
        let mut asked = create();
        asked["algorithms"] = json!([-7]);
        let request = parse(ORIGIN, asked).unwrap();
        let mut expected = b"\x01\xa6\x01\x58\x20".to_vec();
        expected.extend(Sha256::digest(&request.client_data));
        expected.extend(b"\x02\xa2\x62id\x6bexample.com\x64name\x67Example");
        expected.extend(b"\x03\xa3\x62id\x41\x01\x64name\x63ann\x6bdisplayName\x63Ann");
        expected.extend(b"\x04\x81\xa2\x63alg\x26\x64type\x6apublic-key");
        expected.extend(b"\x05\x81\xa2\x62id\x43\x01\x02\x03\x64type\x6apublic-key");
        expected.extend(b"\x07\xa2\x62rk\xf5\x62uv\xf5");
        assert_eq!(command(&request).unwrap(), expected);

        let mut asked = get();
        asked["uv"] = json!("discouraged");
        let request = parse(ORIGIN, asked).unwrap();
        let mut expected = b"\x02\xa2\x01\x6bexample.com\x02\x58\x20".to_vec();
        expected.extend(Sha256::digest(&request.client_data));
        assert_eq!(command(&request).unwrap(), expected);
    }

    #[test]
    fn a_new_passkey_signs_in() {
        let phone = Phone::new();
        let made = phone.ask(create()).unwrap();
        assert_eq!(decode(&made["id"]), ID);
        assert_eq!(made["publicKeyAlgorithm"], -7);
        assert_eq!(made["resident"], true);
        let key = VerifyingKey::from_public_key_der(&decode(&made["publicKey"])).unwrap();
        assert_eq!(&key, phone.key.verifying_key());
        // The attestation is dropped, the authenticator data kept as signed.
        let attestation = decode(&made["attestationObject"]);
        assert!(attestation.starts_with(b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData"));
        assert!(attestation.ends_with(&decode(&made["authenticatorData"])));

        let signed = phone.ask(get()).unwrap();
        assert_eq!(decode(&signed["userHandle"]), [1]);
        let client_data = decode(&signed["clientDataJSON"]);
        let data = decode(&signed["authenticatorData"]);
        let signature = Signature::from_der(&decode(&signed["signature"])).unwrap();
        key.verify(
            &[&data[..], &Sha256::digest(client_data)].concat(),
            &signature,
        )
        .unwrap();
    }

    #[test]
    fn answers_to_another_question_are_refused() {
        let refused = |change: fn(&mut Phone), ceremony: Value| {
            let mut phone = Phone::new();
            change(&mut phone);
            assert_eq!(phone.ask(ceremony).unwrap_err(), Failure::PHONE);
        };
        refused(|p| p.rp_id = "evil.example", get());
        refused(|p| p.rp_id = "evil.example", create());
        refused(|p| p.flags = USER_VERIFIED, get());
        refused(|p| p.flags = USER_PRESENT, get()); // asks for "required"
        refused(|p| p.id = &[], create());
        refused(|p| p.algorithm = EDDSA, create());
        refused(|p| p.algorithm = -257, create());
        let mut asked = get();
        asked["allow"] = json!(["AQID", "BAUG"]);
        Phone::new().ask(asked.clone()).unwrap();
        refused(|p| p.id = &[7], asked);
        // "preferred" takes what it gets.
        let mut phone = Phone::new();
        phone.flags = USER_PRESENT;
        phone.ask(create()).unwrap();
    }

    #[test]
    fn a_lone_allowed_credential_may_be_left_out() {
        let phone = Phone::new();
        let reply = [
            vec![0],
            encode(&map([
                (int(2), Cbor::Bytes(phone.auth_data(false))),
                (int(3), Cbor::Bytes(vec![1])),
            ])),
        ]
        .concat();
        let mut asked = get();
        asked["allow"] = json!(["AQID"]);
        let made = answer(&parse(ORIGIN, asked).unwrap(), &reply).unwrap();
        assert_eq!(decode(&made["id"]), ID);
        assert_eq!(made["userHandle"], Value::Null);
        let any = parse(ORIGIN, get()).unwrap();
        assert_eq!(answer(&any, &reply).unwrap_err(), Failure::PHONE);
    }

    #[test]
    fn the_phones_errors_are_told_apart() {
        let request = parse(ORIGIN, get()).unwrap();
        for (status, failure) in [
            (0x19, Failure::REGISTERED),
            (0x26, Failure::UNSUPPORTED),
            (0x27, Failure::DECLINED),
            (0x2d, Failure::DECLINED),
            (0x2e, Failure::NO_PASSKEY),
            (0x2f, Failure::TIMEOUT),
            (0x7f, Failure::PHONE),
        ] {
            assert_eq!(answer(&request, &[status]).unwrap_err(), failure);
        }
    }

    /// Cut short or with any byte changed, an answer is refused or accepted,
    /// but never crashes the helper.
    #[test]
    fn broken_answers_do_not_panic() {
        for ceremony in [create(), get()] {
            let request = parse(ORIGIN, ceremony).unwrap();
            let good = Phone::new().reply(&command(&request).unwrap());
            for end in 0..good.len() {
                assert!(answer(&request, &good[..end]).is_err());
            }
            for i in 0..good.len() {
                for byte in 0..=255 {
                    let mut bad = good.clone();
                    bad[i] = byte;
                    let _ = answer(&request, &bad);
                }
            }
        }
        let deep = [vec![0], vec![0x81; 100_000]].concat();
        let request = parse(ORIGIN, get()).unwrap();
        assert_eq!(answer(&request, &deep).unwrap_err(), Failure::PHONE);
    }
}
