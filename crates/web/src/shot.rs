//! Pictures of documents.

use crate::canvas::element_canvas;
use crate::info::info as element_info;
use crate::picture::{drawn, with_picture};
use crate::scene::Scene;
use crate::web::Web;
use css::style::Style;
use dom::{NodeRef, Tree, name};
use layout::tree::Page;
use paint::Surface;
pub use render::Shot;
use render::{Highlighted, Stage};
use std::rc::Rc;
use std::sync::Arc;

impl Stage for Scene<'_> {
    fn highlights(&self, node: NodeRef) -> Vec<Highlighted> {
        self.highlighted(node)
    }

    fn is_edited(&self, node: NodeRef) -> bool {
        let focused = crate::document::info(node.owner()).and_then(|info| info.focused.get());
        let is_field = || node.is_html(name::input) || node.is_html(name::textarea);
        focused == Some(node) && (is_field() || crate::html::is_host(node))
    }

    fn shown(&self, node: NodeRef, size: (u32, u32), is_smooth: bool) -> Option<Arc<Surface>> {
        let is_looking = self.web.plays.is_looking();
        if node.is_html(name::canvas) {
            return (!is_looking).then(|| element_canvas(self.web, node).shown());
        }
        let draw = |document: NodeRef| {
            let ratio = self.device().ratio.max(0.1);
            let own = (f64::from(size.0) / ratio, f64::from(size.1) / ratio);
            self.drawn(
                document,
                own,
                size,
                self.style(node).shows_dark(&self.device()),
            )
        };
        if node.is_html(name::video) {
            return self.web.shown_video(node, size, draw);
        }
        let window = element_info(node).and_then(|info| info.window.get());
        if let Some(window) = window {
            let document = self.web.scope_of(window)?.document();
            let (width, height) = self.web.frame_size(window)?;
            let shot = Shot {
                area: [0.0, 0.0, width, height],
                scale: f64::from(size.0) / width.max(1.0),
                base: [0; 4],
            };
            return self.web.shoot(document, &shot).map(Arc::new);
        }
        let loaded = with_picture(node, |shown| shown.loaded.clone())??;
        let loaded = loaded.styled(|| self.style(node));
        let Some(document) = loaded.vector else {
            let own = (loaded.width, loaded.height);
            return self
                .web
                .shown_pixels(&loaded, if is_smooth { size } else { own });
        };
        Some(draw(document))
    }

    fn old_picture(&self, node: NodeRef, name: dom::Atom) -> Option<render::Picture> {
        self.web.old_picture(node, name)
    }

    fn frozen_picture(&self, node: NodeRef) -> Option<render::Picture> {
        self.web.frozen_picture(node)
    }

    fn pixels(&self, address: &str, style: &Rc<Style>) -> Option<Arc<Surface>> {
        let loaded = self.web.style_picture(self.document, address, None)?;
        let loaded = loaded.styled(|| style.clone());
        self.web
            .shown_pixels(&loaded, (loaded.width, loaded.height))
    }

    fn drawn(
        &self,
        document: NodeRef,
        size: (f64, f64),
        pixels: (u32, u32),
        is_dark: bool,
    ) -> Arc<Surface> {
        if let Some(info) = crate::document::info(document) {
            info.is_dark.set(Some(is_dark));
        }
        let moment = self.web.frames_in(document);
        let make = || {
            let Some(root) = crate::document::root_element(document) else {
                return Surface::new(1, 1);
            };
            let scene = self.web.bare_scene(document, self.book());
            render::draw(&scene, root, size, pixels)
        };
        drawn(document, size, pixels, (moment, is_dark), || {
            self.web.with_pixels(make)
        })
    }

    fn address(&self, near: NodeRef, address: &str) -> Option<String> {
        if address.starts_with("data:") {
            return Some(address.to_owned());
        }
        let base = self.web.base_url(near.owner());
        url::Url::parse(address, Some(&base)).map(|url| url.to_string())
    }

    fn target(&self, near: Option<NodeRef>, address: &str) -> Option<NodeRef> {
        let (_, id) = address.split_once('#')?;
        let mut top = near.unwrap_or(self.document);
        while let Some(parent) = top.parent() {
            top = parent;
        }
        let find = |id: &str| {
            let mut nodes = Tree::descendants(top);
            nodes.find(|node| {
                let element = node.as_element();
                let own = element.and_then(|own| own.attribute(name::id));
                own.is_some_and(|own| &*own == id)
            })
        };
        find(id)
    }
}

impl Web {
    /// Draws a picture made of shapes for a program, with the first frames of all
    /// that moves in it. `size` is the size it has by itself, or what it is to
    /// have.
    pub fn draw_still(
        &self,
        document: NodeRef,
        size: (f64, f64),
        pixels: (u32, u32),
    ) -> Arc<Surface> {
        self.with_still(|| {
            self.bare_scene(document, self.book()).drawn(
                document,
                size,
                pixels,
                self.device.get().is_dark,
            )
        })
    }

    /// Paints a part of a document, if a window shows it.
    pub fn shoot(&self, document: NodeRef, shot: &Shot) -> Option<Surface> {
        let (scene, view) = match self.paused_view(document) {
            Some(view) => (self.scene(document)?, view),
            None => self.view_of(document)?,
        };
        if self.plays.is_looking() {
            render::record(&view, &scene, shot, true);
            return None;
        }
        Some(render::paint(&view, &scene, shot))
    }
}
