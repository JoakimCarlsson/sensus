//! `navigator.credentials`, and signing in with an account of another site.

use crate::bind::{Class, call};
use crate::fetching::{Mode, Redirect, Request};
use crate::idl::Interface;
use crate::object::data;
use crate::passkeys;
use crate::web::Web;
use gc::{AnyGc, Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, Vm};
use json::Json;
use url::Url;

/// What pages are told when there is no token.
const NO_TOKEN: &str = "Error retrieving a token.";

/// A site that knows its users, and what a page wants from it.
#[derive(Clone)]
struct Provider {
    /// Where it describes itself.
    config: Url,
    /// Where it says who a user is.
    assertion: Url,
    /// What it knows the page by.
    client: String,
    /// What has to be in the token.
    nonce: Option<String>,
    /// What the page knows it by, as JSON.
    params: Option<String>,
}

/// A question of the browser which account to use.
pub struct Dialog {
    /// Its name.
    pub id: String,
    /// The window that asks.
    pub global: Obj,
    /// What the page gets.
    promise: Obj,
    /// The accounts.
    pub accounts: Vec<Json>,
    /// What it says above.
    pub title: String,
    /// Whether it says that something went wrong.
    pub is_error: bool,
    /// The site with the accounts.
    provider: Provider,
}

unsafe impl Trace for Dialog {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.promise.trace(marker);
    }
}

impl Dialog {
    /// Returns where the site with the accounts describes itself.
    pub fn config(&self) -> String {
        self.provider.config.to_string()
    }

    /// Returns where users sign in there.
    pub fn origin(&self) -> String {
        self.provider.config.origin()
    }

    /// Reports whether an account was used for the page before.
    pub fn is_known(&self, account: &Json) -> bool {
        let known = account.get("approved_clients").items();
        known
            .iter()
            .any(|client| client.as_str() == Some(&self.provider.client))
    }
}

/// The data of an `IdentityCredential`.
struct TokenData {
    /// What the site says.
    token: Value,
    /// Where it describes itself.
    config: String,
}

unsafe impl Trace for TokenData {
    fn trace(&self, marker: &mut Marker) {
        self.token.trace(marker);
    }
}

/// Returns the name of a site without what is in front of it.
fn site_name(url: &Url) -> String {
    let host = url.hostname();
    url::registrable_domain(&host).unwrap_or(&host).to_owned()
}

/// Returns an object that is held.
fn object_of(cell: AnyGc) -> Obj {
    unsafe { Gc::from_ptr(cell.as_ptr().cast()) }
}

/// Tells a page that there is no token.
fn refuse(web: &Web, global: Obj, promise: Obj) {
    web.in_realm(web.realm_of_window(global), || {
        let error = crate::error::new_exception(web, "NetworkError", NO_TOKEN);
        web.reject_promise(promise, error.into());
    });
}

/// Asks a site for JSON on behalf of the browser and does something with it,
/// or refuses what the page wanted.
fn ask(
    web: &Web,
    request: Request,
    (global, promise): (Obj, Obj),
    work: impl FnOnce(&Web, Obj, Obj, Json) + 'static,
) {
    let held = vec![global.erase(), promise.erase()];
    web.fetch(request, held, move |web, held, outcome| {
        let (global, promise) = (object_of(held[0]), object_of(held[1]));
        let response = outcome.ok().filter(|response| response.is_ok());
        let response = response.filter(|own| own.mime().is_some_and(|mime| mime.is_json()));
        let read = response.and_then(|response| {
            let text = String::from_utf8(response.body).ok()?;
            Json::parse(&text).ok()
        });
        match read {
            Some(read) => work(web, global, promise, read),
            None => refuse(web, global, promise),
        }
    });
}

/// Returns a request for a site with accounts.
fn request_to(web: &Web, url: Url, sends_cookies: bool) -> Request {
    let mut request = web.request(web.document(), url, "webidentity");
    request.mode = Mode::NoCors;
    request.redirect = Redirect::Error;
    request.referrer = None;
    request.sends_cookies = sends_cookies;
    let accept = ("Accept".to_owned(), "application/json".to_owned());
    request.headers.push(accept);
    request
}

/// Asks the user for an account of another site.
///
/// # Errors
///
/// Fails when the page names no site, or one that is not safe.
fn sign_in(web: &Web, options: Value) -> Result {
    let list = web.field(options, "providers").as_object();
    let list = list.map(|list| web.list_of(list)).transpose()?;
    let Some(own) = list.as_ref().and_then(|list| list.first().copied()) else {
        let why = "Need at least one identity provider.";
        return Err(web.fail(js::vm::ErrorKind::Type, why));
    };
    let read = |name: &str| web.string_field(own, name);
    let base = web.base_url(web.document());
    let config = read("configURL").and_then(|url| Url::parse(&url, Some(&base)));
    let is_local = |url: &Url| {
        let host = url.hostname();
        host == "localhost" || host.ends_with(".localhost") || host == "127.0.0.1"
    };
    let config = config.filter(|url| url.scheme() == "https" || is_local(url));
    let Some(config) = config else {
        let why = "configURL is invalid";
        return Err(web.fail_dom("InvalidStateError", why));
    };
    let params = web.field(own, "params");
    let params = match params.as_object() {
        Some(params) => {
            let text = web.stringify(params.into(), Value::UNDEFINED, Value::UNDEFINED)?;
            text.as_string().map(|text| text.to_string())
        }
        None => None,
    };
    let word = web.string_field(options, "context");
    let verb = match word.as_deref() {
        Some("signup") => "Sign up to",
        Some("use") => "Use",
        Some("continue") => "Continue to",
        _ => "Sign in to",
    };
    let (client, nonce) = (read("clientId").unwrap_or_default(), read("nonce"));
    let promise = web.new_promise();
    let global = web.realm().global;
    let request = request_to(web, config.clone(), false);
    ask(
        web,
        request,
        (global, promise),
        move |web, global, promise, own| {
            let read = |name: &str| Url::parse(own.get(name).as_str()?, Some(&config));
            let is_near = |url: &Url| url.origin() == config.origin();
            let accounts = read("accounts_endpoint").filter(is_near);
            let assertion = read("id_assertion_endpoint").filter(is_near);
            let Some((accounts, assertion)) = accounts.zip(assertion) else {
                return refuse(web, global, promise);
            };
            let provider = Provider {
                config,
                assertion,
                client,
                nonce,
                params,
            };
            web.in_realm(web.realm_of_window(global), || {
                let request = request_to(web, accounts, true);
                ask(
                    web,
                    request,
                    (global, promise),
                    move |web, global, promise, own| {
                        let accounts = own.get("accounts").items().to_vec();
                        if accounts.is_empty() {
                            return refuse(web, global, promise);
                        }
                        let page = Url::parse(&web.origin_of(global), None);
                        let page = page.map(|url| site_name(&url)).unwrap_or_default();
                        let title = format!("{verb} {page} with {}", site_name(&provider.config));
                        let dialog = Dialog {
                            id: crate::random::uuid(),
                            global,
                            promise,
                            accounts,
                            title,
                            is_error: false,
                            provider,
                        };
                        web.show_dialog(dialog);
                    },
                );
            });
        },
    );
    Ok(promise.into())
}

impl Web {
    /// Asks the user something about accounts, in place of what was asked
    /// before.
    fn show_dialog(&self, dialog: Dialog) {
        if let Some(old) = self.roots.dialog.replace(Some(dialog)) {
            refuse(self, old.global, old.promise);
        }
        self.tell(|watcher| watcher.asks_account(self));
    }

    /// Uses an account for the page that asks. Returns whether there is such a
    /// question and such an account.
    pub fn choose_account(&self, id: &str, at: usize) -> bool {
        let is_this =
            |dialog: &mut Dialog| dialog.id == id && !dialog.is_error && at < dialog.accounts.len();
        let Some(dialog) = self.roots.dialog.borrow_mut().take_if(is_this) else {
            return false;
        };
        let account = &dialog.accounts[at];
        let name = account.get("id").as_str().unwrap_or("");
        let is_new = (!dialog.is_known(account)).to_string();
        let own = &dialog.provider;
        let mut fields = vec![
            ("client_id", own.client.as_str()),
            ("account_id", name),
            ("disclosure_text_shown", &is_new),
            ("is_auto_selected", "false"),
        ];
        fields.extend(own.nonce.as_deref().map(|nonce| ("nonce", nonce)));
        fields.extend(own.params.as_deref().map(|params| ("params", params)));
        let body = url::serialize_form(fields, encoding::Encoding::UTF_8);
        let held = vec![dialog.global.erase(), dialog.promise.erase()];
        let request = self.in_realm(self.realm_of_window(dialog.global), || {
            let mut request = request_to(self, dialog.provider.assertion.clone(), true);
            request.method = "POST".to_owned();
            let kind = "application/x-www-form-urlencoded".to_owned();
            request.headers.push(("Content-Type".to_owned(), kind));
            request.body = Some(body.into_bytes());
            request
        });
        self.fetch(request, held, move |web, _, outcome| {
            let response = outcome.ok().filter(|response| response.is_ok());
            let text = response.and_then(|response| String::from_utf8(response.body).ok());
            let read = text.and_then(|text| Json::parse(&text).ok());
            let token = read.map(|read| read.get("token").clone());
            let Some(token) = token.filter(|token| !token.is_null()) else {
                let site = site_name(&dialog.provider.config);
                return web.show_dialog(Dialog {
                    title: format!("Can't continue with {site}"),
                    is_error: true,
                    accounts: Vec::new(),
                    ..dialog
                });
            };
            web.in_realm(web.realm_of_window(dialog.global), || {
                let token = web.parse_json(&token.to_string());
                let made = TokenData {
                    token: token.unwrap_or_else(|_| web.take_exception()),
                    config: dialog.config(),
                };
                let made = web.new_platform(Interface::named("IdentityCredential"), made);
                web.resolve_promise(dialog.promise, made.into());
            });
        });
        true
    }

    /// Closes the question about accounts. Returns whether there was one.
    pub fn dismiss_dialog(&self, id: &str) -> bool {
        let dialog = self.roots.dialog.borrow_mut().take_if(|own| own.id == id);
        let Some(dialog) = dialog else {
            return false;
        };
        refuse(self, dialog.global, dialog.promise);
        true
    }
}

/// Rejects what a page waits for because its signal was aborted.
fn stop(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let objects = args.capture(0).as_object().zip(args.capture(1).as_object());
    let (promise, signal) = objects.expect("both are objects");
    let reason = crate::abort::reason(signal).unwrap_or(Value::UNDEFINED);
    web.reject_promise(promise, reason);
    Ok(Value::UNDEFINED)
}

/// Does what a page asks for unless its signal is aborted before.
///
/// # Errors
///
/// Fails when that does or the signal is aborted.
fn with_signal(web: &Web, options: Value, work: impl FnOnce() -> Result) -> Result {
    let Some(signal) = web.field(options, "signal").as_object() else {
        return work();
    };
    if let Some(reason) = crate::abort::reason(signal) {
        return Err(web.throw(reason));
    }
    let result = work()?;
    let promise = web.new_promise();
    web.resolve_promise(promise, result);
    let captures = vec![promise.into(), signal.into()];
    let stop = web.new_native(web.key(""), 0, stop, captures);
    crate::abort::add_algorithm(signal, stop.into());
    Ok(promise.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[call("credentials", |web, this, _| {
            let interface = Interface::named("CredentialsContainer");
            web.kept(this, "credentials", || Ok(web.new_platform(interface, ())))
        })],
    ),
    (
        "CredentialsContainer",
        &[
            call("get", |web, _, args| {
                with_signal(web, args[0], || {
                    let identity = web.field(args[0], "identity");
                    if identity.as_object().is_some() {
                        return sign_in(web, identity);
                    }
                    let key = web.field(args[0], "publicKey");
                    if key.as_object().is_some() {
                        let how = web.string_field(args[0], "mediation");
                        return passkeys::get(web, key, how.as_deref() == Some("conditional"));
                    }
                    Ok(Value::NULL)
                })
            }),
            call("create", |web, _, args| {
                with_signal(web, args[0], || {
                    let key = web.field(args[0], "publicKey");
                    if key.as_object().is_some() {
                        return passkeys::create(web, key);
                    }
                    let why = "Only exactly one of 'password', 'federated', and 'publicKey' \
                               credential types are currently supported.";
                    Err(web.fail_dom("NotSupportedError", why))
                })
            }),
            call("store", |web, _, _| {
                let why = "Store operation not permitted for this credential type.";
                Err(web.fail_dom("NotSupportedError", why))
            }),
            call("preventSilentAccess", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
    (
        "Credential",
        &[
            call("id", |web, this, _| {
                Ok(web.text(&passkeys::name_of(&this).unwrap_or_default()))
            }),
            call("type", |web, this, _| {
                Ok(web.text(match data::<TokenData>(&this) {
                    Some(_) => "identity",
                    None => "public-key",
                }))
            }),
            call("isConditionalMediationAvailable", |_, _, _| {
                Ok(Value::FALSE)
            }),
        ],
    ),
    (
        "IdentityCredential",
        &[
            call("token", |_, this, _| {
                Ok(data::<TokenData>(&this)
                    .expect("the interface was checked")
                    .token)
            }),
            call("isAutoSelected", |_, _, _| Ok(Value::FALSE)),
            call("configURL", |web, this, _| {
                let own = data::<TokenData>(&this).expect("the interface was checked");
                Ok(web.text(&own.config))
            }),
        ],
    ),
];
