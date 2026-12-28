//! Checks the parameters of commands against what `schema.txt` says about them.

use crate::failure::{Failure, invalid};
use json::Json;
use std::collections::HashMap;
use std::sync::OnceLock;

/// The largest whole number programs can hold exactly.
const MOST: f64 = 9_007_199_254_740_991.0;

/// What a value may be.
#[derive(Debug)]
enum Rule {
    /// Anything.
    Any,
    /// `null`.
    Null,
    /// A text.
    Text,
    /// `true` or `false`.
    Bool,
    /// A certain truth value.
    Flag(bool),
    /// A certain text.
    Word(String),
    /// A number between two others, perhaps only a whole one.
    Number(bool, f64, f64),
    /// A list with a least length.
    List(Box<Rule>, usize),
    /// A pair.
    Pair(Box<Rule>, Box<Rule>),
    /// An object with these members, which may be missing if the flag is set.
    Object(Vec<(String, bool, Rule)>),
    /// One of several.
    One(Vec<Rule>),
    /// All of several.
    All(Vec<Rule>),
    /// What has a name.
    Named(String),
}

/// Reads rules.
struct Reader<'t> {
    /// What is left.
    rest: &'t str,
}

impl<'t> Reader<'t> {
    /// Skips space and reports whether something comes next, which is taken.
    fn takes(&mut self, start: &str) -> bool {
        self.rest = self.rest.trim_start();
        match self.rest.strip_prefix(start) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// Takes characters as long as they fit.
    fn word(&mut self, fits: impl Fn(char) -> bool) -> &'t str {
        self.rest = self.rest.trim_start();
        let end = self.rest.find(|letter| !fits(letter));
        let (word, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        word
    }

    /// Reads a rule.
    fn rule(&mut self) -> Rule {
        let mut choices = vec![self.both()];
        while self.takes("|") {
            choices.push(self.both());
        }
        match choices.len() {
            1 => choices.remove(0),
            _ => Rule::One(choices),
        }
    }

    /// Reads rules that all hold.
    fn both(&mut self) -> Rule {
        let mut parts = vec![self.single()];
        while self.takes("&") {
            parts.push(self.single());
        }
        match parts.len() {
            1 => parts.remove(0),
            _ => Rule::All(parts),
        }
    }

    /// Reads two numbers in brackets, if they are there.
    fn range(&mut self, missing: (f64, f64)) -> (f64, f64) {
        if !self.takes("(") {
            return missing;
        }
        let is_digit = |letter: char| letter.is_ascii_digit() || letter == '-' || letter == '.';
        let from = self.word(is_digit).parse().unwrap_or(missing.0);
        self.takes(",");
        let to = self.word(is_digit).parse().unwrap_or(missing.1);
        self.takes(")");
        (from, to)
    }

    /// Reads a rule that is not made of others beside each other.
    fn single(&mut self) -> Rule {
        if self.takes("(") {
            let rule = self.rule();
            self.takes(")");
            return rule;
        }
        if self.takes("'") {
            let word = self.word(|letter| letter != '\'').to_owned();
            self.takes("'");
            return Rule::Word(word);
        }
        if self.takes("[") {
            let first = self.rule();
            if self.takes(",") {
                let second = self.rule();
                self.takes("]");
                return Rule::Pair(Box::new(first), Box::new(second));
            }
            self.takes("]");
            let least = usize::from(self.takes("+"));
            return Rule::List(Box::new(first), least);
        }
        if self.takes("{") {
            let mut members = Vec::new();
            while !self.takes("}") {
                let name = self.word(|letter| !matches!(letter, ':' | '?' | ',' | '}'));
                let may_miss = self.takes("?");
                self.takes(":");
                members.push((name.trim().to_owned(), may_miss, self.rule()));
                self.takes(",");
            }
            return Rule::Object(members);
        }
        let name = self.word(|letter| letter.is_alphanumeric() || letter == '.');
        match name {
            "any" => Rule::Any,
            "null" => Rule::Null,
            "text" => Rule::Text,
            "bool" => Rule::Bool,
            "true" => Rule::Flag(true),
            "false" => Rule::Flag(false),
            "number" => {
                let (from, to) = self.range((f64::MIN, f64::MAX));
                Rule::Number(false, from, to)
            }
            "int" => {
                let (from, to) = self.range((-MOST, MOST));
                Rule::Number(true, from, to)
            }
            "uint" => {
                let (from, to) = self.range((0.0, MOST));
                Rule::Number(true, from, to)
            }
            name => Rule::Named(name.to_owned()),
        }
    }
}

/// Returns all rules by name.
fn rules() -> &'static HashMap<String, Rule> {
    static RULES: OnceLock<HashMap<String, Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let mut rules = HashMap::new();
        for text in include_str!("schema.txt").split("\n\n") {
            if let Some((name, text)) = text.split_once('=') {
                let rule = Reader { rest: text }.rule();
                rules.insert(name.trim().to_owned(), rule);
            }
        }
        rules
    })
}

/// Checks a value against a rule. Says what is wrong if something is.
fn check(rule: &Rule, value: &Json, at: &str) -> Result<(), String> {
    let bad = |wanted: &str| Err(format!("{at} must be {wanted}"));
    let holds = |fits: bool, wanted: &str| if fits { Ok(()) } else { bad(wanted) };
    match rule {
        Rule::Any => Ok(()),
        Rule::Null => holds(value.is_null(), "null"),
        Rule::Text => holds(value.as_str().is_some(), "a string"),
        Rule::Bool => holds(value.as_bool().is_some(), "a boolean"),
        Rule::Flag(flag) => holds(value.as_bool() == Some(*flag), &flag.to_string()),
        Rule::Word(word) => holds(value.as_str() == Some(word), &format!("'{word}'")),
        Rule::Number(is_whole, from, to) => {
            let fits = value.as_f64().is_some_and(|number| {
                number >= *from && number <= *to && (!is_whole || number.fract() == 0.0)
            });
            let kind = if *is_whole { "an integer" } else { "a number" };
            holds(fits, &format!("{kind} from {from} to {to}"))
        }
        Rule::List(rule, least) => {
            let Json::Array(items) = value else {
                return bad("an array");
            };
            if items.len() < *least {
                return bad("an array that is not empty");
            }
            items
                .iter()
                .enumerate()
                .try_for_each(|(index, item)| check(rule, item, &format!("{at}[{index}]")))
        }
        Rule::Pair(first, second) => match value.items() {
            [one, two] => check(first, one, at).and_then(|()| check(second, two, at)),
            _ => bad("a pair"),
        },
        Rule::Object(rules) => {
            let Json::Object(members) = value else {
                return bad("an object");
            };
            rules.iter().try_for_each(|(name, may_miss, rule)| {
                let member = members.iter().find(|(known, _)| known == name);
                match member {
                    Some((_, member)) => check(rule, member, &format!("{at}.{name}")),
                    None if *may_miss => Ok(()),
                    None => Err(format!("{at}.{name} is missing")),
                }
            })
        }
        Rule::One(rules) => {
            let mut why = Ok(());
            for rule in rules {
                why = check(rule, value, at);
                if why.is_ok() {
                    return Ok(());
                }
            }
            why
        }
        Rule::All(rules) => rules.iter().try_for_each(|rule| check(rule, value, at)),
        Rule::Named(name) => match self::rules().get(name) {
            Some(rule) => check(rule, value, at),
            None => Err(format!("{name} is not known")),
        },
    }
}

/// Reports whether there is a command.
pub fn has(command: &str) -> bool {
    let is_public = command.contains('.') && !command.starts_with("classic.");
    is_public && rules().contains_key(command)
}

/// Checks the parameters of a command.
///
/// # Errors
///
/// Fails when they do not fit.
pub fn verify(command: &str, params: &Json) -> Result<(), Failure> {
    match rules().get(command) {
        Some(rule) => check(rule, params, "params").or_else(invalid),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Rule, rules, verify};
    use json::Json;

    /// Checks parameters given as text.
    fn is_fine(command: &str, params: &str) -> bool {
        verify(command, &Json::parse(params).unwrap()).is_ok()
    }

    /// Looks for names nobody explains.
    fn find_unknown(rule: &Rule) -> Vec<String> {
        match rule {
            Rule::Named(name) if !rules().contains_key(name) => vec![name.clone()],
            Rule::List(rule, _) => find_unknown(rule),
            Rule::Pair(one, two) => [find_unknown(one), find_unknown(two)].concat(),
            Rule::Object(members) => members
                .iter()
                .flat_map(|(_, _, rule)| find_unknown(rule))
                .collect(),
            Rule::One(rules) | Rule::All(rules) => rules.iter().flat_map(find_unknown).collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn all_names_are_known() {
        let unknown: Vec<String> = rules().values().flat_map(find_unknown).collect();
        assert_eq!(unknown, Vec::<String>::new());
    }

    #[test]
    fn parameters_are_checked() {
        let command = "browsingContext.navigate";
        assert!(is_fine(
            command,
            r#"{"context":"a","url":"b","wait":"none"}"#
        ));
        assert!(!is_fine(
            command,
            r#"{"context":"a","url":"b","wait":"never"}"#
        ));
        assert!(!is_fine(command, r#"{"context":"a"}"#));
        assert!(!is_fine("session.subscribe", r#"{"events":[]}"#));
    }
}
