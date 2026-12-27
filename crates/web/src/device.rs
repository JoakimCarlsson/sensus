//! Changes of what a page is shown on.

use crate::event::fire;
use crate::web::Web;
use css::media::Device;
use js::object::Obj;

impl Web {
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
