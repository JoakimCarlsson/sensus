//! Pretending to be another device: the `Emulation` domain.

use crate::agent::{Agent, Session};
use crate::message::{Answer, is_set, nothing, text, unknown};
use json::{Json, object};
use web::hints::Hints;

/// What a client pretends beyond what the engine knows.
#[derive(Clone, Default)]
pub struct Pretence {
    /// The size of the window, if a client chose one.
    pub size: Option<(f64, f64)>,
    /// Whether that size emulates a device, which outlasts changes of the
    /// window around it.
    pub is_emulated: bool,
    /// The color behind pages, if a client chose one.
    pub base: Option<[u8; 4]>,
    /// The deficiency of vision pictures of pages are shown with.
    pub vision: String,
    /// The media features a client chose.
    pub features: Vec<(String, String)>,
}

/// Reads what a client pretends the browser is.
fn hints(given: &Json) -> Option<Hints> {
    let read = |name: &str| given.get(name).as_str().unwrap_or("").to_owned();
    let list = |name: &str| {
        let brands = given.get(name).items().iter().map(|brand| {
            let read = |name: &str| brand.get(name).as_str().unwrap_or("").to_owned();
            (read("brand"), read("version"))
        });
        brands.collect()
    };
    let forms = given.get("formFactors").items().iter();
    (!given.is_null()).then(|| Hints {
        brands: list("brands"),
        versions: list("fullVersionList"),
        is_mobile: is_set(given, "mobile"),
        platform: read("platform"),
        platform_version: read("platformVersion"),
        architecture: read("architecture"),
        bitness: read("bitness"),
        model: read("model"),
        is_inner: is_set(given, "wow64"),
        forms: forms
            .filter_map(|form| form.as_str().map(str::to_owned))
            .collect(),
    })
}

/// Changes what the browser calls itself.
pub fn set_agent(agent: &Agent, params: &Json) -> Answer {
    let name = text(params, "userAgent")?;
    let mut overrides = agent.loader().overrides.borrow_mut();
    overrides.user_agent = Some(name.to_owned()).filter(|name| !name.is_empty());
    let language = params.get("acceptLanguage").as_str();
    overrides.language = language.filter(|text| !text.is_empty()).map(str::to_owned);
    overrides.hints = hints(params.get("userAgentMetadata"));
    let platform = params.get("platform").as_str();
    overrides.platform = platform.filter(|name| !name.is_empty()).map(str::to_owned);
    Ok(nothing())
}

/// Runs a command.
pub fn run(agent: &Agent, session: &Session, name: &str, params: &Json) -> Answer {
    let web = agent.web();
    match name {
        "setDeviceMetricsOverride" => {
            let read = |name: &str| params.get(name).as_f64().filter(|size| *size > 0.0);
            let (width, height) = (read("width"), read("height"));
            let mut device = web.device.get();
            device.width = width.unwrap_or(1280.0);
            device.height = height.unwrap_or(720.0);
            device.screen_width = read("screenWidth").unwrap_or(device.width);
            device.screen_height = read("screenHeight").unwrap_or(device.height);
            device.ratio = read("deviceScaleFactor").unwrap_or(1.0);
            device.is_mobile = is_set(params, "mobile");
            let held = params.get("screenOrientation");
            device.turn = held.get("type").as_str().map(|name| {
                let name = match name {
                    "portraitPrimary" => "portrait-primary",
                    "portraitSecondary" => "portrait-secondary",
                    "landscapeSecondary" => "landscape-secondary",
                    _ => "landscape-primary",
                };
                (name, held.get("angle").as_i64().unwrap_or(0) as i32)
            });
            web.set_device(device);
            let mut pretence = agent.pretence.borrow_mut();
            pretence.size = width.zip(height);
            pretence.is_emulated = pretence.size.is_some();
            Ok(nothing())
        }
        "clearDeviceMetricsOverride" => {
            let fresh = css::media::Device::default();
            let mut device = web.device.get();
            device.width = fresh.width;
            device.height = fresh.height;
            device.screen_width = fresh.screen_width;
            device.screen_height = fresh.screen_height;
            device.ratio = fresh.ratio;
            device.is_mobile = false;
            device.turn = None;
            web.set_device(device);
            let mut pretence = agent.pretence.borrow_mut();
            pretence.size = None;
            pretence.is_emulated = false;
            Ok(nothing())
        }
        "setEmulatedMedia" => {
            let mut device = web.device.get();
            if let Some(media) = params.get("media").as_str() {
                device.is_print = media == "print";
            }
            let given = params.get("features").items();
            let read = |name: &str| {
                let mut given = given.iter();
                let found = given.find(|feature| feature.get("name").as_str() == Some(name));
                found.and_then(|feature| feature.get("value").as_str())
            };
            if !params.get("features").is_null() {
                device.is_dark = read("prefers-color-scheme") == Some("dark");
                device.is_still = read("prefers-reduced-motion") == Some("reduce");
                device.has_contrast = read("prefers-contrast") == Some("more");
                device.has_forced_colors = read("forced-colors") == Some("active");
                let transparency = read("prefers-reduced-transparency");
                device.has_less_transparency = transparency == Some("reduce");
                device.gamut = match read("color-gamut") {
                    Some("p3") => 1,
                    Some("rec2020") => 2,
                    _ => 0,
                };
            }
            web.set_device(device);
            Ok(nothing())
        }
        "setTouchEmulationEnabled" => {
            let mut device = web.device.get();
            let most = params.get("maxTouchPoints").as_i64().unwrap_or(1);
            device.touches = match is_set(params, "enabled") {
                true => u32::try_from(most).unwrap_or(1),
                false => 0,
            };
            web.set_device(device);
            Ok(nothing())
        }
        "setScriptExecutionDisabled" => {
            let mut device = web.device.get();
            device.has_scripts = !is_set(params, "value");
            web.set_device(device);
            Ok(nothing())
        }
        "setUserAgentOverride" => set_agent(agent, params),
        "setDefaultBackgroundColorOverride" => {
            let given = params.get("color");
            let read = |name: &str| given.get(name).as_f64().unwrap_or(0.0);
            let alpha = given.get("a").as_f64().unwrap_or(1.0);
            let base = [
                read("r") as u8,
                read("g") as u8,
                read("b") as u8,
                (alpha * 255.0).round() as u8,
            ];
            let base = (!given.is_null()).then_some(base);
            agent.pretence.borrow_mut().base = base;
            Ok(nothing())
        }
        "setTimezoneOverride" => {
            let zone = text(params, "timezoneId")?.to_owned();
            let locale = agent.loader().overrides.borrow().locale.clone();
            match agent.relocate(zone.clone(), locale) {
                true => Ok(nothing()),
                false => crate::message::fail(format!("Invalid timezone ID: {zone}")),
            }
        }
        "setLocaleOverride" => {
            let locale = params.get("locale").as_str().unwrap_or("").to_owned();
            let zone = agent.loader().overrides.borrow().zone.clone();
            agent.relocate(zone, locale);
            Ok(nothing())
        }
        "setGeolocationOverride" | "clearGeolocationOverride" => {
            let read = |name: &str| params.get(name).as_f64();
            let spot = match (read("latitude"), read("longitude"), read("accuracy")) {
                (Some(latitude), Some(longitude), Some(accuracy)) => Some(web::grants::Spot {
                    latitude,
                    longitude,
                    accuracy,
                    rest: ["altitude", "altitudeAccuracy", "heading", "speed"].map(read),
                }),
                _ => None,
            };
            web.move_to(spot);
            Ok(nothing())
        }
        "canEmulate" => Ok(object! { "result": true }),
        "setIdleOverride" | "clearIdleOverride" => {
            let state = (name == "setIdleOverride").then(|| {
                let user = is_set(params, "isUserActive");
                (user, is_set(params, "isScreenUnlocked"))
            });
            let places: Vec<u32> = {
                let frames = agent.kept.frames.borrow();
                frames.iter().map(|frame| frame.place).collect()
            };
            for window in places
                .into_iter()
                .filter_map(|place| agent.window_at(place))
            {
                web::devices::set_idle(&web, window, state);
            }
            Ok(nothing())
        }
        "setEmulatedVisionDeficiency" => {
            let kind = text(params, "type")?.to_owned();
            agent.pretence.borrow_mut().vision = kind;
            Ok(nothing())
        }
        "setFocusEmulationEnabled" => {
            web.force_focus(is_set(params, "enabled"));
            Ok(nothing())
        }
        "setCPUThrottlingRate"
        | "setHardwareConcurrencyOverride"
        | "setEmulatedOSTextScale"
        | "setEmitTouchEventsForMouse"
        | "setScrollbarsHidden"
        | "setDocumentCookieDisabled"
        | "setAutomationOverride"
        | "setPageScaleFactor"
        | "resetPageScaleFactor"
        | "setVisibleSize"
        | "setSafeAreaInsetsOverride"
        | "setAutoDarkModeOverride"
        | "setDisabledImageTypes" => {
            let _ = session;
            Ok(nothing())
        }
        _ => unknown(&format!("Emulation.{name}")),
    }
}
