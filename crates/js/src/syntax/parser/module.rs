//! Reading `import` and `export`.

use super::Parser;
use crate::syntax::ast::{
    Export, Import, ImportPhase, ModuleRequest, Pattern, Stmt, StmtKind, VariableKind,
};
use crate::syntax::lexer::{Kind, Result, Token, error};
use crate::syntax::names::{Name, known};

impl<'a> Parser<'a> {
    /// Reads a statement at the top of a module.
    pub(super) fn module_item(&mut self) -> Result<Stmt<'a>> {
        let at = self.token.start;
        let token = self.token.kind;
        let kind = match token {
            Kind::Import if !matches!(self.peek()?.kind, Kind::ParenOpen | Kind::Dot) => {
                self.expect(Kind::Import)?;
                self.import()?;
                StmtKind::Empty
            }
            Kind::Export => {
                self.expect(Kind::Export)?;
                self.export()?
            }
            _ => return self.statement_in_list(),
        };
        Ok(Stmt { at, kind })
    }

    /// Takes the word `from`.
    fn expect_from(&mut self) -> Result<()> {
        if self.eat_word(known::FROM)? {
            Ok(())
        } else {
            self.unexpected()
        }
    }

    /// Reads the name of a module with its attributes and the semicolon.
    /// Returns the number of the request.
    fn request(&mut self, phase: ImportPhase) -> Result<u32> {
        let specifier = self.expect(Kind::String)?.name;
        let mut attributes: Vec<(Name, Name)> = Vec::new();
        if self.eat(Kind::With)? {
            self.expect(Kind::BraceOpen)?;
            while self.token.kind != Kind::BraceClose {
                let token = self.advance()?;
                let key = match token.kind {
                    Kind::String => token.name,
                    _ => self.property_name(token)?,
                };
                if attributes.iter().any(|(known, _)| *known == key) {
                    let key = self.names.display(key);
                    return error(
                        token.start as usize,
                        format!("Import attributes has a duplicate key '{key}'"),
                    );
                }
                self.expect(Kind::Colon)?;
                let value = self.expect(Kind::String)?.name;
                attributes.push((key, value));
                if self.token.kind != Kind::BraceClose {
                    self.expect(Kind::Comma)?;
                }
            }
            self.advance()?;
        }
        self.semicolon()?;
        let known = self.requests.iter().position(|request| {
            request.specifier == specifier
                && request.phase == phase
                && request.attributes == attributes
        });
        if let Some(at) = known {
            return Ok(at as u32);
        }
        self.requests.push(ModuleRequest {
            specifier,
            attributes: self.arena.add_slice(&attributes),
            phase,
        });
        Ok(self.requests.len() as u32 - 1)
    }

    /// Takes a name and declares it as imported.
    fn import_name(&mut self) -> Result<Name> {
        let (name, at) = self.binding_name()?;
        self.declare(name, VariableKind::Import, at)?;
        Ok(name)
    }

    /// Takes a name or string that stands for an export.
    fn export_name(&mut self) -> Result<Token> {
        let token = self.advance()?;
        if token.kind != Kind::String {
            self.property_name(token)?;
            return Ok(token);
        }
        let text = self.names.text(token.name);
        if text
            .windows(2)
            .any(|pair| pair[0] == 0xed && pair[1] >= 0xa0)
        {
            return error(
                token.start as usize,
                "Invalid module export name: contains unpaired surrogate character",
            );
        }
        Ok(token)
    }

    /// Reads an import from after `import`.
    fn import(&mut self) -> Result<()> {
        if self.token.kind == Kind::String {
            self.request(ImportPhase::Evaluation)?;
            return Ok(());
        }
        let mut phase = ImportPhase::Evaluation;
        if self.is_word(known::DEFER) && self.peek()?.kind == Kind::Star {
            self.advance()?;
            phase = ImportPhase::Defer;
        } else if self.is_word(known::SOURCE) {
            let next = self.peek()?;
            let third = self.peek_second(next);
            let is_from = |token: &Token| token.kind == Kind::Ident && token.name == known::FROM;
            if next.kind == Kind::Ident && (!is_from(&next) || is_from(&third?)) {
                self.advance()?;
                phase = ImportPhase::Source;
            }
        }
        let mut found: Vec<(Option<Name>, Name)> = Vec::new();
        let mut goes_on = true;
        if self.token.kind == Kind::Ident {
            found.push((Some(known::DEFAULT), self.import_name()?));
            goes_on = phase != ImportPhase::Source && self.eat(Kind::Comma)?;
        }
        if goes_on && self.eat(Kind::Star)? {
            if !self.eat_word(known::AS)? {
                return self.unexpected();
            }
            found.push((None, self.import_name()?));
        } else if goes_on {
            self.expect(Kind::BraceOpen)?;
            while self.token.kind != Kind::BraceClose {
                let is_plain = self.token.kind == Kind::Ident;
                if is_plain && !matches!(self.peek()?.name, known::AS) {
                    let name = self.import_name()?;
                    found.push((Some(name), name));
                } else {
                    let name = self.export_name()?.name;
                    if !self.eat_word(known::AS)? {
                        return self.unexpected();
                    }
                    found.push((Some(name), self.import_name()?));
                }
                if self.token.kind != Kind::BraceClose {
                    self.expect(Kind::Comma)?;
                }
            }
            self.advance()?;
        }
        self.expect_from()?;
        let request = self.request(phase)?;
        let imports = found.into_iter().map(|(name, local)| Import {
            request,
            name,
            local,
        });
        self.imports.extend(imports);
        Ok(())
    }

    /// Notes an exported name.
    fn add_exported(&mut self, name: Name, at: u32) -> Result<()> {
        if !self.exported.insert(name) {
            let name = self.names.display(name);
            return error(at as usize, format!("Duplicate export of '{name}'"));
        }
        Ok(())
    }

    /// Notes that a variable is exported.
    fn export_local(&mut self, local: Name, name: Name, at: u32) -> Result<()> {
        self.add_exported(name, at)?;
        self.exported_locals.push((local, name, at));
        Ok(())
    }

    /// Notes that all variables of a pattern are exported.
    fn export_pattern(&mut self, pattern: &Pattern<'a>) -> Result<()> {
        match pattern {
            Pattern::Ident(name, at) => self.export_local(*name, *name, *at),
            Pattern::Target(_) => Ok(()),
            Pattern::Object {
                properties, rest, ..
            } => {
                for (_, element) in *properties {
                    self.export_pattern(&element.pattern)?;
                }
                rest.map_or(Ok(()), |rest| self.export_pattern(rest))
            }
            Pattern::Array { elements, rest, .. } => {
                for element in elements.iter().flatten() {
                    self.export_pattern(&element.pattern)?;
                }
                rest.map_or(Ok(()), |rest| self.export_pattern(rest))
            }
        }
    }

    /// Reads an export from after `export`.
    fn export(&mut self) -> Result<StmtKind<'a>> {
        let at = self.token.start;
        let kind = self.token.kind;
        match kind {
            Kind::Default => {
                self.expect(Kind::Default)?;
                self.export_default()
            }
            Kind::Star => {
                self.advance()?;
                let mut name = None;
                if self.eat_word(known::AS)? {
                    let token = self.export_name()?;
                    self.add_exported(token.name, token.start)?;
                    name = Some(token.name);
                }
                self.expect_from()?;
                let request = self.request(ImportPhase::Evaluation)?;
                self.exports.push(match name {
                    None => Export::Star(request),
                    Some(name) => Export::Indirect {
                        name,
                        request,
                        import: None,
                    },
                });
                Ok(StmtKind::Empty)
            }
            Kind::BraceOpen => {
                self.export_list()?;
                Ok(StmtKind::Empty)
            }
            Kind::Var | Kind::Const | Kind::Class | Kind::Function => {
                let stmt = self.statement_in_list()?;
                self.export_declared(&stmt, at)
            }
            Kind::Ident if self.is_word(known::LET) || self.at_async_function()? => {
                let stmt = self.statement_in_list()?;
                self.export_declared(&stmt, at)
            }
            _ => self.unexpected(),
        }
    }

    /// Exports what a statement declares.
    fn export_declared(&mut self, stmt: &Stmt<'a>, at: u32) -> Result<StmtKind<'a>> {
        match stmt.kind {
            StmtKind::Declare(_, list) => {
                for (pattern, _) in list {
                    self.export_pattern(pattern)?;
                }
            }
            StmtKind::Function(function) => {
                if let Some(name) = function.name {
                    self.export_local(name, name, at)?;
                }
            }
            StmtKind::Class(class) => {
                if let Some(name) = class.name {
                    self.export_local(name, name, at)?;
                }
            }
            _ => return self.unexpected(),
        }
        Ok(stmt.kind)
    }

    /// Reads the default export.
    fn export_default(&mut self) -> Result<StmtKind<'a>> {
        let at = self.token.start;
        let is_async = self.at_async_function()?;
        if is_async || self.token.kind == Kind::Function {
            self.check_keyword()?;
            if is_async {
                self.advance()?;
            }
            self.advance()?;
            let kind = self.function_declaration(at, is_async, true)?;
            if let StmtKind::Function(function) = kind
                && let Some(name) = function.name
            {
                self.export_local(name, known::DEFAULT, at)?;
            }
            return Ok(kind);
        }
        if self.token.kind == Kind::Class {
            self.check_keyword()?;
            let class = self.class(false)?;
            if let Some(name) = class.name {
                self.declare(name, VariableKind::Class, at)?;
                self.export_local(name, known::DEFAULT, at)?;
                return Ok(StmtKind::Class(class));
            }
            self.declare(known::STAR_DEFAULT, VariableKind::Let, at)?;
            self.export_local(known::STAR_DEFAULT, known::DEFAULT, at)?;
            let expr = crate::syntax::ast::Expr {
                at,
                kind: crate::syntax::ast::ExprKind::Class(class),
            };
            return Ok(StmtKind::ExportDefault(self.keep(expr)));
        }
        let expr = self.assign()?;
        self.semicolon()?;
        self.declare(known::STAR_DEFAULT, VariableKind::Let, at)?;
        self.export_local(known::STAR_DEFAULT, known::DEFAULT, at)?;
        Ok(StmtKind::ExportDefault(self.keep(expr)))
    }

    /// Reads exports in braces.
    fn export_list(&mut self) -> Result<()> {
        self.advance()?;
        let mut found: Vec<(Token, Token)> = Vec::new();
        while self.token.kind != Kind::BraceClose {
            let local = self.export_name()?;
            let mut name = local;
            if self.eat_word(known::AS)? {
                name = self.export_name()?;
            }
            found.push((local, name));
            if self.token.kind != Kind::BraceClose {
                self.expect(Kind::Comma)?;
            }
        }
        self.advance()?;
        if self.eat_word(known::FROM)? {
            let request = self.request(ImportPhase::Evaluation)?;
            for (local, name) in found {
                self.add_exported(name.name, name.start)?;
                self.exports.push(Export::Indirect {
                    name: name.name,
                    request,
                    import: Some(local.name),
                });
            }
            return Ok(());
        }
        for (local, name) in found {
            if local.kind != Kind::Ident {
                return error(local.start as usize, "Unexpected export of a reserved word");
            }
            self.check_name(local.name, local.start)?;
            self.export_local(local.name, name.name, name.start)?;
        }
        self.semicolon()
    }
}
