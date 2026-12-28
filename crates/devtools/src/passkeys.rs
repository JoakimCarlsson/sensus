//! The domains `WebAuthn` and `FedCm`: authenticators a client pretends to have,
//! and questions about accounts of other sites.

use crate::agent::{Agent, Topic};
use crate::message::{Answer, Failure, invalid, is_set, nothing, text, unknown};
use json::{Json, object};
use web::coding::{from_base64, to_base64};
use web::identity::Dialog;
use web::passkeys::{Authenticator, Passkey, is_secret};

/// Describes a key.
pub fn describe(key: &Passkey) -> Json {
    let mut shown = object! {
        "credentialId": to_base64(&key.id),
        "isResidentCredential": key.is_resident,
        "rpId": key.site.clone(),
        "privateKey": to_base64(&key.secret),
        "signCount": key.count,
        "backupEligibility": key.is_movable,
        "backupState": key.is_moved,
    };
    let texts = [
        ("userHandle", key.user.as_deref().map(to_base64)),
        ("largeBlob", key.blob.as_deref().map(to_base64)),
        ("userName", key.names.0.clone()),
        ("userDisplayName", key.names.1.clone()),
    ];
    for (name, value) in texts {
        if let Some(value) = value {
            shown.set(name, value);
        }
    }
    shown
}

/// Reads a key a client describes.
///
/// # Errors
///
/// Fails when a member is missing or the key cannot be used.
fn read(given: &Json) -> Result<Passkey, Failure> {
    let bytes = |name: &str| {
        let own = given.get(name).as_str();
        own.and_then(|own| from_base64(own.as_bytes()))
    };
    let words = |name: &str| given.get(name).as_str().map(str::to_owned);
    let count = given.get("signCount").as_f64().unwrap_or(0.0);
    let secret = bytes("privateKey").unwrap_or_default();
    if !is_secret(&secret) {
        return invalid("The private key is not valid");
    }
    let Some(site) = words("rpId") else {
        return invalid("The Credential ID must have a RP ID");
    };
    Ok(Passkey {
        id: bytes("credentialId").unwrap_or_default(),
        is_resident: is_set(given, "isResidentCredential"),
        site,
        secret,
        user: bytes("userHandle"),
        names: (words("userName"), words("userDisplayName")),
        count: count as u32,
        blob: bytes("largeBlob"),
        is_movable: is_set(given, "backupEligibility"),
        is_moved: is_set(given, "backupState"),
    })
}

/// Runs a command of `WebAuthn`.
pub fn run(agent: &Agent, name: &str, params: &Json) -> Answer {
    let mut all = agent.web().authenticators.borrow_mut();
    match name {
        "enable" => return Ok(nothing()),
        "disable" => {
            all.clear();
            return Ok(nothing());
        }
        "addVirtualAuthenticator" => {
            let given = params.get("options");
            let id = web::random::uuid();
            all.push(Authenticator {
                id: id.clone(),
                is_old: given.get("protocol").as_str() == Some("u2f"),
                transport: text(given, "transport")?.to_owned(),
                has_resident_key: is_set(given, "hasResidentKey"),
                has_verification: is_set(given, "hasUserVerification"),
                is_verified: is_set(given, "isUserVerified"),
                is_present: is_set(given, "automaticPresenceSimulation"),
                backup: (
                    is_set(given, "defaultBackupEligibility"),
                    is_set(given, "defaultBackupState"),
                ),
                keys: Vec::new(),
            });
            return Ok(object! { "authenticatorId": id });
        }
        _ => {}
    }
    let id = text(params, "authenticatorId")?;
    let Some(at) = all.iter().position(|one| one.id == id) else {
        return invalid("Could not find a Virtual Authenticator matching the ID");
    };
    if name == "removeVirtualAuthenticator" {
        all.remove(at);
        return Ok(nothing());
    }
    let own = &mut all[at];
    let place = || {
        let wanted = params.get("credentialId").as_str();
        let wanted = wanted.and_then(|id| from_base64(id.as_bytes()));
        let found = own
            .keys
            .iter()
            .position(|key| Some(&key.id) == wanted.as_ref());
        found.map_or_else(
            || invalid("Could not find a credential matching the ID"),
            Ok,
        )
    };
    match name {
        "addCredential" => {
            let key = read(params.get("credential"))?;
            if key.is_resident && key.user.is_none() {
                return invalid("User Handle is required for Resident Credential");
            }
            if key.is_resident && (own.is_old || !own.has_resident_key) {
                return invalid("The Virtual Authenticator does not support Resident Credentials.");
            }
            own.keys.retain(|known| known.id != key.id);
            own.keys.push(key);
        }
        "getCredential" => return Ok(object! { "credential": describe(&own.keys[place()?]) }),
        "getCredentials" => {
            let shown = own.keys.iter().map(describe).collect();
            return Ok(object! { "credentials": Json::Array(shown) });
        }
        "removeCredential" => {
            let place = place()?;
            own.keys.remove(place);
        }
        "clearCredentials" => own.keys.clear(),
        "setUserVerified" => own.is_verified = is_set(params, "isUserVerified"),
        "setAutomaticPresenceSimulation" => own.is_present = is_set(params, "enabled"),
        "setCredentialProperties" => {
            let place = place()?;
            let key = &mut own.keys[place];
            if let Some(is_movable) = params.get("backupEligibility").as_bool() {
                key.is_movable = is_movable;
            }
            if let Some(is_moved) = params.get("backupState").as_bool() {
                key.is_moved = is_moved;
            }
            if let Some(count) = params.get("signCount").as_f64() {
                key.count = count as u32;
            }
        }
        _ => return unknown(&format!("WebAuthn.{name}")),
    }
    Ok(nothing())
}

/// Describes a question about accounts.
pub fn show(dialog: &Dialog) -> Json {
    let accounts = dialog.accounts.iter().map(|account| {
        let read = |name: &str| account.get(name).as_str().unwrap_or("").to_owned();
        object! {
            "accountId": read("id"),
            "email": read("email"),
            "name": read("name"),
            "givenName": read("given_name"),
            "pictureUrl": read("picture"),
            "idpConfigUrl": dialog.config(),
            "idpLoginUrl": dialog.origin(),
            "loginState": if dialog.is_known(account) { "SignIn" } else { "SignUp" },
        }
    });
    object! {
        "dialogId": dialog.id.clone(),
        "dialogType": if dialog.is_error { "Error" } else { "AccountChooser" },
        "accounts": Json::Array(accounts.collect()),
        "title": dialog.title.clone(),
    }
}

/// Runs a command of `FedCm`.
pub fn run_accounts(agent: &Agent, name: &str, params: &Json) -> Answer {
    let web = agent.web();
    let is_done = match name {
        "enable" => {
            let shown = web.roots.dialog.borrow().as_ref().map(show);
            if let Some(shown) = shown {
                agent.tell_dialog("FedCm.dialogShown", &shown);
            }
            true
        }
        "disable" | "resetCooldown" => true,
        "selectAccount" => {
            let at = params.get("accountIndex").as_f64().unwrap_or(-1.0);
            at >= 0.0 && web.choose_account(text(params, "dialogId")?, at as usize)
        }
        "dismissDialog" | "clickDialogButton" => {
            let id = text(params, "dialogId")?.to_owned();
            let is_done = web.dismiss_dialog(&id);
            if is_done {
                agent.tell_dialog("FedCm.dialogClosed", &object! { "dialogId": id });
            }
            is_done
        }
        _ => return unknown(&format!("FedCm.{name}")),
    };
    match is_done {
        true => Ok(nothing()),
        false => invalid("Dialog ID does not match current dialog"),
    }
}

impl Agent {
    /// Tells those who want to know about a question about accounts.
    pub fn tell_dialog(&self, method: &str, shown: &Json) {
        let place = {
            let dialog = self.web().roots.dialog.borrow();
            dialog
                .as_ref()
                .map(|dialog| self.web().place_number(dialog.global))
        };
        let place = place.unwrap_or_else(|| self.first_place());
        self.emit(place, Topic::Accounts, method, || shown.clone());
    }

    /// Returns the place of the first window.
    fn first_place(&self) -> u32 {
        let window = self.web().main_window();
        window.map_or(0, |window| self.web().place_number(window))
    }
}
