//! Finding the languages there is data for.

use crate::data::shared;
use crate::tag::Tag;
use std::collections::HashSet;
use std::sync::OnceLock;

/// The language of programs that ask for none.
pub const DEFAULT: &str = "en-US";

/// Reports whether there is data for exactly this tag.
fn is_known(tag: &str) -> bool {
    static KNOWN: OnceLock<HashSet<&'static str>> = OnceLock::new();
    KNOWN
        .get_or_init(|| shared("tags").lines().collect())
        .contains(tag)
}

/// Returns the longest start of a tag that there is data for.
fn longest(tag: &str) -> Option<&str> {
    let mut at = tag;
    loop {
        if is_known(at) {
            return Some(at);
        }
        at = &at[..at.rfind('-')?];
    }
}

/// Returns the longest start of a tag that is a language of its own, also if it
/// only names the usual script or region.
pub fn available(tag: &Tag) -> Option<String> {
    if tag.language == "und" {
        return None;
    }
    let mut base = tag.base();
    loop {
        let name = base.to_string();
        if is_known(&name) {
            return Some(name);
        }
        if base.variants.pop().is_some() {
            continue;
        }
        if base.region.is_some() {
            let full = base.maximized();
            let mut plain = full.clone();
            plain.region = None;
            let usual = plain.maximized().region == full.region;
            if usual && longest(&plain.to_string()).is_some() {
                return Some(name);
            }
            base.region = None;
        } else if base.script.is_some() {
            base.script = None;
        } else {
            return None;
        }
    }
}

/// Something that knows more or fewer languages than others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Service {
    /// Knows the languages there is all data for.
    Common,
    /// Forms of words for numbers.
    Plurals,
    /// Parts of texts.
    Segments,
    /// The order of texts.
    Sorting,
    /// Lists.
    Lists,
}

/// The languages Chrome knows plurals of besides those there is all data for.
const PLURALS: &str = "an ars as asa ast bal be bem bez bho blo bm bo br brx ce ceb cgg chr ckb csw cv cy doi \
dsb dv dz ee eo eu ff fo fur fy ga gd gl gsw guw gv ha haw hnj hsb hy ia ie ig ii io is iu jbo jgo jmc jv ka kab \
kaj kcg kde kea kkj kl km ks ksb ksh ku kw ky lag lb lg lij lkt lld ln lo mas mg mgo mk mn mt my nah naq nd ne \
nn nnh nqo nr nso ny nyn om or os osa pap pcm prg ps rm rof rwk sah saq sat sc scn sdh se seh ses sg sgs shi si \
sma smi smj smn sms sn so sq ss ssy st su syr teo ti tig tk tn to tpi ts tzm ug ve vec vo vun wa wae wo xh xog \
yi yo yue zu";
/// The languages Chrome takes texts of apart besides those there is all data
/// for.
const SEGMENTS: &str = "an as ast be bho bm br ceb chr ckb cy doi ee eo eu fo fy ga gd gl ha haw hy ia ig is jv ka \
km ku ky lb lg ln lo mai mg mi mk mn mni mt my ne nn nso oc om or ps qu rm rw sa si sn so sq st su tg ti tk tn to \
tt ug wa wo xh yi yo zu";
/// The languages Chrome does not sort.
const UNSORTED: &str = "ak az bs kk kok pa sd uz";
/// The languages Chrome does not write lists in.
const UNLISTED: &str = "az pa sd uz";

impl Service {
    /// All of them, by number.
    const ALL: [Service; 5] = [
        Service::Common,
        Service::Plurals,
        Service::Segments,
        Service::Sorting,
        Service::Lists,
    ];

    /// Returns the service with a number.
    pub fn of(number: usize) -> Service {
        Service::ALL.get(number).copied().unwrap_or(Service::Common)
    }

    /// Returns the tag to use for one that a program asks for, if the service
    /// knows its language.
    pub fn available(self, tag: &Tag) -> Option<String> {
        let is_in = |list: &str| list.split(' ').any(|own| own == tag.language);
        let (more, fewer) = match self {
            Service::Common => ("", ""),
            Service::Plurals => (PLURALS, ""),
            Service::Segments => (SEGMENTS, ""),
            Service::Sorting => ("", UNSORTED),
            Service::Lists => ("", UNLISTED),
        };
        if is_in(fewer) {
            return None;
        }
        available(tag).or_else(|| is_in(more).then(|| tag.language.to_string()))
    }
}

/// Returns the tag whose data to use for a language. A region can imply a
/// script: `zh-TW` is written like `zh-Hant`.
pub fn folder(tag: &Tag) -> String {
    let base = tag.base();
    let name = base.to_string();
    if is_known(&name) {
        return name;
    }
    if base.script.is_none() && base.region.is_some() {
        let full = base.maximized();
        let mut usual = base.clone();
        usual.region = None;
        if full.script != usual.maximized().script
            && let Some(found) = longest(&full.base().to_string())
        {
            return found.to_owned();
        }
    }
    longest(&name).unwrap_or("en").to_owned()
}
