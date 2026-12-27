//! Changes of what a page is shown on.

use crate::event::fire;
use crate::web::Web;
use css::media::Device;
use js::object::Obj;
use js::value::Value;

/// Returns how a screen is held and the angle it was turned by.
pub fn turn_of(device: &Device) -> (&'static str, i32) {
    let is_wide = device.screen_width >= device.screen_height;
    let name = if is_wide {
        "landscape-primary"
    } else {
        "portrait-primary"
    };
    device.turn.unwrap_or((name, 0))
}

impl Web {
    /// Gives a window what only those on small devices have.
    pub fn add_mobile_members(&self, global: Obj) {
        let key = self.key("orientation");
        if !self.device.get().is_mobile {
            return;
        }
        self.in_realm(self.realm_of_window(global), || {
            let read: js::vm::NativeFn = |vm, _| {
                let (_, angle) = turn_of(&Web::of(vm).device.get());
                Ok(Value::int(if angle > 180 { angle - 360 } else { angle }))
            };
            let getter = self.new_native(self.key("get orientation"), 0, read, Vec::new());
            let made = js::object::Accessor::new(self, getter.into(), Value::UNDEFINED);
            global.add(self, key, Value::cell(made), crate::bind::ACCESSOR);
        });
    }

    /// Returns the windows of all pages.
    fn all_windows(&self) -> Vec<Obj> {
        let globals = self.roots.globals.borrow();
        let is_window = |global: &&Obj| {
            let scope = self.scope_of(**global);
            scope.is_some_and(|scope| scope.window.is_some())
        };
        globals.iter().filter(is_window).copied().collect()
    }

    /// Fires an event at a window in its own realm.
    fn fire_in(&self, global: Obj, kind: &str) {
        if let Some(scope) = self.scope_of(global) {
            self.in_realm(scope.realm(), || fire(self, global, kind, 0));
        }
    }

    /// Shows pages on something else, and tells programs.
    pub fn set_device(&self, device: Device) {
        let before = self.device.replace(device);
        if before == device {
            return;
        }
        crate::info::bump();
        if device.is_mobile && !before.is_mobile {
            for global in self.all_windows() {
                self.add_mobile_members(global);
            }
        }
        if turn_of(&before) != turn_of(&device) {
            for global in self.all_windows() {
                self.fire_in(global, "orientationchange");
            }
        }
        if (before.width, before.height) != (device.width, device.height) {
            for global in self.all_windows() {
                if self.frame_size(global).is_none() {
                    self.fire_in(global, "resize");
                }
            }
        }
        self.want_frame();
    }

    /// Notes that the network is gone or back, and tells programs.
    pub fn tell_online(&self, is_online: bool) {
        if self.is_online.replace(is_online) == is_online {
            return;
        }
        let kind = if is_online { "online" } else { "offline" };
        for global in self.all_windows() {
            self.fire_in(global, kind);
        }
    }

    /// Returns the languages the user reads, the best first.
    pub fn languages(&self) -> Vec<String> {
        let given = self.client.language();
        given
            .split(',')
            .filter_map(|part| part.split(';').next())
            .map(|part| part.trim().to_owned())
            .filter(|part| !part.is_empty())
            .collect()
    }
}
