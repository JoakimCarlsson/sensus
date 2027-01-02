//! Keys pages sign users in with, and the authenticators tools pretend to have.

use crate::bind::{Class, call};
use crate::coding::{from_base64, to_base64};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256,
    RsaKeyPair,
};
use std::time::Duration;
use url::Url;

/// The number of ECDSA with P-256 and SHA-256.
const ES256: i64 = -7;
/// The number of EdDSA.
const EDDSA: i64 = -8;
/// The number of RSA with SHA-256.
const RS256: i64 = -257;
/// How long pages wait for an authenticator unless they say so.
const PATIENCE: Duration = Duration::from_secs(300);
/// What pages are told when there is no answer.
const REFUSED: &str = "The operation either timed out or was not allowed. See: \
                       https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.";

/// The user is there.
const PRESENT: u8 = 1;
/// The user showed who they are.
const VERIFIED: u8 = 4;
/// The key may be kept elsewhere too.
const MOVABLE: u8 = 8;
/// The key is kept elsewhere too.
const MOVED: u8 = 16;
/// There is a new key.
const ATTESTED: u8 = 64;

/// A key an authenticator has.
#[derive(Clone, Debug, Default)]
pub struct Passkey {
    /// Its name.
    pub id: Vec<u8>,
    /// Whether the authenticator finds it without its name.
    pub is_resident: bool,
    /// The site it is for.
    pub site: String,
    /// The private key as PKCS #8.
    pub secret: Vec<u8>,
    /// What the site knows the user by.
    pub user: Option<Vec<u8>>,
    /// The names of the user: the one to sign in with and the one to show.
    pub names: (Option<String>, Option<String>),
    /// How often it was used.
    pub count: u32,
    /// More data the site keeps with it.
    pub blob: Option<Vec<u8>>,
    /// Whether it may be kept elsewhere too.
    pub is_movable: bool,
    /// Whether it is kept elsewhere too.
    pub is_moved: bool,
}

impl Passkey {
    /// Returns the bits that say where it is kept.
    fn flags(&self) -> u8 {
        let movable = if self.is_movable { MOVABLE } else { 0 };
        movable | if self.is_moved { MOVED } else { 0 }
    }
}

/// An authenticator a tool pretends to have.
#[derive(Clone, Debug, Default)]
pub struct Authenticator {
    /// Its name.
    pub id: String,
    /// Whether it only knows the older protocol, U2F.
    pub is_old: bool,
    /// How it is connected.
    pub transport: String,
    /// Whether it finds keys without their names.
    pub has_resident_key: bool,
    /// Whether users can show who they are.
    pub has_verification: bool,
    /// Whether they do.
    pub is_verified: bool,
    /// Whether somebody touches it when it asks.
    pub is_present: bool,
    /// Whether new keys may be kept elsewhere, and are.
    pub backup: (bool, bool),
    /// Its keys.
    pub keys: Vec<Passkey>,
}

/// Something that signs.
enum Signer {
    /// With an elliptic curve.
    Curve(EcdsaKeyPair),
    /// With the curve of Edwards.
    Edwards(Ed25519KeyPair),
    /// With RSA.
    Rsa(RsaKeyPair),
}

impl Signer {
    /// Reads a private key.
    fn read(secret: &[u8]) -> Option<Signer> {
        let curve = &ECDSA_P256_SHA256_ASN1_SIGNING;
        if let Ok(pair) = EcdsaKeyPair::from_pkcs8(curve, secret, &SystemRandom::new()) {
            return Some(Signer::Curve(pair));
        }
        if let Ok(pair) = Ed25519KeyPair::from_pkcs8_maybe_unchecked(secret) {
            return Some(Signer::Edwards(pair));
        }
        RsaKeyPair::from_pkcs8(secret).ok().map(Signer::Rsa)
    }

    /// Signs a message.
    fn sign(&self, message: &[u8]) -> Option<Vec<u8>> {
        let random = SystemRandom::new();
        match self {
            Signer::Curve(pair) => {
                let signature = pair.sign(&random, message).ok()?;
                Some(signature.as_ref().to_vec())
            }
            Signer::Edwards(pair) => Some(pair.sign(message).as_ref().to_vec()),
            Signer::Rsa(pair) => {
                let mut signature = vec![0; pair.public().modulus_len()];
                pair.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature)
                    .ok()?;
                Some(signature)
            }
        }
    }

    /// Returns the public key as authenticators write it, and as a structure
    /// other programs read.
    fn public(&self) -> (Vec<u8>, Vec<u8>) {
        match self {
            Signer::Curve(pair) => {
                let point = &pair.public_key().as_ref()[1..];
                let mut own = vec![0xa5, 1, 2, 3, 0x26, 0x20, 1, 0x21];
                write_bytes(&mut own, &point[..32]);
                own.push(0x22);
                write_bytes(&mut own, &point[32..]);
                let mut whole = vec![
                    0x30, 0x59, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a,
                    0x86, 0x48, 0xce, 0x3d, 3, 1, 7, 3, 0x42, 0, 4,
                ];
                whole.extend_from_slice(point);
                (own, whole)
            }
            Signer::Edwards(pair) => {
                let point = pair.public_key().as_ref();
                let mut own = vec![0xa4, 1, 1, 3, 0x27, 0x20, 6, 0x21];
                write_bytes(&mut own, point);
                let mut whole = vec![0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0];
                whole.extend_from_slice(point);
                (own, whole)
            }
            Signer::Rsa(_) => (Vec::new(), Vec::new()),
        }
    }
}

/// Reports whether something is a private key authenticators can use.
pub fn is_secret(secret: &[u8]) -> bool {
    Signer::read(secret).is_some()
}

/// Writes the start of a value of CBOR: its kind and a number.
fn write_head(out: &mut Vec<u8>, kind: u8, number: usize) {
    let kind = kind << 5;
    match number {
        0..24 => out.push(kind | number as u8),
        24..256 => out.extend([kind | 24, number as u8]),
        _ => {
            out.push(kind | 25);
            out.extend((number as u16).to_be_bytes());
        }
    }
}

/// Writes bytes as CBOR.
fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    write_head(out, 2, bytes.len());
    out.extend_from_slice(bytes);
}

/// Writes text as CBOR.
fn write_text(out: &mut Vec<u8>, text: &str) {
    write_head(out, 3, text.len());
    out.extend_from_slice(text.as_bytes());
}

/// Writes bytes as base64 for addresses.
pub fn to_base64_url(bytes: &[u8]) -> String {
    let text = to_base64(bytes).replace('+', "-").replace('/', "_");
    text.trim_end_matches('=').to_owned()
}

/// Reads base64 for addresses.
pub fn from_base64_url(text: &str) -> Option<Vec<u8>> {
    from_base64(text.replace('-', "+").replace('_', "/").as_bytes())
}

/// What an authenticator answered.
struct AnswerData {
    /// What was signed: the wish of the page.
    client: Vec<u8>,
    /// What the authenticator says.
    own: Vec<u8>,
    /// The new key, if there is one.
    made: Option<Made>,
    /// The signature.
    signature: Vec<u8>,
    /// What the site knows the user by.
    user: Option<Vec<u8>>,
}

/// What pages learn about a new key.
struct Made {
    /// How the authenticator is connected.
    transport: String,
    /// The public key.
    public: Vec<u8>,
    /// The number of its kind.
    kind: i64,
    /// All of the answer in one.
    whole: Vec<u8>,
}

unsafe impl Trace for AnswerData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `PublicKeyCredential`.
struct KeyData {
    /// The name of the key.
    id: Vec<u8>,
    /// The answer.
    answer: Obj,
    /// Whether the authenticator is a part of the device.
    is_built_in: bool,
    /// Whether the key can be found without its name, if that was asked for.
    is_resident: Option<bool>,
}

unsafe impl Trace for KeyData {
    fn trace(&self, marker: &mut Marker) {
        self.answer.trace(marker);
    }
}

/// A wish of a page that was checked.
struct Wish {
    /// The site the key is for.
    site: String,
    /// What the page wants to be signed.
    client: Vec<u8>,
    /// Whether users must show who they are, if they can.
    verification: String,
    /// How long the page waits.
    patience: Duration,
}

/// Returns the names of the keys in a list of descriptions.
fn names_in(web: &Web, list: Value) -> Result<Vec<Vec<u8>>> {
    let Some(list) = list.as_object() else {
        return Ok(Vec::new());
    };
    let list = web.list_of(list)?;
    let known = list
        .iter()
        .filter(|one| web.string_field(**one, "type").as_deref() == Some("public-key"));
    Ok(known
        .filter_map(|one| web.copy_bytes(web.field(*one, "id")))
        .collect())
}

/// Checks what a page asks for.
///
/// # Errors
///
/// Fails when the page may not ask for keys of the site.
fn read_wish(web: &Web, options: Value, kind: &str, site: Option<String>) -> Result<Wish> {
    let origin = web.origin_of(web.realm().global);
    let host = Url::parse(&origin, None).map(|url| url.hostname());
    let Some(host) = host.filter(|host| !host.is_empty()) else {
        let why = "The origin of the document is opaque.";
        return Err(web.fail_dom("NotAllowedError", why));
    };
    let site = site.unwrap_or_else(|| host.clone());
    let is_above = host
        .strip_suffix(&site)
        .is_some_and(|rest| rest.ends_with('.') && url::public_suffix(&host).len() < site.len());
    if site != host && !is_above {
        let why = "The relying party ID is not a registrable domain suffix of, nor equal to the \
                   current domain. Subsequently, an attempt to fetch the .well-known/webauthn \
                   resource of the claimed RP ID failed.";
        return Err(web.fail_dom("SecurityError", why));
    }
    let challenge = web
        .copy_bytes(web.field(options, "challenge"))
        .unwrap_or_default();
    let top = web.origin_of(web.top_of(web.realm().global));
    let mut client = format!(
        "{{\"type\":\"webauthn.{kind}\",\"challenge\":\"{}\",\"origin\":\"{origin}\",\
         \"crossOrigin\":{}",
        to_base64_url(&challenge),
        top != origin,
    );
    if top != origin {
        client.push_str(&format!(",\"topOrigin\":\"{top}\""));
    }
    client.push('}');
    let patience = web.field(options, "timeout").as_number();
    let patience = patience.map(|time| Duration::from_millis(time.clamp(10_000.0, 6e5) as u64));
    Ok(Wish {
        site,
        client: client.into_bytes(),
        verification: String::new(),
        patience: patience.unwrap_or(PATIENCE),
    })
}

/// Returns a promise that fails once a page waited long enough.
fn give_up(web: &Web, wish: &Wish) -> Obj {
    let promise = web.new_promise();
    let held = vec![promise.erase(), web.realm().erase()];
    web.queue_timer(wish.patience, 0, held, |web, held| {
        let promise: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
        let realm: gc::Gc<js::vm::Realm> = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
        web.in_realm(realm, || {
            let error = crate::error::new_exception(web, "NotAllowedError", REFUSED);
            web.reject_promise(promise, error.into());
        });
    });
    promise
}

/// Makes the object pages get for a key.
fn show(web: &Web, authenticator: &Authenticator, key: KeyData) -> Value {
    let is_built_in = authenticator.transport == "internal";
    let interface = Interface::named("PublicKeyCredential");
    let key = KeyData { is_built_in, ..key };
    web.new_platform(interface, key).into()
}

/// Asks authenticators for a new key.
///
/// # Errors
///
/// Fails when the page may not, or no authenticator can make it.
pub fn create(web: &Web, options: Value) -> Result {
    let site = web.string_field(web.field(options, "rp"), "id");
    let mut wish = read_wish(web, options, "create", site)?;
    let user = web.field(options, "user");
    let handle = web.copy_bytes(web.field(user, "id")).unwrap_or_default();
    if handle.is_empty() || handle.len() > 64 {
        let why = "User handle must be between 1 and 64 bytes.";
        return Err(web.fail(ErrorKind::Type, why));
    }
    let kinds = web.field(options, "pubKeyCredParams").as_object();
    let kinds = kinds.map(|list| web.list_of(list)).transpose()?;
    let kinds = web.hold(kinds.iter().flat_map(|list| list.iter().copied()).collect());
    let wanted = kinds
        .iter()
        .filter(|one| web.string_field(**one, "type").as_deref() == Some("public-key"));
    let wanted = wanted.filter_map(|one| web.field(*one, "alg").as_number());
    let mut wanted: Vec<i64> = wanted.map(|kind| kind as i64).collect();
    if kinds.is_empty() {
        wanted = vec![ES256, RS256];
    } else if wanted.is_empty() {
        let why = "None of the credential types are supported.";
        return Err(web.fail_dom("NotSupportedError", why));
    }
    let known = names_in(web, web.field(options, "excludeCredentials"))?;
    let choice = web.field(options, "authenticatorSelection");
    let resident = web.string_field(choice, "residentKey");
    let resident = resident.unwrap_or_else(|| match web.flag(choice, "requireResidentKey") {
        true => "required".to_owned(),
        false => "discouraged".to_owned(),
    });
    let place = web.string_field(choice, "authenticatorAttachment");
    wish.verification = web
        .string_field(choice, "userVerification")
        .unwrap_or_default();
    let fits = |one: &&mut Authenticator| {
        let is_built_in = one.transport == "internal";
        one.is_present
            && (resident != "required" || one.has_resident_key && !one.is_old)
            && (wish.verification != "required" || one.has_verification)
            && (wish.verification == "discouraged" || !one.has_verification || one.is_verified)
            && match place.as_deref() {
                Some("platform") => is_built_in,
                Some("cross-platform") => !is_built_in,
                _ => true,
            }
            && wanted
                .iter()
                .any(|kind| *kind == ES256 || *kind == EDDSA && !one.is_old)
    };
    let mut all = web.authenticators.borrow_mut();
    let Some(chosen) = all.iter_mut().find(fits) else {
        let is_alone = all.is_empty();
        drop(all);
        return match is_alone {
            true => Ok(give_up(web, &wish).into()),
            false => Err(web.fail_dom("NotAllowedError", REFUSED)),
        };
    };
    if chosen
        .keys
        .iter()
        .any(|key| key.site == wish.site && known.contains(&key.id))
    {
        drop(all);
        let why = "The user attempted to register an authenticator that contains one of the \
                   credentials already registered with the relying party.";
        return Err(web.fail_dom("InvalidStateError", why));
    }
    let random = SystemRandom::new();
    let kind = wanted
        .into_iter()
        .find(|kind| *kind == ES256 || *kind == EDDSA && !chosen.is_old);
    let kind = kind.expect("the authenticator was chosen for it");
    let secret = match kind {
        ES256 => EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random),
        _ => Ed25519KeyPair::generate_pkcs8(&random),
    };
    let secret = secret.expect("the kernel has randomness").as_ref().to_vec();
    let mut id = vec![0; 32];
    crate::random::fill(&mut id);
    let key = Passkey {
        id,
        is_resident: resident != "discouraged" && chosen.has_resident_key && !chosen.is_old,
        site: wish.site.clone(),
        user: Some(handle),
        names: (
            web.string_field(user, "name"),
            web.string_field(user, "displayName"),
        ),
        count: 1,
        blob: None,
        is_movable: chosen.backup.0,
        is_moved: chosen.backup.1,
        secret,
    };
    let signer = Signer::read(&key.secret).expect("it was just made");
    let (own, public) = signer.public();
    let is_verified = chosen.has_verification && chosen.is_verified;
    let verified = match is_verified && wish.verification != "discouraged" {
        true => VERIFIED,
        false => 0,
    };
    let mut said = digest(&SHA256, wish.site.as_bytes()).as_ref().to_vec();
    said.push(PRESENT | ATTESTED | verified | key.flags());
    said.extend(key.count.to_be_bytes());
    said.extend([0; 16]);
    said.extend((key.id.len() as u16).to_be_bytes());
    said.extend_from_slice(&key.id);
    said.extend(own);
    let mut whole = vec![0xa3];
    write_text(&mut whole, "fmt");
    write_text(&mut whole, "none");
    write_text(&mut whole, "attStmt");
    whole.push(0xa0);
    write_text(&mut whole, "authData");
    write_bytes(&mut whole, &said);
    chosen.keys.push(key.clone());
    let chosen = chosen.clone();
    drop(all);
    let answer = AnswerData {
        client: wish.client,
        own: said,
        made: Some(Made {
            transport: chosen.transport.clone(),
            public,
            kind,
            whole,
        }),
        signature: Vec::new(),
        user: None,
    };
    let interface = Interface::named("AuthenticatorAttestationResponse");
    let answer = web.new_platform(interface, answer);
    web.tell(|watcher| watcher.key_used(web, &chosen.id, &key, true));
    let is_asked = web.flag(web.field(options, "extensions"), "credProps");
    let shown = KeyData {
        id: key.id,
        answer,
        is_built_in: false,
        is_resident: is_asked.then_some(key.is_resident),
    };
    Ok(show(web, &chosen, shown))
}

/// Asks authenticators to sign with a key they have. If the page only wants to
/// know once there is one, it waits.
///
/// # Errors
///
/// Fails when the page may not, or no authenticator has a key.
pub fn get(web: &Web, options: Value, only_offers: bool) -> Result {
    let site = web.string_field(options, "rpId");
    let mut wish = read_wish(web, options, "get", site)?;
    wish.verification = web
        .string_field(options, "userVerification")
        .unwrap_or_default();
    let known = names_in(web, web.field(options, "allowCredentials"))?;
    let mut all = web.authenticators.borrow_mut();
    let is_alone = all.is_empty();
    let found = all.iter_mut().find_map(|one| {
        let may_verify = one.has_verification && one.is_verified;
        let is_refused = match wish.verification.as_str() {
            "discouraged" => false,
            "required" => !may_verify,
            _ => one.has_verification && !may_verify,
        };
        if !one.is_present || is_refused {
            return None;
        }
        let at = one.keys.iter().rposition(|key| {
            key.site == wish.site
                && match known.is_empty() {
                    true => key.is_resident,
                    false => known.contains(&key.id),
                }
        })?;
        one.keys[at].count += 1;
        let key = one.keys[at].clone();
        Some((one.clone(), key, may_verify))
    });
    drop(all);
    let Some((chosen, key, may_verify)) = found else {
        return match (only_offers, is_alone) {
            (true, _) => Ok(web.new_promise().into()),
            (_, true) => Ok(give_up(web, &wish).into()),
            _ => Err(web.fail_dom("NotAllowedError", REFUSED)),
        };
    };
    let verified = match may_verify && wish.verification != "discouraged" {
        true => VERIFIED,
        false => 0,
    };
    let mut said = digest(&SHA256, wish.site.as_bytes()).as_ref().to_vec();
    said.push(PRESENT | verified | key.flags());
    said.extend(key.count.to_be_bytes());
    let mut message = said.clone();
    message.extend_from_slice(digest(&SHA256, &wish.client).as_ref());
    let signature = Signer::read(&key.secret).and_then(|signer| signer.sign(&message));
    let Some(signature) = signature else {
        return Err(web.fail_dom("NotAllowedError", REFUSED));
    };
    let answer = AnswerData {
        client: wish.client,
        own: said,
        made: None,
        signature,
        user: key.user.clone(),
    };
    let interface = Interface::named("AuthenticatorAssertionResponse");
    let answer = web.new_platform(interface, answer);
    web.tell(|watcher| watcher.key_used(web, &chosen.id, &key, false));
    let shown = KeyData {
        id: key.id,
        answer,
        is_built_in: false,
        is_resident: None,
    };
    Ok(show(web, &chosen, shown))
}

/// Returns the data of a key.
fn key(this: &Obj) -> &KeyData {
    data::<KeyData>(this).expect("the interface was checked")
}

/// Returns the data of an answer.
fn answer(this: &Obj) -> &AnswerData {
    data::<AnswerData>(this).expect("the interface was checked")
}

/// Returns bytes as a buffer, always the same one for an object and a name.
fn buffer(web: &Web, this: Obj, name: &'static str, bytes: &[u8]) -> Result {
    web.kept(this, name, || web.new_buffer_of(bytes))
}

/// Returns what extensions said about a key.
fn extensions(web: &Web, key: &KeyData) -> Obj {
    let made = web.new_object();
    if let Some(is_resident) = key.is_resident {
        let own = web.object_with(&[("rk", is_resident.into())]);
        let all = js::shape::Attributes::ALL;
        web.put(made, web.key("credProps"), own.into(), all);
    }
    made
}

/// Returns a key as plain values.
fn plain(web: &Web, this: Obj) -> Obj {
    let own = key(&this);
    let said = answer(&own.answer);
    let coded = |bytes: &[u8]| web.text(&to_base64_url(bytes));
    let mut fields = vec![("clientDataJSON", coded(&said.client))];
    fields.push(("authenticatorData", coded(&said.own)));
    if let Some(made) = &said.made {
        let transports = web.new_array(&[web.text(&made.transport)]);
        fields.push(("transports", transports.into()));
        fields.push(("publicKey", coded(&made.public)));
        fields.push(("publicKeyAlgorithm", (made.kind as f64).into()));
        fields.push(("attestationObject", coded(&made.whole)));
    } else {
        fields.push(("signature", coded(&said.signature)));
        if let Some(user) = &said.user {
            fields.push(("userHandle", coded(user)));
        }
    }
    let place = if own.is_built_in {
        "platform"
    } else {
        "cross-platform"
    };
    web.object_with(&[
        ("id", coded(&own.id)),
        ("rawId", coded(&own.id)),
        ("response", web.object_with(&fields).into()),
        ("authenticatorAttachment", web.text(place)),
        ("clientExtensionResults", extensions(web, own).into()),
        ("type", web.text("public-key")),
    ])
}

/// Turns the members of an object that are base64 into buffers.
///
/// # Errors
///
/// Fails when one is not.
fn unpack(web: &Web, object: Obj, name: &str) -> Result<()> {
    let known = web.get(object, web.key(name))?;
    if known.is_undefined() {
        return Ok(());
    }
    let bytes = known.as_string().map(|text| text.to_string());
    let Some(bytes) = bytes.and_then(|text| from_base64_url(&text)) else {
        let why = format!("'{name}' contains invalid base64url data");
        return Err(web.fail_dom("EncodingError", &why));
    };
    let made = web.new_buffer_of(&bytes)?;
    let all = js::shape::Attributes::ALL;
    web.put(object, web.key(name), made.into(), all);
    Ok(())
}

/// Reads options of a page from what a server wrote as JSON.
///
/// # Errors
///
/// Fails when a member that must be base64 is not.
fn read_options(web: &Web, given: Value, list: &str) -> Result {
    let copy = |given: Value| -> Result<Obj> {
        let made = web.new_object();
        let Some(given) = given.as_object() else {
            return Ok(made);
        };
        for key in web.own_keys(given)?.iter() {
            let value = web.get(given, *key)?;
            if !value.is_undefined() {
                web.put(made, *key, value, js::shape::Attributes::ALL);
            }
        }
        Ok(made)
    };
    let made = copy(given)?;
    unpack(web, made, "challenge")?;
    let user = web.field(given, "user");
    if user.as_object().is_some() {
        let user = copy(user)?;
        unpack(web, user, "id")?;
        web.put(
            made,
            web.key("user"),
            user.into(),
            js::shape::Attributes::ALL,
        );
    }
    if let Some(known) = web.field(given, list).as_object() {
        let mut keys = web.hold(Vec::<Value>::new());
        for one in web.list_of(known)?.iter() {
            let one = copy(*one)?;
            unpack(web, one, "id")?;
            keys.push(one.into());
        }
        let keys = web.new_array(&keys);
        web.put(made, web.key(list), keys.into(), js::shape::Attributes::ALL);
    }
    Ok(made.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "PublicKeyCredential",
        &[
            call("rawId", |web, this, _| {
                buffer(web, this, "rawId", &key(&this).id)
            }),
            call("response", |_, this, _| Ok(key(&this).answer.into())),
            call("authenticatorAttachment", |web, this, _| {
                Ok(web.text(match key(&this).is_built_in {
                    true => "platform",
                    false => "cross-platform",
                }))
            }),
            call("getClientExtensionResults", |web, this, _| {
                Ok(extensions(web, key(&this)).into())
            }),
            call("toJSON", |web, this, _| Ok(plain(web, this).into())),
            call("isConditionalMediationAvailable", |_, _, _| Ok(Value::TRUE)),
            call(
                "isUserVerifyingPlatformAuthenticatorAvailable",
                |web, _, _| {
                    let all = web.authenticators.borrow();
                    let mut own = all.iter();
                    let is_there =
                        own.any(|one| one.transport == "internal" && one.has_verification);
                    Ok(is_there.into())
                },
            ),
            call("getClientCapabilities", |web, _, _| {
                let names = [
                    "conditionalCreate",
                    "conditionalGet",
                    "hybridTransport",
                    "passkeyPlatformAuthenticator",
                    "relatedOrigins",
                    "signalAllAcceptedCredentials",
                    "signalCurrentUserDetails",
                    "signalUnknownCredential",
                    "userVerifyingPlatformAuthenticator",
                ];
                let is_built_in = |name: &str| name.ends_with("PlatformAuthenticator");
                let fields = names.map(|name| (name, Value::from(!is_built_in(name))));
                Ok(web.object_with(&fields).into())
            }),
            call("parseCreationOptionsFromJSON", |web, _, args| {
                read_options(web, args[0], "excludeCredentials")
            }),
            call("parseRequestOptionsFromJSON", |web, _, args| {
                read_options(web, args[0], "allowCredentials")
            }),
            call("signalUnknownCredential", |_, _, _| Ok(Value::UNDEFINED)),
            call("signalAllAcceptedCredentials", |_, _, _| {
                Ok(Value::UNDEFINED)
            }),
            call("signalCurrentUserDetails", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
    (
        "AuthenticatorResponse",
        &[call("clientDataJSON", |web, this, _| {
            buffer(web, this, "clientDataJSON", &answer(&this).client)
        })],
    ),
    (
        "AuthenticatorAttestationResponse",
        &[
            call("attestationObject", |web, this, _| {
                let made = answer(&this).made.as_ref().expect("the key is new");
                buffer(web, this, "attestationObject", &made.whole)
            }),
            call("getTransports", |web, this, _| {
                let made = answer(&this).made.as_ref().expect("the key is new");
                Ok(web.new_array(&[web.text(&made.transport)]).into())
            }),
            call("getAuthenticatorData", |web, this, _| {
                Ok(web.new_buffer_of(&answer(&this).own)?.into())
            }),
            call("getPublicKey", |web, this, _| {
                let made = answer(&this).made.as_ref().expect("the key is new");
                Ok(web.new_buffer_of(&made.public)?.into())
            }),
            call("getPublicKeyAlgorithm", |_, this, _| {
                let made = answer(&this).made.as_ref().expect("the key is new");
                Ok((made.kind as f64).into())
            }),
        ],
    ),
    (
        "AuthenticatorAssertionResponse",
        &[
            call("authenticatorData", |web, this, _| {
                buffer(web, this, "authenticatorData", &answer(&this).own)
            }),
            call("signature", |web, this, _| {
                buffer(web, this, "signature", &answer(&this).signature)
            }),
            call("userHandle", |web, this, _| match &answer(&this).user {
                Some(user) => buffer(web, this, "userHandle", user),
                None => Ok(Value::NULL),
            }),
        ],
    ),
];

/// Returns the name of a key as pages see it, if an object is one.
pub fn name_of(this: &Obj) -> Option<String> {
    data::<KeyData>(this).map(|own| to_base64_url(&own.id))
}

#[cfg(test)]
mod tests {
    use super::{Signer, from_base64_url, to_base64_url, write_head};
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};

    #[test]
    fn base64_for_addresses_has_no_padding() {
        assert_eq!(to_base64_url(&[0xfb, 0xff]), "-_8");
        assert_eq!(from_base64_url("-_8"), Some(vec![0xfb, 0xff]));
    }

    #[test]
    fn numbers_take_as_little_room_as_they_can() {
        let mut out = Vec::new();
        write_head(&mut out, 2, 23);
        write_head(&mut out, 2, 24);
        write_head(&mut out, 2, 256);
        assert_eq!(out, [0x57, 0x58, 24, 0x59, 1, 0]);
    }

    #[test]
    fn new_keys_can_be_read_again() {
        let algorithm = &ECDSA_P256_SHA256_ASN1_SIGNING;
        let secret = EcdsaKeyPair::generate_pkcs8(algorithm, &SystemRandom::new()).unwrap();
        let signer = Signer::read(secret.as_ref()).unwrap();
        let (own, public) = signer.public();
        assert_eq!((own.len(), public.len()), (77, 91));
        assert!(signer.sign(b"text").is_some());
    }
}
