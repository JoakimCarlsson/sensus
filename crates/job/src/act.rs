//! What is done with a page before it is read.

use crate::failure::Failure;
use crate::visit::Visit;
use json::Json;
use std::time::Duration;
use web::input::{Act, Mouse};
use web::keys::Stroke;

/// Finds an element, brings it into view and returns the point of it that can be
/// clicked, or nothing if there is none yet.
const AIM: &str = "((selector) => {
    const node = document.querySelector(selector);
    if (!node || node.disabled) return null;
    const inside = () => {
        const box = [...node.getClientRects()].find((box) => box.width > 0 && box.height > 0);
        if (!box) return null;
        const [left, top] = [Math.max(box.left, 0), Math.max(box.top, 0)];
        const [right, bottom] = [Math.min(box.right, innerWidth), Math.min(box.bottom, innerHeight)];
        return right > left && bottom > top ? [(left + right) / 2, (top + bottom) / 2] : null;
    };
    if (!inside()) node.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    const point = inside();
    if (!point) return null;
    const hit = document.elementFromPoint(...point);
    return hit && (node.contains(hit) || hit.contains(node) || hit.getRootNode() !== document)
        ? point : null;
})";

/// Chooses an option by its value. Returns whether there is one.
const CHOOSE: &str = "((selector, value) => {
    const node = document.querySelector(selector);
    const option = [...(node?.options ?? [])].find((own) => own.value === value && !own.disabled);
    if (!option || node.disabled) return false;
    if (!option.selected) {
        if (!node.multiple) node.selectedIndex = option.index;
        option.selected = true;
        node.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
        node.dispatchEvent(new Event('change', { bubbles: true }));
    }
    return true;
})";

/// Something that is done with a page.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Click an element.
    Click(String),
    /// Click an element and type a text.
    Type(String, String),
    /// Press a key.
    Press(String),
    /// Choose an option by its value.
    Select(String, String),
    /// Move the mouse over an element.
    Hover(String),
    /// Turn the wheel over an element or the middle of the window.
    Scroll(Option<String>, f64, f64),
    /// Wait for an element.
    WaitFor(String),
    /// Wait some time.
    Delay(Duration),
    /// Run a program.
    Evaluate(String),
}

impl Action {
    /// Reads an action from JSON.
    ///
    /// # Errors
    ///
    /// Fails when it is none.
    pub fn parse(json: &Json) -> Result<Action, Failure> {
        let bad = || Failure::new("bad_request", format!("bad action {json}"));
        let read = |name: &str| json.get(name).as_str().map(str::to_owned);
        let (name, first) = json.members().first().ok_or_else(bad)?;
        let whole = || first.as_str().map(str::to_owned).ok_or_else(bad);
        Ok(match name.as_str() {
            "click" => Action::Click(whole()?),
            "type" => Action::Type(whole()?, read("text").ok_or_else(bad)?),
            "press" => Action::Press(whole()?),
            "select" => Action::Select(whole()?, read("value").ok_or_else(bad)?),
            "hover" => Action::Hover(whole()?),
            "scroll" => {
                let by = |name: &str| first.get(name).as_f64().unwrap_or(0.0);
                let selector = first.get("selector").as_str().map(str::to_owned);
                Action::Scroll(selector, by("x"), by("y"))
            }
            "wait_for" | "wait-for" => Action::WaitFor(whole()?),
            "delay_ms" => {
                let time = first.as_f64().filter(|time| (0.0..=3.6e6).contains(time));
                Action::Delay(Duration::from_secs_f64(time.ok_or_else(bad)? / 1000.0))
            }
            "evaluate" => Action::Evaluate(whole()?),
            "text" | "value" => {
                let mut json = json.clone();
                if let Json::Object(members) = &mut json {
                    members.rotate_left(1);
                }
                let is_known = json
                    .members()
                    .first()
                    .is_some_and(|(name, _)| ["type", "select"].contains(&name.as_str()));
                return if is_known {
                    Action::parse(&json)
                } else {
                    Err(bad())
                };
            }
            _ => return Err(bad()),
        })
    }
}

/// Returns a call of a function with texts.
fn call(function: &str, texts: &[&str]) -> String {
    let list: Vec<String> = texts
        .iter()
        .map(|text| Json::from(*text).to_string())
        .collect();
    format!("{function}({})", list.join(","))
}

impl Visit {
    /// Waits until an element can be used and returns a point of it.
    fn aim(&self, selector: &str) -> Result<(f64, f64), Failure> {
        let source = call(AIM, &[selector]);
        let point = self.poll(&source, |found| !found.is_null())?;
        let point = point.ok_or_else(|| Failure::new("no_such_element", selector))?;
        let read = |at: usize| point.items().get(at).and_then(Json::as_f64).unwrap_or(0.0);
        Ok((read(0), read(1)))
    }

    /// Uses the mouse at a point.
    fn mouse(&self, act: Act, (x, y): (f64, f64)) {
        let (button, clicks) = match act {
            Act::Move => (-1, 0),
            _ => (0, 1),
        };
        let held = 0;
        if let Some(window) = self.page.web.main_window() {
            let done = Mouse {
                act,
                x,
                y,
                button,
                clicks,
                held,
            };
            self.page.web.use_mouse(window, &done);
        }
    }

    /// Clicks an element.
    fn click(&self, selector: &str) -> Result<(), Failure> {
        let point = self.aim(selector)?;
        for act in [Act::Move, Act::Press, Act::Release] {
            self.mouse(act, point);
        }
        Ok(())
    }

    /// Presses and releases a key, with others that are held, as in
    /// `Control+a`.
    fn press(&self, name: &str) -> Result<(), Failure> {
        let bad = || Failure::new("bad_request", format!("unknown key {name}"));
        let split = name.rfind('+').filter(|at| *at > 0 && name.len() > 1);
        let (holders, key) = match split {
            Some(at) if at + 1 == name.len() => (name[..at].trim_end_matches('+'), "+"),
            Some(at) => (&name[..at], &name[at + 1..]),
            None => ("", name),
        };
        let mut held = 0;
        for holder in holders.split('+').filter(|holder| !holder.is_empty()) {
            held |= match holder {
                "Alt" => 1,
                "Control" | "ControlOrMeta" => 2,
                "Meta" => 4,
                "Shift" => 8,
                _ => return Err(bad()),
            };
        }
        let mut stroke = Stroke::named(key).ok_or_else(bad)?;
        stroke.held = held;
        let Some(window) = self.page.web.main_window() else {
            return Ok(());
        };
        if self.page.web.key_down(window, &stroke) && !stroke.text.is_empty() {
            self.page.web.key_text(window, &stroke);
        }
        self.page.web.key_up(window, &stroke);
        Ok(())
    }

    /// Does something with the page.
    ///
    /// # Errors
    ///
    /// Fails when an element is not there or cannot be used in time, and when a
    /// program throws.
    pub fn act(&self, action: &Action) -> Result<(), Failure> {
        match action {
            Action::Click(selector) => self.click(selector)?,
            Action::Type(selector, text) => {
                self.click(selector)?;
                for letter in text.chars() {
                    let name = letter.to_string();
                    if Stroke::named(&name).is_some() {
                        self.press(&name)?;
                    } else if let Some(window) = self.page.web.main_window() {
                        self.page.web.insert_text(window, &name);
                    }
                }
            }
            Action::Press(name) => self.press(name)?,
            Action::Select(selector, value) => {
                let source = call(CHOOSE, &[selector, value]);
                let done = self.poll(&source, |found| found.as_bool() == Some(true))?;
                if done.is_none() {
                    return Err(Failure::new(
                        "no_such_element",
                        format!("{selector} {value}"),
                    ));
                }
            }
            Action::Hover(selector) => {
                let point = self.aim(selector)?;
                self.mouse(Act::Move, point);
            }
            Action::Scroll(selector, x, y) => {
                let device = self.page.web.device.get();
                let point = match selector {
                    Some(selector) => self.aim(selector)?,
                    None => (device.width / 2.0, device.height / 2.0),
                };
                if let Some(window) = self.page.web.main_window() {
                    self.page.web.use_wheel(window, point, (*x, *y), 0);
                }
            }
            Action::WaitFor(selector) => self.wait_for(selector)?,
            Action::Delay(time) => self.pass(*time),
            Action::Evaluate(source) => {
                self.evaluate(source)?;
            }
        }
        self.catch_up();
        Ok(())
    }
}
