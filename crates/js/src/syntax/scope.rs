//! Finding out which scope each name belongs to while a script is read.

use super::arena::Arena;
use super::ast::{Function, Scope, Variable, VariableKind};
use super::lexer::{Result, error};
use super::names::{Name, Names, known};

/// Marks the end of a list.
const NONE: u32 = u32::MAX;

/// What a scope belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeKind {
    /// The top of a script or module.
    Top,
    /// A function with its own `this`.
    Function,
    /// An arrow function.
    Arrow,
    /// The body of a function whose parameters have a scope of their own.
    Body,
    /// Statements in braces and the like.
    Block,
    /// The parameter of `catch`.
    Catch,
    /// A class.
    Class,
}

impl ScopeKind {
    /// Reports whether `var` declares its variables here.
    fn takes_vars(self) -> bool {
        !matches!(self, ScopeKind::Block | ScopeKind::Catch | ScopeKind::Class)
    }
}

/// A variable of an open scope.
struct Entry {
    /// The variable.
    variable: Variable,
    /// How deep its scope is.
    depth: u32,
    /// The entry with the same name in the next outer scope that has one.
    outer: u32,
    /// Whether this only notes that a `var` in here belongs further out.
    passed: bool,
    /// Whether it is a function that another one may replace.
    loose: bool,
}

/// The use of a name that is not resolved yet.
struct Reference {
    /// The name.
    name: Name,
    /// Whether it is used in a function inside of the scope.
    crossed: bool,
    /// Position of the previous reference to the same name.
    previous: u32,
    /// Offset in the source.
    at: u32,
}

/// An open scope.
struct Open {
    /// What it belongs to.
    kind: ScopeKind,
    /// Its entries.
    members: Vec<u32>,
    /// Position of its first reference.
    references: u32,
    /// Position of its first function.
    functions: u32,
    /// Position of its first function that may also set a `var`.
    candidates: u32,
    /// Whether `eval` is called in it or a scope inside.
    dynamic: bool,
    /// Whether `eval` is called in the same function.
    has_eval: bool,
    /// Position of the first reference after what a class extends.
    heritage_end: u32,
}

/// What is known of a scope when it ends.
pub struct Closed<'a> {
    /// The scope for the tree.
    pub scope: Scope<'a>,
    /// Whether the function calls `eval`.
    pub has_eval: bool,
}

/// Follows the scopes of a script.
pub struct Tracker<'a> {
    /// Holds the results.
    arena: &'a Arena,
    /// Scopes; those from `depth` on are kept for reuse.
    scopes: Vec<Open>,
    /// Number of open scopes.
    depth: usize,
    /// All entries.
    entries: Vec<Entry>,
    /// The innermost entry of each name.
    heads: Vec<u32>,
    /// Names used in open scopes.
    references: Vec<Reference>,
    /// The last reference to each name.
    last: Vec<u32>,
    /// References before this position are not merged with later ones, because
    /// the later ones may turn out to belong to an arrow function.
    barrier: u32,
    /// Functions declared in open scopes.
    functions: Vec<&'a Function<'a>>,
    /// Functions in blocks that may also set a `var`.
    candidates: Vec<(Name, u32)>,
    /// Whether a module is read.
    pub is_module: bool,
}

/// A place in the source from which an arrow function may begin.
#[derive(Clone, Copy)]
pub struct Mark {
    /// Position of the first reference after it.
    references: u32,
    /// The barrier before.
    barrier: u32,
}

/// Returns the item a name stands for in a list that grows as needed.
fn slot(list: &mut Vec<u32>, name: Name) -> &mut u32 {
    let at = name.0 as usize;
    if at >= list.len() {
        list.resize((at + 1).next_power_of_two().max(256), NONE);
    }
    &mut list[at]
}

impl<'a> Tracker<'a> {
    /// Creates a tracker without scopes.
    pub fn new(arena: &'a Arena) -> Self {
        Tracker {
            arena,
            scopes: Vec::new(),
            depth: 0,
            entries: Vec::new(),
            heads: Vec::new(),
            references: Vec::new(),
            last: Vec::new(),
            barrier: 0,
            functions: Vec::new(),
            candidates: Vec::new(),
            is_module: false,
        }
    }

    /// Opens a scope.
    pub fn open(&mut self, kind: ScopeKind) {
        self.open_from(kind, self.references.len() as u32);
    }

    /// Opens a scope that owns the references from a position on.
    fn open_from(&mut self, kind: ScopeKind, references: u32) {
        let mut members = Vec::new();
        if let Some(old) = self.scopes.get_mut(self.depth) {
            members = std::mem::take(&mut old.members);
            members.clear();
        }
        let open = Open {
            kind,
            members,
            references,
            functions: self.functions.len() as u32,
            candidates: self.candidates.len() as u32,
            dynamic: false,
            has_eval: false,
            heritage_end: 0,
        };
        if self.depth < self.scopes.len() {
            self.scopes[self.depth] = open;
        } else {
            self.scopes.push(open);
        }
        self.depth += 1;
    }

    /// Notes that what follows may be the parameters of an arrow function.
    pub fn mark(&mut self) -> Mark {
        let references = self.references.len() as u32;
        let barrier = std::mem::replace(&mut self.barrier, references);
        Mark {
            references,
            barrier,
        }
    }

    /// Ends what [`Tracker::mark`] began.
    pub fn unmark(&mut self, mark: Mark) {
        self.barrier = mark.barrier;
    }

    /// Opens the scope of an arrow function whose parameters began at a mark.
    pub fn open_arrow(&mut self, mark: Mark, has_eval: bool) {
        self.open_from(ScopeKind::Arrow, mark.references);
        if has_eval {
            self.note_eval();
        }
    }

    /// Returns the innermost scope.
    fn current(&mut self) -> &mut Open {
        &mut self.scopes[self.depth - 1]
    }

    /// Notes a call of `eval`.
    pub fn note_eval(&mut self) {
        self.current().dynamic = true;
        self.current().has_eval = true;
    }

    /// Notes the use of a name.
    #[inline]
    pub fn reference(&mut self, name: Name, at: u32) {
        let start = self.scopes[self.depth - 1].references.max(self.barrier);
        let next = self.references.len() as u32;
        let last = slot(&mut self.last, name);
        if *last != NONE && *last >= start && *last < next {
            return;
        }
        let previous = std::mem::replace(last, next);
        self.references.push(Reference {
            name,
            crossed: false,
            previous,
            at,
        });
    }

    /// Returns the entry of a name in the scope of a depth.
    fn entry_at(&mut self, name: Name, depth: usize) -> Option<&mut Entry> {
        let mut at = *slot(&mut self.heads, name);
        while at != NONE {
            let entry = &self.entries[at as usize];
            if entry.depth as usize <= depth {
                break;
            }
            at = entry.outer;
        }
        let entry = self.entries.get_mut(at as usize)?;
        (entry.depth as usize == depth).then_some(entry)
    }

    /// Adds an entry to the scope of a depth, which has none for the name.
    fn insert(&mut self, name: Name, kind: VariableKind, depth: usize, passed: bool) {
        let new = self.entries.len() as u32;
        let (mut inner, mut outer) = (NONE, *slot(&mut self.heads, name));
        while outer != NONE && self.entries[outer as usize].depth as usize > depth {
            inner = outer;
            outer = self.entries[outer as usize].outer;
        }
        self.entries.push(Entry {
            variable: Variable {
                name,
                kind,
                captured: false,
            },
            depth: depth as u32,
            outer,
            passed,
            loose: false,
        });
        if inner == NONE {
            *slot(&mut self.heads, name) = new;
        } else {
            self.entries[inner as usize].outer = new;
        }
        self.scopes[depth].members.push(new);
    }

    /// Reports whether the innermost scope is that of a function or script.
    pub fn takes_vars(&self) -> bool {
        self.scopes[self.depth - 1].kind.takes_vars()
    }

    /// Reports whether the innermost scope is the top of the source.
    pub fn is_top(&self) -> bool {
        self.depth == 1
    }

    /// Reports whether the innermost scope declares a name.
    pub fn is_declared(&mut self, name: Name) -> bool {
        self.entry_at(name, self.depth - 1)
            .is_some_and(|entry| !entry.passed)
    }

    /// Declares a parameter. Returns whether it existed already.
    pub fn declare_param(&mut self, name: Name) -> bool {
        if self.is_declared(name) {
            return true;
        }
        self.insert(name, VariableKind::Param, self.depth - 1, false);
        false
    }

    /// Declares storage only the compiler knows of.
    pub fn declare_hidden(&mut self, name: Name) {
        self.insert(name, VariableKind::Hidden, self.depth - 1, false);
    }

    /// Declares a variable. `loose` allows a function to replace another one in
    /// the same block.
    ///
    /// # Errors
    ///
    /// Fails when the scope has a variable with the same name already.
    pub fn declare(
        &mut self,
        name: Name,
        kind: VariableKind,
        loose: bool,
        at: u32,
        names: &Names,
    ) -> Result<()> {
        let taken = || {
            let name = names.display(name);
            error(
                at as usize,
                format!("Identifier '{name}' has already been declared"),
            )
        };
        let (top, is_module) = (self.depth - 1, self.is_module);
        if kind == VariableKind::Var {
            for depth in (0..=top).rev() {
                let takes_vars = self.scopes[depth].kind.takes_vars();
                match self.entry_at(name, depth) {
                    Some(entry) if entry.passed => {}
                    Some(entry) => match entry.variable.kind {
                        VariableKind::Var | VariableKind::Param => {}
                        VariableKind::Catch => {}
                        VariableKind::TopFunction if !is_module || depth > 0 => {}
                        _ => return taken(),
                    },
                    None => self.insert(name, kind, depth, !takes_vars),
                }
                if takes_vars {
                    break;
                }
            }
            return Ok(());
        }
        let is_module_top = self.is_module && top == 0;
        if let Some(entry) = self.entry_at(name, top) {
            let old = entry.variable.kind;
            return match kind {
                _ if entry.passed => taken(),
                VariableKind::TopFunction if !is_module_top => match old {
                    VariableKind::Var => {
                        entry.variable.kind = kind;
                        Ok(())
                    }
                    VariableKind::Param | VariableKind::TopFunction => Ok(()),
                    _ => taken(),
                },
                VariableKind::BlockFunction if loose && entry.loose => Ok(()),
                _ => taken(),
            };
        }
        let outer_params = match self.scopes[top].kind {
            ScopeKind::Body => kind != VariableKind::TopFunction,
            ScopeKind::Block => top > 0 && self.scopes[top - 1].kind == ScopeKind::Catch,
            _ => false,
        };
        if outer_params
            && self
                .entry_at(name, top - 1)
                .is_some_and(|entry| !entry.passed)
        {
            return taken();
        }
        self.insert(name, kind, top, false);
        if let Some(entry) = self.entries.last_mut() {
            entry.loose = loose && kind == VariableKind::BlockFunction;
        }
        Ok(())
    }

    /// Adds a function that exists from the start of the innermost scope. With
    /// `may_hoist` it may also set a `var` of the function around it.
    pub fn add_function(&mut self, function: &'a Function<'a>, may_hoist: bool) {
        self.functions.push(function);
        if may_hoist && let Some(name) = function.name {
            self.candidates.push((name, function.start));
        }
    }

    /// Settles which functions in blocks also set a `var`, as far as the
    /// innermost scope decides. Returns where those start that do.
    fn hoist(&mut self) -> &'a [u32] {
        let depth = self.depth - 1;
        let kind = self.scopes[depth].kind;
        let start = self.scopes[depth].candidates as usize;
        if start == self.candidates.len() {
            return &[];
        }
        let own = self.scopes[depth].functions as usize;
        let mut kept = start;
        let mut hoisted = Vec::new();
        for at in start..self.candidates.len() {
            let (name, place) = self.candidates[at];
            let is_own = self.functions[own..]
                .iter()
                .any(|function| function.start == place);
            let old = self.entry_at(name, depth);
            let old = old.filter(|entry| !entry.passed);
            let old = old.map(|entry| entry.variable.kind);
            let fits = match old {
                None => true,
                Some(_) if is_own && !kind.takes_vars() => true,
                Some(
                    VariableKind::Var
                    | VariableKind::Hoisted
                    | VariableKind::TopFunction
                    | VariableKind::Catch,
                ) => true,
                Some(_) => false,
            };
            let hits_param = kind == ScopeKind::Body
                && self
                    .entry_at(name, depth - 1)
                    .is_some_and(|entry| entry.variable.kind == VariableKind::Param);
            if !fits || hits_param {
                continue;
            }
            if kind.takes_vars() {
                if old.is_none() {
                    self.insert(name, VariableKind::Hoisted, depth, false);
                }
                hoisted.push(place);
            } else {
                self.candidates[kept] = (name, place);
                kept += 1;
            }
        }
        self.candidates.truncate(kept);
        self.arena.add_slice(&hoisted)
    }

    /// Reports whether a name is used in the innermost scope or inside of it.
    fn is_used(&mut self, name: Name) -> bool {
        let last = *slot(&mut self.last, name);
        last != NONE
            && last >= self.scopes[self.depth - 1].references
            && (last as usize) < self.references.len()
    }

    /// Declares `this` and the like where they are used, and the name of the
    /// function itself.
    fn declare_implicit(&mut self, own_name: Option<Name>) {
        let depth = self.depth - 1;
        let open = &self.scopes[depth];
        let (kind, dynamic, has_eval) = (open.kind, open.dynamic, open.has_eval);
        if matches!(kind, ScopeKind::Function | ScopeKind::Top) {
            for name in [
                known::THIS,
                known::ARGUMENTS,
                known::NEW_TARGET,
                known::HOME,
                known::FUNCTION,
            ] {
                let fits = kind == ScopeKind::Function || name == known::THIS;
                if fits && (has_eval || self.is_used(name)) && !self.is_declared(name) {
                    self.insert(name, VariableKind::Implicit, depth, false);
                }
            }
        }
        if let Some(name) = own_name
            && (dynamic || self.is_used(name))
            && !self.is_declared(name)
        {
            self.insert(name, VariableKind::FunctionName, depth, false);
        }
    }

    /// Closes the innermost scope, which belongs to no function of its own.
    pub fn close(&mut self) -> Closed<'a> {
        self.close_function(None).0
    }

    /// Closes the innermost scope. `own_name` is the name a function expression
    /// has inside of itself. Returns also where functions in blocks start that
    /// set a `var`.
    pub fn close_function(&mut self, own_name: Option<Name>) -> (Closed<'a>, &'a [u32]) {
        let hoisted = self.hoist();
        self.declare_implicit(own_name);
        let depth = self.depth - 1;
        let open = &self.scopes[depth];
        let (kind, dynamic, has_eval) = (open.kind, open.dynamic, open.has_eval);
        let leaves = matches!(kind, ScopeKind::Function | ScopeKind::Arrow);
        let needs_arguments = kind == ScopeKind::Body && self.is_declared(known::ARGUMENTS);
        self.resolve(depth, leaves);

        let open = &self.scopes[depth];
        let first = open.functions as usize;
        let mut variables = Vec::with_capacity(open.members.len());
        for member in &open.members {
            let entry = &self.entries[*member as usize];
            self.heads[entry.variable.name.0 as usize] = entry.outer;
            if !entry.passed {
                let mut variable = entry.variable;
                variable.captured |= dynamic;
                variables.push(variable);
            }
        }
        let scope = Scope {
            variables: self.arena.add_slice(&variables),
            functions: self.arena.add_slice(&self.functions[first..]),
            dynamic,
        };
        self.functions.truncate(first);
        self.depth = depth;
        if depth > 0 {
            let outer = self.current();
            outer.dynamic |= dynamic;
            outer.has_eval |= has_eval && kind != ScopeKind::Function;
        }
        if needs_arguments {
            self.reference(known::ARGUMENTS, 0);
        }
        (Closed { scope, has_eval }, hoisted)
    }

    /// Resolves the references of the scope at `depth`, the innermost one, and
    /// hands the others to the scope around it.
    fn resolve(&mut self, depth: usize, leaves_function: bool) {
        let start = self.scopes[depth].references;
        let outer_start = match depth {
            0 => 0,
            _ => self.scopes[depth - 1].references.max(self.barrier),
        };
        let mut kept = start as usize;
        let heritage_end = self.scopes[depth].heritage_end as usize;
        for at in start as usize..self.references.len() {
            let Reference {
                name,
                crossed,
                previous,
                at: place,
            } = self.references[at];
            let head = *slot(&mut self.heads, name);
            if let Some(entry) = self.entries.get_mut(head as usize)
                && entry.depth as usize == depth
                && !entry.passed
                && (at >= heritage_end || entry.variable.kind != VariableKind::Private)
            {
                entry.variable.captured |= crossed;
                if previous == NONE || previous < start {
                    self.last[name.0 as usize] = previous;
                }
                continue;
            }
            let crossed = crossed || leaves_function;
            let last = &mut self.last[name.0 as usize];
            let prior = if previous != NONE && previous >= start {
                *last
            } else {
                previous
            };
            if prior != NONE && prior >= outer_start && (prior as usize) < kept {
                self.references[prior as usize].crossed |= crossed;
                *last = prior;
                continue;
            }
            *last = kept as u32;
            self.references[kept] = Reference {
                name,
                crossed,
                previous: prior,
                at: place,
            };
            kept += 1;
        }
        self.references.truncate(kept);
    }

    /// Notes that what the innermost scope, a class, extends has been read:
    /// private names used so far do not belong to it. The mark must be ended
    /// before the scope is closed.
    pub fn end_heritage(&mut self) -> Mark {
        let mark = self.mark();
        self.current().heritage_end = mark.references;
        mark
    }

    /// Returns the names no scope declares, with where they are used.
    pub fn unresolved(&self) -> impl Iterator<Item = (Name, u32)> {
        let references = self.references.iter();
        references.map(|reference| (reference.name, reference.at))
    }
}
