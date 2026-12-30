//! What an address in a style asks of the request for it.

use crate::Token;

/// The policies about what a server is told of the page that asks.
const POLICIES: [&str; 8] = [
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];

/// What `url()` holds after the address.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Asks {
    /// Whether other origins are asked for permission, and then with
    /// `anonymous` or `use-credentials`.
    pub cross_origin: Option<&'static str>,
    /// The hashes what comes must have.
    pub integrity: Option<String>,
    /// How much the server is told of the page that asks.
    pub policy: Option<&'static str>,
}

impl Asks {
    /// Reads what follows an address up to the closing bracket, from a function
    /// that returns one token after the other. Returns nothing if that is
    /// anything else, or if something is asked for twice.
    pub fn read<'a>(mut next: impl FnMut() -> Option<Token<'a>>) -> Option<Asks> {
        let mut made = Asks::default();
        let mut next = || loop {
            match next() {
                Some(Token::Whitespace) => {}
                other => return other,
            }
        };
        loop {
            let name = match next() {
                None | Some(Token::ParenClose) => return Some(made),
                Some(Token::Function(name)) => name.to_ascii_lowercase(),
                Some(_) => return None,
            };
            let given = next()?;
            let known = |names: &[&'static str]| match &given {
                Token::Ident(own) => names
                    .iter()
                    .find(|name| own.eq_ignore_ascii_case(name))
                    .copied(),
                _ => None,
            };
            let is_new = match name.as_str() {
                "cross-origin" => {
                    let own = known(&["anonymous", "use-credentials"])?;
                    made.cross_origin.replace(own).is_none()
                }
                "referrer-policy" => made.policy.replace(known(&POLICIES)?).is_none(),
                "integrity" => {
                    let Token::String(text) = given else {
                        return None;
                    };
                    made.integrity.replace(text.into_owned()).is_none()
                }
                _ => return None,
            };
            if !is_new || !matches!(next(), None | Some(Token::ParenClose)) {
                return None;
            }
        }
    }

    /// Returns an address together with what is asked for, as one text that
    /// `of` takes apart again.
    pub fn join(&self, url: &str) -> String {
        let url = url.replace('\n', "");
        if *self == Asks::default() {
            return url;
        }
        format!(
            "{url}\n{}\n{}\n{}",
            self.cross_origin.unwrap_or_default(),
            self.policy.unwrap_or_default(),
            self.integrity
                .as_ref()
                .map_or(String::new(), |own| format!("+{own}")),
        )
    }

    /// Returns the address in a text `join` made, and what is asked for.
    pub fn of(text: &str) -> (&str, Asks) {
        let mut parts = text.splitn(4, '\n');
        let url = parts.next().unwrap_or_default();
        let origin = parts.next().unwrap_or_default();
        let policy = parts.next().unwrap_or_default();
        let integrity = parts.next().and_then(|own| own.strip_prefix('+'));
        let origins = ["anonymous", "use-credentials"];
        let asks = Asks {
            cross_origin: origins.into_iter().find(|own| *own == origin),
            integrity: integrity.map(str::to_owned),
            policy: POLICIES.into_iter().find(|own| *own == policy),
        };
        (url, asks)
    }

    /// Writes what is asked for behind an address.
    pub fn write(&self, out: &mut String) {
        if let Some(own) = self.cross_origin {
            out.push_str(" cross-origin(");
            out.push_str(own);
            out.push(')');
        }
        if let Some(own) = &self.integrity {
            out.push_str(" integrity(");
            crate::value::write_text(out, own);
            out.push(')');
        }
        if let Some(own) = self.policy {
            out.push_str(" referrer-policy(");
            out.push_str(own);
            out.push(')');
        }
    }
}
