//! The choices of devices pages wait for: the `DeviceAccess` domain.

use crate::agent::{Agent, Session, Topic};
use crate::message::{Answer, fail, nothing, text, unknown};
use json::{Json, object};
use std::rc::Rc;

impl Agent {
    /// Returns the places of the frames.
    fn places(&self) -> Vec<u32> {
        let frames = self.kept.frames.borrow();
        frames.iter().map(|frame| frame.place).collect()
    }

    /// Tells clients about the choices of devices that pages began to wait for.
    pub fn settle_prompts(&self) {
        for place in self.places() {
            if self.listeners(place, Topic::DeviceAccess).is_empty() {
                continue;
            }
            let Some(window) = self.window_at(place) else {
                continue;
            };
            for prompt in web::devices::asked(&self.web(), window) {
                self.emit(
                    place,
                    Topic::DeviceAccess,
                    "DeviceAccess.deviceRequestPrompted",
                    || {
                        let devices = prompt.devices.iter().map(|(address, name)| {
                            object! { "id": address.clone(), "name": name.clone() }
                        });
                        object! {
                            "id": prompt.number.to_string(),
                            "devices": Json::Array(devices.collect()),
                        }
                    },
                );
            }
        }
    }
}

/// Runs a command of the `DeviceAccess` domain.
pub fn run(agent: &Agent, session: &Rc<Session>, name: &str, params: &Json) -> Answer {
    match name {
        "enable" | "disable" => {
            session.follow(Topic::DeviceAccess, name == "enable");
            Ok(nothing())
        }
        "selectPrompt" | "cancelPrompt" => {
            let number = text(params, "id")?.parse().unwrap_or(0);
            let device = params.get("deviceId").as_str();
            let is_known = agent.places().into_iter().any(|place| {
                agent.window_at(place).is_some_and(|window| {
                    web::devices::choose(&agent.web(), window, number, device)
                })
            });
            match is_known {
                true => Ok(nothing()),
                false => fail("Cannot find prompt with the given id."),
            }
        }
        _ => unknown(&format!("DeviceAccess.{name}")),
    }
}
