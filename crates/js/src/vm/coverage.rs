//! Which functions of which scripts ran. Functions are compiled when they are
//! first called, so this costs nothing while programs run.

use super::Vm;
use crate::code::{Script, Template};
use gc::{Gc, Trace};
use std::cell::RefCell;
use std::rc::Rc;

/// What is told about a script as it is read.
pub type Tell = Rc<dyn Fn(&Script)>;

/// The scripts that were read since somebody asked to know.
#[derive(Default)]
pub struct Watch {
    /// The function at the top of each script.
    tops: Rc<RefCell<Vec<Gc<Template>>>>,
    /// Who is told about new scripts.
    tell: RefCell<Option<Tell>>,
}

/// A function of a script.
pub struct Ran {
    /// The name; empty for the script itself.
    pub name: String,
    /// The offset of its first character, in UTF-16 units.
    pub start: usize,
    /// The offset after its last character.
    pub end: usize,
    /// Whether it was called.
    pub was_called: bool,
}

/// Returns the offset in UTF-16 units of an offset in bytes.
fn units(source: &[u8], offset: usize) -> usize {
    let before = &source[..offset.min(source.len())];
    String::from_utf8_lossy(before).encode_utf16().count()
}

impl Vm {
    /// Starts to note the scripts that are read, unless that happens already.
    pub fn watch_scripts(&self) {
        let mut watch = self.watch.borrow_mut();
        if watch.is_some() {
            return;
        }
        let made = Watch::default();
        let tops = Rc::clone(&made.tops);
        self.heap.add_root(move |marker| tops.trace(marker));
        *watch = Some(made);
    }

    /// Says who hears of each script that is read from now on, after telling it
    /// of those that were noted.
    pub fn tell_scripts(&self, tell: Option<Tell>) {
        self.watch_scripts();
        let watch = self.watch.borrow();
        let watch = watch.as_ref().expect("scripts are watched");
        if let Some(tell) = &tell {
            let tops = watch.tops.borrow().clone();
            for top in tops {
                tell(&top.script);
            }
        }
        *watch.tell.borrow_mut() = tell;
    }

    /// Notes a script that was read, if anybody wants to know.
    pub(super) fn note_script(&self, top: Gc<Template>) {
        let tell = {
            let watch = self.watch.borrow();
            let Some(watch) = watch.as_ref() else {
                return;
            };
            watch.tops.borrow_mut().push(top);
            watch.tell.borrow().clone()
        };
        if let Some(tell) = tell {
            tell(&top.script);
        }
    }

    /// Returns the noted script with a number.
    pub fn noted_script(&self, id: u32) -> Option<Rc<Script>> {
        let watch = self.watch.borrow();
        let tops = watch.as_ref()?.tops.borrow();
        let top = tops.iter().find(|top| top.script.id == id)?;
        Some(Rc::clone(&top.script))
    }

    /// Returns every noted script with its functions, the script itself first.
    /// Functions inside of one that was never called are not among them.
    pub fn coverage(&self) -> Vec<(Rc<Script>, Vec<Ran>)> {
        let watch = self.watch.borrow();
        let Some(watch) = watch.as_ref() else {
            return Vec::new();
        };
        let tops = watch.tops.borrow();
        tops.iter()
            .map(|top| {
                let script = Rc::clone(&top.script);
                let mut ran = vec![Ran {
                    name: String::new(),
                    start: 0,
                    end: units(&script.source, script.source.len()),
                    was_called: true,
                }];
                let mut left = vec![*top];
                while let Some(template) = left.pop() {
                    let Some(code) = template.code.get() else {
                        continue;
                    };
                    for inner in code.templates.iter().rev() {
                        ran.push(Ran {
                            name: inner.name.display(),
                            start: units(&script.source, inner.start as usize),
                            end: units(&script.source, inner.end as usize),
                            was_called: inner.code.get().is_some(),
                        });
                        left.push(*inner);
                    }
                }
                (script, ran)
            })
            .collect()
    }

    /// Forgets the noted scripts.
    pub fn forget_scripts(&self) {
        if let Some(watch) = self.watch.borrow().as_ref() {
            watch.tops.borrow_mut().clear();
        }
    }
}
