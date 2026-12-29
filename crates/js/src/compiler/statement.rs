//! Compiling statements.

use super::{Compiler, Exit, Label, Location, Naming, Reg, Result, Target, TargetKind};
use crate::code::{Code, Handler, ScopeUse};
use crate::syntax::ast::bare;
use crate::syntax::ast::{
    AssignOp, Block, Case, Catch, Declarator, Expr, ForInit, ForKind, ForTarget, Pattern, Scope,
    Stmt, StmtKind, VariableKind,
};
use crate::syntax::names::Name;
use crate::value::Value;

/// The parts of a `for` loop with a test.
struct ForParts<'e, 'a> {
    /// The variables.
    scope: &'e Scope<'a>,
    /// Done first.
    init: &'e Option<ForInit<'a>>,
    /// Tested before each round.
    test: Option<&'e Expr<'a>>,
    /// Done after each round.
    update: Option<&'e Expr<'a>>,
    /// Done in each round.
    body: &'e Stmt<'a>,
}

/// The parts of a `for` loop over something.
struct EachParts<'e, 'a> {
    /// The variables.
    scope: &'e Scope<'a>,
    /// What it goes over.
    kind: ForKind,
    /// What takes the values.
    target: &'e ForTarget<'a>,
    /// The object.
    object: &'e Expr<'a>,
    /// Done in each round.
    body: &'e Stmt<'a>,
}

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Compiles a statement.
    pub(super) fn statement(&mut self, stmt: &Stmt<'a>) -> Result {
        self.at = stmt.at;
        let free = self.next;
        let labels = std::mem::take(&mut self.labels);
        if matches!(
            stmt.kind,
            StmtKind::If(..)
                | StmtKind::For { .. }
                | StmtKind::ForEach { .. }
                | StmtKind::While(..)
                | StmtKind::DoWhile(..)
                | StmtKind::Try(..)
                | StmtKind::Switch(..)
                | StmtKind::With(..)
        ) && let Some(completion) = self.completion
        {
            self.load(completion, Value::UNDEFINED);
        }
        match stmt.kind {
            StmtKind::Empty => {}
            StmtKind::Expr(expr) => match self.completion {
                Some(completion) => self.to(expr, completion)?,
                None => self.discard(expr)?,
            },
            StmtKind::Declare(kind, list) => self.declarations(kind, list)?,
            StmtKind::Function(function) => self.hoist(function)?,
            StmtKind::Class(class) => {
                let register = self.temp();
                self.class(class, register, Naming::Nothing)?;
                if let Some(name) = class.name {
                    self.initialize(name, register)?;
                }
            }
            StmtKind::Block(block) => self.block(block)?,
            StmtKind::If(test, yes, no) => {
                let mut other = Label::default();
                self.jump_if(test, false, &mut other)?;
                self.statement(yes)?;
                if let Some(no) = no {
                    let end = self.jump(Code::Jump, 0);
                    self.land_all(other)?;
                    self.statement(no)?;
                    self.land(end)?;
                } else {
                    self.land_all(other)?;
                }
            }
            StmtKind::For {
                scope,
                ref init,
                test,
                update,
                body,
            } => {
                let parts = ForParts {
                    scope,
                    init,
                    test,
                    update,
                    body,
                };
                self.for_loop(&parts, labels)?;
            }
            StmtKind::ForEach {
                scope,
                kind,
                target,
                object,
                body,
            } => {
                let parts = EachParts {
                    scope,
                    kind,
                    target,
                    object,
                    body,
                };
                self.for_each(&parts, labels)?;
            }
            StmtKind::While(test, body) => {
                self.enter(TargetKind::Loop, labels);
                let first = self.jump(Code::Jump, 0);
                let start = self.here();
                self.statement(body)?;
                self.end_round()?;
                self.land(first)?;
                self.repeat_if(Some(test), start)?;
                self.leave_loop()?;
            }
            StmtKind::DoWhile(body, test) => {
                self.enter(TargetKind::Loop, labels);
                let start = self.here();
                self.statement(body)?;
                self.end_round()?;
                self.repeat_if(Some(test), start)?;
                self.leave_loop()?;
            }
            StmtKind::Return(value) => {
                let register = self.temp();
                match value {
                    Some(value) => self.to(value, register)?,
                    None => self.load(register, Value::UNDEFINED),
                }
                if self.is_async && self.is_generator && value.is_some() {
                    self.emit(Code::Await, 0, register, register, 0);
                }
                self.leave(Exit::Return, register)?;
            }
            StmtKind::Break(label) => {
                let at = self.targets.iter().rposition(|target| match label {
                    Some(label) => target.labels.contains(&label),
                    None => matches!(target.kind, TargetKind::Loop | TargetKind::Switch),
                });
                self.leave(Exit::Break(at.unwrap_or(0)), 0)?;
            }
            StmtKind::Continue(label) => {
                let at = self.targets.iter().rposition(|target| {
                    matches!(target.kind, TargetKind::Loop)
                        && label.is_none_or(|label| target.labels.contains(&label))
                });
                self.leave(Exit::Continue(at.unwrap_or(0)), 0)?;
            }
            StmtKind::Throw(value) => {
                let value = self.any(value)?;
                self.at = stmt.at;
                self.emit(Code::Throw, 0, value, 0, 0);
            }
            StmtKind::Try(body, catch, finally) => self.try_statement(body, catch, finally)?,
            StmtKind::Switch(value, scope, cases) => self.switch(value, scope, cases, labels)?,
            StmtKind::Labeled(name, body) => {
                self.labels = labels;
                self.labels.push(name);
                let takes_labels = matches!(
                    body.kind,
                    StmtKind::For { .. }
                        | StmtKind::ForEach { .. }
                        | StmtKind::While(..)
                        | StmtKind::DoWhile(..)
                        | StmtKind::Labeled(..)
                );
                if takes_labels {
                    self.statement(body)?;
                } else {
                    let labels = std::mem::take(&mut self.labels);
                    self.enter(TargetKind::Labeled, labels);
                    self.statement(body)?;
                    self.leave_loop()?;
                }
            }
            StmtKind::With(object, body) => {
                let register = self.temp();
                self.to(object, register)?;
                self.emit(Code::ToObject, 0, register, register, 0);
                self.open_object(Some(register), ScopeUse::With);
                self.statement(body)?;
                self.close();
            }
            StmtKind::Debugger => {
                self.emit(Code::Debugger, 0, 0, 0, 0);
            }
            StmtKind::ExportDefault(_) => self.export_default(&stmt.kind)?,
        }
        self.next = free;
        Ok(())
    }

    /// Compiles statements that follow each other. Resources they declare are
    /// disposed of at the end.
    pub(super) fn statements(&mut self, body: &[Stmt<'a>]) -> Result {
        let has_resources = body.iter().any(|stmt| {
            matches!(
                stmt.kind,
                StmtKind::Declare(VariableKind::Using | VariableKind::AwaitUsing, _)
            )
        });
        if !has_resources {
            return body.iter().try_for_each(|stmt| self.statement(stmt));
        }
        let is_async = body
            .iter()
            .any(|stmt| matches!(stmt.kind, StmtKind::Declare(VariableKind::AwaitUsing, _)));
        self.with_resources(is_async, |this| {
            body.iter().try_for_each(|stmt| this.statement(stmt))
        })
    }

    /// Compiles something that declares resources, and what disposes of them.
    fn with_resources(&mut self, is_async: bool, body: impl FnOnce(&mut Self) -> Result) -> Result {
        let list = self.temps(3);
        self.load(list, Value::UNDEFINED);
        let outer = self.resources.replace(list);
        let state = self.enter_finally();
        body(self)?;
        self.resources = outer;
        self.finally(state, |this| {
            this.load(list + 1, Value::FALSE);
            this.copy(list + 2, state + 1);
            let normal = this.emit(Code::JumpIfInt, 0, state, 1, 0);
            let start = this.jump(Code::Jump, 0);
            this.land(normal)?;
            this.load(list + 1, Value::TRUE);
            this.land(start)?;
            let value = this.temp();
            let next = this.here();
            this.emit(Code::Dispose, 0, list, value, 0);
            let wait = this.jump(Code::Jump, 0);
            let done = this.jump(Code::Jump, 0);
            this.land(wait)?;
            if is_async {
                let first = this.here();
                this.emit(Code::Await, 0, value, value, 0);
                let last = this.here();
                this.jump_back(next);
                let target = this.here();
                this.add_handler(first, last, target, value);
                this.emit(Code::Dispose, 1, list, value, 0);
            }
            this.jump_back(next);
            this.land(done)?;
            let fine = this.jump(Code::JumpIfNot, list + 1);
            this.load(state, Value::int(1));
            this.copy(state + 1, list + 2);
            this.land(fine)
        })
    }

    /// Compiles a block.
    fn block(&mut self, block: &Block<'a>) -> Result {
        if block.scope.variables.is_empty() {
            return self.statements(block.body);
        }
        self.open(&block.scope);
        self.functions(block.scope.functions)?;
        self.statements(block.body)?;
        self.close();
        Ok(())
    }

    /// Compiles declarations with their values.
    fn declarations(&mut self, kind: VariableKind, list: &[Declarator<'a>]) -> Result {
        for (pattern, value) in list {
            let free = self.next;
            if kind == VariableKind::Var {
                if let Some(value) = value {
                    match pattern {
                        Pattern::Ident(..) => {
                            self.at = value.at;
                            self.assignment(AssignOp::Plain, pattern, value)?;
                        }
                        _ => {
                            let value = self.source(value)?;
                            self.assign_pattern(pattern, value, None)?;
                        }
                    }
                }
            } else {
                self.declaration(kind, pattern, *value)?;
            }
            self.next = free;
        }
        Ok(())
    }

    /// Compiles a `let` or `const` with its value.
    fn declaration(
        &mut self,
        kind: VariableKind,
        pattern: &Pattern<'a>,
        value: Option<&Expr<'a>>,
    ) -> Result {
        let Pattern::Ident(name, _) = pattern else {
            if let Some(value) = value {
                let value = self.source(value)?;
                self.assign_pattern(pattern, value, Some(kind))?;
            }
            return Ok(());
        };
        let own = self.scopes.last().and_then(|scope| {
            let local = scope.locals.iter().find(|local| local.name == *name)?;
            match local.location {
                Location::Register(register) if !scope.is_switch => Some(register),
                _ => None,
            }
        });
        let register = own.unwrap_or_else(|| self.temp());
        match value {
            Some(value) => self.named(value, register, self.naming(pattern))?,
            None => self.load(register, Value::UNDEFINED),
        }
        if let (VariableKind::Using | VariableKind::AwaitUsing, Some(list)) = (kind, self.resources)
        {
            let is_async = (kind == VariableKind::AwaitUsing).into();
            self.emit(Code::AddResource, is_async, list, register, 0);
        }
        self.initialize(*name, register)
    }

    /// Enters a statement that jumps out of must consider.
    pub(super) fn enter(&mut self, kind: TargetKind, labels: Vec<Name>) {
        let range_start = self.here();
        self.targets.push(Target {
            kind,
            labels,
            breaks: Label::default(),
            continues: Label::default(),
            ranges: Vec::new(),
            range_start,
        });
    }

    /// Lets jumps to the next round of the current loop end here.
    fn end_round(&mut self) -> Result {
        let label = self.targets.last_mut().map(|target| &mut target.continues);
        let label = label.map(std::mem::take).unwrap_or_default();
        self.land_all(label)
    }

    /// Ends the innermost loop or statement with a label.
    fn leave_loop(&mut self) -> Result {
        match self.targets.pop() {
            Some(target) => self.land_all(target.breaks),
            None => Ok(()),
        }
    }

    /// Ends the innermost target and lets its errors be handled at the next
    /// instruction, which gets them in a register.
    pub(super) fn leave_handled(&mut self, register: Reg) -> Option<Target> {
        let mut target = self.targets.pop()?;
        let end = self.here();
        if target.range_start < end {
            target.ranges.push((target.range_start, end));
        }
        for (start, end) in std::mem::take(&mut target.ranges) {
            self.pending_handlers.push((start, end, register));
        }
        Some(target)
    }

    /// Lets the errors of targets that were left be handled at the next
    /// instruction.
    pub(super) fn handle_here(&mut self, count: usize) {
        let target = self.here();
        let first = self.pending_handlers.len() - count;
        for (start, end, register) in self.pending_handlers.split_off(first) {
            self.add_handler(start, end, target, register);
        }
    }

    /// Adds a handler for the errors of some instructions.
    pub(super) fn add_handler(&mut self, start: u32, end: u32, target: u32, register: Reg) {
        self.handlers.push(Handler {
            start,
            end,
            target,
            register,
        });
    }

    /// Jumps to an earlier instruction if a test is true or missing.
    fn repeat_if(&mut self, test: Option<&Expr<'a>>, start: u32) -> Result {
        let Some(test) = test else {
            self.jump_back(start);
            return Ok(());
        };
        let mut again = Label::default();
        self.jump_if(test, true, &mut again)?;
        self.land_at(again, start)
    }

    /// Leaves statements by `break`, `continue` or `return`, whose value is in a
    /// register.
    pub(super) fn leave(&mut self, exit: Exit, value: Reg) -> Result {
        let floor = match exit {
            Exit::Break(at) | Exit::Continue(at) => at + 1,
            Exit::Return => 0,
        };
        let count = self.targets.len();
        let mut is_done = false;
        let mut at = count;
        while at > floor && !is_done {
            at -= 1;
            let here = self.here();
            let target = &mut self.targets[at];
            if target.range_start < here {
                target.ranges.push((target.range_start, here));
            }
            target.range_start = u32::MAX;
            match &mut target.kind {
                TargetKind::Iterator { iterator, is_async } => {
                    let (iterator, is_async) = (*iterator, *is_async);
                    if at == 0 || exit != Exit::Continue(at - 1) {
                        self.close_iterator(iterator, is_async, false)?;
                    }
                }
                TargetKind::Pattern { iterator, done } => {
                    let (iterator, done) = (*iterator, *done);
                    let skip = self.jump(Code::JumpIf, done);
                    self.close_iterator(iterator, false, false)?;
                    self.land(skip)?;
                }
                TargetKind::Finally { state, exits, .. } => {
                    let state = *state;
                    let known = exits.iter().position(|known| *known == exit);
                    let number = known.unwrap_or(exits.len());
                    if known.is_none() {
                        exits.push(exit);
                    }
                    if exit == Exit::Return {
                        self.copy(state + 1, value);
                    }
                    self.load(state, Value::int(number as i32 + 2));
                    let jump = self.jump(Code::Jump, 0);
                    if let TargetKind::Finally { entries, .. } = &mut self.targets[at].kind {
                        entries.0.push(jump);
                    }
                    is_done = true;
                }
                TargetKind::Loop | TargetKind::Switch | TargetKind::Labeled | TargetKind::Catch => {
                }
            }
        }
        if !is_done {
            match exit {
                Exit::Break(target) => {
                    let jump = self.jump(Code::Jump, 0);
                    self.targets[target].breaks.0.push(jump);
                }
                Exit::Continue(target) => {
                    let jump = self.jump(Code::Jump, 0);
                    self.targets[target].continues.0.push(jump);
                }
                Exit::Return => self.emit_return(value)?,
            }
        }
        let here = self.here();
        for target in &mut self.targets[at..] {
            target.range_start = here;
        }
        Ok(())
    }

    /// Closes an iterator. With `quiet` errors are ignored.
    pub(super) fn close_iterator(&mut self, iterator: Reg, is_async: bool, quiet: bool) -> Result {
        if !is_async {
            self.emit(Code::CloseIterator, quiet.into(), iterator, 0, 0);
            return Ok(());
        }
        let free = self.next;
        let call = self.temps(2);
        let start = self.here();
        let key = self.method_key("return")?;
        self.emit(Code::GetMethod, 0, call, iterator, key);
        let missing = self.jump(Code::JumpIfNullish, call);
        self.copy(call + 1, iterator);
        self.emit(Code::Call, 0, call, call, 0);
        self.emit(Code::Await, 0, call, call, 0);
        if quiet {
            let end = self.here();
            self.add_handler(start, end, end, call);
        } else {
            self.emit(Code::CheckObject, 0, call, 0, 0);
        }
        self.land(missing)?;
        self.next = free;
        Ok(())
    }

    /// Compiles a `for` loop with a test.
    fn for_loop(&mut self, parts: &ForParts<'_, 'a>, labels: Vec<Name>) -> Result {
        self.open(parts.scope);
        let resource = match parts.init {
            Some(ForInit::Declare(kind, _))
                if matches!(kind, VariableKind::Using | VariableKind::AwaitUsing) =>
            {
                Some(*kind == VariableKind::AwaitUsing)
            }
            _ => None,
        };
        match resource {
            Some(is_async) => {
                self.with_resources(is_async, |this| this.for_rounds(parts, labels))?;
            }
            None => self.for_rounds(parts, labels)?,
        }
        self.close();
        Ok(())
    }

    /// Compiles what a `for` loop with a test does inside of its scope.
    fn for_rounds(&mut self, parts: &ForParts<'_, 'a>, labels: Vec<Name>) -> Result {
        match parts.init {
            Some(ForInit::Declare(kind, list)) => self.declarations(*kind, list)?,
            Some(ForInit::Expr(expr)) => self.discard(expr)?,
            None => {}
        }
        let env = self.scopes.last().and_then(|scope| scope.env);
        let copies = matches!(parts.init, Some(ForInit::Declare(VariableKind::Let, _)));
        let env = env.filter(|_| copies);
        if let Some(env) = env {
            self.emit(Code::CopyEnv, 0, env, 0, 0);
        }
        self.enter(TargetKind::Loop, labels);
        let first = parts.test.map(|_| self.jump(Code::Jump, 0));
        let start = self.here();
        self.statement(parts.body)?;
        self.end_round()?;
        if let Some(env) = env {
            self.emit(Code::CopyEnv, 0, env, 0, 0);
        }
        if let Some(update) = parts.update {
            self.discard(update)?;
        }
        if let Some(first) = first {
            self.land(first)?;
        }
        self.repeat_if(parts.test, start)?;
        self.leave_loop()
    }

    /// Compiles a `for` loop over something.
    fn for_each(&mut self, parts: &EachParts<'_, 'a>, labels: Vec<Name>) -> Result {
        if let ForTarget::Declare(_, pattern, Some(value)) = parts.target {
            self.assignment(AssignOp::Plain, pattern, value)?;
        }
        self.open(parts.scope);
        let iterator = self.temps(2);
        let value = self.temp();
        self.to(parts.object, value)?;
        self.at = parts.object.at;
        let is_async = parts.kind == ForKind::AwaitOf;
        if parts.kind == ForKind::In {
            self.emit(Code::ForIn, 0, iterator, value, 0);
        } else {
            self.emit(Code::GetIterator, is_async.into(), iterator, value, 0);
        }

        self.enter(TargetKind::Loop, labels);
        let start = self.here();
        self.end_round()?;
        match parts.kind {
            ForKind::In => {
                self.emit(Code::NextName, 0, value, iterator, 0);
            }
            ForKind::Of => {
                self.emit(Code::Next, 0, value, iterator, 0);
            }
            ForKind::AwaitOf => {
                let nothing = self.temp();
                self.load(nothing, Value::UNDEFINED);
                self.emit(Code::CallNext, 0, value, iterator, nothing);
                self.emit(Code::Await, 0, value, value, 0);
                self.emit(Code::Unpack, 2, value, value, 0);
            }
        }
        let end = self.jump(Code::Jump, 0);
        self.renew_env();
        let is_closed = parts.kind != ForKind::In;
        if is_closed {
            self.enter(TargetKind::Iterator { iterator, is_async }, Vec::new());
        }
        self.round(parts, value)?;
        let error = self.temp();
        let handled = if is_closed {
            let before = self.pending_handlers.len();
            self.leave_handled(error);
            self.pending_handlers.len() - before
        } else {
            0
        };
        let continues = self.targets.last_mut().map(|target| &mut target.continues);
        let continues = continues.map(std::mem::take).unwrap_or_default();
        self.land_at(continues, start)?;
        self.jump_back(start);
        if is_closed {
            self.handle_here(handled);
            self.close_iterator(iterator, is_async, true)?;
            self.emit(Code::Throw, 0, error, 0, 0);
        }
        self.land(end)?;
        self.leave_loop()?;
        self.close();
        Ok(())
    }

    /// Makes a new environment for the innermost scope, for the next round of a
    /// loop.
    fn renew_env(&mut self) {
        let Some(scope) = self.scopes.last() else {
            return;
        };
        let Some(env) = scope.env else { return };
        let count = scope.info.map_or(0, |info| info.bindings.len()) as u16;
        let outer = self.scopes[..self.scopes.len() - 1].iter().rev();
        let parent = outer.filter_map(|scope| scope.env).next();
        self.emit(Code::NewEnv, 1, env, parent.unwrap_or(super::NONE), count);
    }

    /// Compiles a round of a loop over something, whose value is in a register.
    fn round(&mut self, parts: &EachParts<'_, 'a>, value: Reg) -> Result {
        match parts.target {
            ForTarget::Assign(pattern) => self.assign_pattern(pattern, value, None)?,
            ForTarget::Declare(VariableKind::Var, pattern, _) => {
                self.assign_pattern(pattern, value, None)?;
            }
            ForTarget::Declare(kind, pattern, _) => {
                if matches!(kind, VariableKind::Using | VariableKind::AwaitUsing) {
                    let is_async = *kind == VariableKind::AwaitUsing;
                    return self.with_resources(is_async, |this| {
                        if let Some(list) = this.resources {
                            this.emit(Code::AddResource, is_async.into(), list, value, 0);
                        }
                        this.assign_pattern(pattern, value, Some(*kind))?;
                        this.statement(parts.body)
                    });
                }
                self.assign_pattern(pattern, value, Some(*kind))?;
            }
        }
        self.statement(parts.body)
    }

    /// Enters a statement with a `finally`. Returns the register for why it
    /// runs; the next one is for the value.
    fn enter_finally(&mut self) -> Reg {
        let state = self.temps(2);
        let kind = TargetKind::Finally {
            state,
            entries: Label::default(),
            exits: Vec::new(),
        };
        self.enter(kind, Vec::new());
        state
    }

    /// Compiles the `finally` of the innermost statement that has one.
    fn finally(&mut self, state: Reg, body: impl FnOnce(&mut Self) -> Result) -> Result {
        let before = self.pending_handlers.len();
        let target = self.leave_handled(state + 1);
        let handled = self.pending_handlers.len() - before;
        let Some(TargetKind::Finally { entries, exits, .. }) = target.map(|target| target.kind)
        else {
            return Ok(());
        };
        self.load(state, Value::ZERO);
        let normal = self.jump(Code::Jump, 0);
        self.handle_here(handled);
        self.load(state, Value::int(1));
        self.land(normal)?;
        self.land_all(entries)?;
        let free = self.next;
        let saved = self.completion.map(|completion| {
            let saved = self.temp();
            self.copy(saved, completion);
            self.load(completion, Value::UNDEFINED);
            (completion, saved)
        });
        body(self)?;
        if let Some((completion, saved)) = saved {
            self.copy(completion, saved);
        }
        self.next = free;
        let done = self.emit(Code::JumpIfInt, 0, state, 0, 0);
        let mut jumps = Vec::new();
        for number in 0..exits.len() {
            jumps.push(self.emit(Code::JumpIfInt, 0, state, number as u16 + 2, 0));
        }
        self.emit(Code::Throw, 1, state + 1, 0, 0);
        for (jump, exit) in jumps.into_iter().zip(exits) {
            self.land(jump)?;
            self.leave(exit, state + 1)?;
        }
        self.land(done)
    }

    /// Compiles `try`.
    fn try_statement(
        &mut self,
        body: &Block<'a>,
        catch: Option<&Catch<'a>>,
        finally: Option<&Block<'a>>,
    ) -> Result {
        let state = finally.map(|_| self.enter_finally());
        if let Some(catch) = catch {
            let error = self.temp();
            self.enter(TargetKind::Catch, Vec::new());
            self.block(body)?;
            let before = self.pending_handlers.len();
            self.leave_handled(error);
            let handled = self.pending_handlers.len() - before;
            let end = self.jump(Code::Jump, 0);
            self.handle_here(handled);
            if let Some(completion) = self.completion {
                self.load(completion, Value::UNDEFINED);
            }
            self.open(catch.scope);
            if let Some(param) = &catch.param {
                self.assign_pattern(param, error, Some(VariableKind::Let))?;
            }
            self.block(catch.body)?;
            self.close();
            self.land(end)?;
        } else {
            self.block(body)?;
        }
        if let (Some(state), Some(finally)) = (state, finally) {
            self.finally(state, |this| this.block(finally))?;
        }
        Ok(())
    }

    /// Compiles `switch`.
    fn switch(
        &mut self,
        value: &Expr<'a>,
        scope: &Scope<'a>,
        cases: &[Case<'a>],
        labels: Vec<Name>,
    ) -> Result {
        let register = self.temp();
        self.to(value, register)?;
        self.open(scope);
        let mut empty = Vec::new();
        if let Some(scope) = self.scopes.last_mut() {
            scope.is_switch = true;
            for local in &scope.locals {
                if let (Location::Register(register), false) = (local.location, local.is_declared) {
                    empty.push(register);
                }
            }
        }
        for register in empty {
            self.load(register, Value::EMPTY);
        }
        self.functions(scope.functions)?;
        self.enter(TargetKind::Switch, labels);
        let mut jumps = Vec::new();
        for case in cases {
            let Some(test) = case.test else {
                jumps.push(None);
                continue;
            };
            let free = self.next;
            let is_long = self.unit.long_jumps;
            let test_register = self.any(bare(test))?;
            let jump = if is_long {
                let matches = self.temp();
                self.emit(Code::StrictEqual, 0, matches, register, test_register);
                self.jump(Code::JumpIf, matches)
            } else {
                self.emit(Code::JumpStrictEqual, 0, register, test_register, 0)
            };
            jumps.push(Some(jump));
            self.next = free;
        }
        let mut other = Some(self.jump(Code::Jump, 0));
        for (case, jump) in cases.iter().zip(jumps) {
            match jump {
                Some(jump) => self.land(jump)?,
                None => {
                    if let Some(jump) = other.take() {
                        self.land(jump)?;
                    }
                }
            }
            for stmt in case.body {
                self.statement(stmt)?;
            }
        }
        if let Some(jump) = other {
            self.land(jump)?;
        }
        self.leave_loop()?;
        self.close();
        Ok(())
    }
}
