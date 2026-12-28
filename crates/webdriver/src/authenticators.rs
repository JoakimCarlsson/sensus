//! Authenticators clients pretend to have, and questions about accounts of
//! other sites.

use crate::failure::{Answer, Failure, fail, invalid};
use crate::schema;
use crate::session::Session;
use json::{Json, object};

/// The members of keys that are bytes, which clients write in another way than
/// the browser.
const BYTES: [&str; 4] = ["credentialId", "privateKey", "userHandle", "largeBlob"];

/// Turns the bytes of a key from base64 for addresses to the plain one.
fn plain(key: &Json) -> Json {
    let mut key = key.clone();
    for name in BYTES {
        if let Some(text) = key.get(name).as_str() {
            let mut text = text.replace('-', "+").replace('_', "/");
            text.push_str(&"=".repeat((4 - text.len() % 4) % 4));
            key.set(name, text);
        }
    }
    key
}

/// Turns the bytes of a key from plain base64 to that for addresses.
fn for_addresses(key: &Json) -> Json {
    let mut key = key.clone();
    for name in BYTES {
        if let Some(text) = key.get(name).as_str() {
            let text = text.replace('+', "-").replace('/', "_");
            key.set(name, text.trim_end_matches('=').to_owned());
        }
    }
    key
}

/// Returns what the browser is told about a new authenticator.
fn options(params: &Json) -> Json {
    let mut options = params.clone();
    let protocol = params.get("protocol").as_str();
    let is_old = protocol == Some("ctap1/u2f");
    options.set("protocol", if is_old { "u2f" } else { "ctap2" });
    let is_present = params.get("isUserConsenting").as_bool() != Some(false);
    options.set("automaticPresenceSimulation", is_present);
    options
}

/// Runs a command about authenticators in the page of a session of the browser.
///
/// # Errors
///
/// Fails when one is not there or a parameter makes no sense.
pub fn run(session: &Session, target: &str, name: &str, names: &[&str], params: &Json) -> Answer {
    let call = |method: &str, params: Json| {
        let answer = session.wire.call(target, method, params);
        answer.map_err(|failure| Failure::new("invalid argument", failure.message))
    };
    if name == "addAuthenticator" {
        schema::verify("classic.addAuthenticator", params)?;
        let options = object! { "options": options(params) };
        let made = call("WebAuthn.addVirtualAuthenticator", options)?;
        return Ok(made.get("authenticatorId").clone());
    }
    let mut sent = object! { "authenticatorId": names[0] };
    if let Some(key) = names.get(1) {
        let named = plain(&object! { "credentialId": *key });
        sent.set("credentialId", named.get("credentialId").clone());
    }
    let method = match name {
        "removeAuthenticator" => "WebAuthn.removeVirtualAuthenticator",
        "getCredentials" => {
            let found = call("WebAuthn.getCredentials", sent)?;
            let shown = found.get("credentials").items().iter().map(for_addresses);
            return Ok(Json::Array(shown.collect()));
        }
        "setVerified" => {
            schema::verify("classic.setVerified", params)?;
            sent.set("isUserVerified", params.get("isUserVerified").clone());
            "WebAuthn.setUserVerified"
        }
        "addCredential" => {
            schema::verify("classic.addCredential", params)?;
            sent.set("credential", plain(params));
            "WebAuthn.addCredential"
        }
        "removeCredentials" => "WebAuthn.clearCredentials",
        "removeCredential" => "WebAuthn.removeCredential",
        _ => {
            schema::verify("classic.setCredential", params)?;
            for (name, value) in params.members() {
                sent.set(name, value.clone());
            }
            "WebAuthn.setCredentialProperties"
        }
    };
    call(method, sent)?;
    Ok(Json::Null)
}

/// Runs a command about the question a page shows about accounts.
///
/// # Errors
///
/// Fails when there is none or a parameter makes no sense.
pub fn run_accounts(session: &Session, window: &str, name: &str, params: &Json) -> Answer {
    let (target, dialog) = {
        let state = session.state();
        let context = state.context(window)?;
        (context.target.clone(), context.dialog.clone())
    };
    match name {
        "setFedCmDelay" => {
            let Some(is_on) = params.get("enabled").as_bool() else {
                return invalid("missing 'enabled'");
            };
            let params = object! { "disableRejectionDelay": !is_on };
            session.wire.call(&target, "FedCm.enable", params)?;
            return Ok(Json::Null);
        }
        "resetFedCmCooldown" => {
            session
                .wire
                .call(&target, "FedCm.resetCooldown", object! {})?;
            return Ok(Json::Null);
        }
        _ => {}
    }
    if dialog.is_null() {
        return fail("no such alert", "no FedCM dialog is currently open");
    }
    let mut sent = object! { "dialogId": dialog.get("dialogId").clone() };
    let method = match name {
        "getFedCmTitle" => {
            let mut shown = object! { "title": dialog.get("title").clone() };
            if !dialog.get("subtitle").is_null() {
                shown.set("subtitle", dialog.get("subtitle").clone());
            }
            return Ok(shown);
        }
        "getFedCmType" => return Ok(dialog.get("dialogType").clone()),
        "getFedCmAccounts" => return Ok(dialog.get("accounts").clone()),
        "chooseFedCmAccount" => {
            let at = params.get("accountIndex").as_f64();
            let count = dialog.get("accounts").items().len() as f64;
            let Some(at) = at.filter(|at| (0.0..count).contains(at)) else {
                return invalid("accountIndex must be the number of an account");
            };
            sent.set("accountIndex", at);
            "FedCm.selectAccount"
        }
        "pressFedCmButton" => {
            let button = params.get("dialogButton");
            if button.as_str().is_none() {
                return invalid("dialogButton must be a string");
            }
            sent.set("dialogButton", button.clone());
            "FedCm.clickDialogButton"
        }
        _ => "FedCm.dismissDialog",
    };
    {
        let mut state = session.state();
        if let Some(at) = state.at(window) {
            state.contexts[at].dialog = Json::Null;
        }
    }
    session.wire.call(&target, method, sent)?;
    Ok(Json::Null)
}
