//! Reads and checks declarations and statements.

use super::library::{self, Allowed};
use super::tokens::{Fault, IS_RESERVED, Lexeme, Token};
use super::tree::{
    Base, Binary, Expression, Form, Function, Interface, Loop, Member, Precision, Role, SAMPLERS,
    Statement, Structure, Tree, Type, Variable,
};
use super::{Numbers, Shape, Stage, limits};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// What a name stands for.
#[derive(Clone, Debug)]
pub(super) enum Meaning {
    /// A variable by its number.
    Variable(usize),
    /// A constant of the language.
    Number(i32),
    /// A structure.
    Structure(Arc<Structure>),
    /// Functions of that name.
    Functions(Vec<usize>),
    /// A block of uniforms.
    Block,
}

/// The precisions declared for a scope.
#[derive(Clone, Debug, Default)]
struct Defaults {
    /// That of fractions.
    float: Option<Precision>,
    /// That of whole numbers.
    int: Option<Precision>,
    /// Those of textures.
    samplers: Vec<(Shape, Numbers, Precision)>,
}

/// The words before a type.
#[derive(Clone, Debug, Default)]
struct Qualifiers {
    /// `invariant`.
    is_invariant: bool,
    /// `flat` or `smooth`.
    interpolation: Option<&'static str>,
    /// `centroid`.
    is_centroid: bool,
    /// `const`, `attribute`, `varying`, `uniform`, `in`, `out` or `inout`.
    storage: Option<&'static str>,
    /// Whether `const` came before `in`.
    is_constant: bool,
    /// `lowp`, `mediump` or `highp`.
    precision: Option<Precision>,
    /// `layout`.
    layout: Layout,
    /// Whether any word was there.
    is_any: bool,
}

/// What `layout` asks for.
#[derive(Clone, Copy, Debug, Default)]
struct Layout {
    /// The place of an input or output.
    location: Option<u32>,
    /// Whether matrices lie row by row.
    is_row_major: Option<bool>,
    /// `std140`, `shared` or `packed`.
    packing: Option<&'static str>,
}

impl Layout {
    /// Whether nothing is asked for.
    fn is_empty(self) -> bool {
        self.location.is_none() && self.is_row_major.is_none() && self.packing.is_none()
    }
}

/// What the parser is in the middle of.
#[derive(Clone, Debug)]
struct Within {
    /// How many loops are around the statement.
    loops: usize,
    /// How many switches are around the statement.
    switches: usize,
    /// What the innermost switch looks at.
    switched: Base,
}

/// Reads a shader.
pub(super) struct Parser {
    /// Its tokens.
    lexemes: Vec<Lexeme>,
    /// The next of them.
    at: usize,
    /// What the shader may use.
    pub allowed: Allowed,
    /// The result.
    pub tree: Tree,
    /// What names stand for, the innermost scope at the end. The first holds
    /// what the language brings, the second is that of the whole shader.
    scopes: Vec<HashMap<Rc<str>, Meaning>>,
    /// The precisions of each scope.
    defaults: Vec<Defaults>,
    /// The function that is read.
    pub function: Option<usize>,
    /// Whether the function gave a value back somewhere.
    has_result: bool,
    /// What is around the statement that is read.
    within: Within,
    /// How many things are open that need the stack.
    pub depth: usize,
    /// What blocks lie like if they do not say.
    block_layout: Layout,
    /// How many words the shader's own variables take.
    own_words: u32,
    /// Whether everything is invariant.
    is_all_invariant: bool,
}

/// The result of reading something.
pub(super) type Parsed<T> = Result<T, Fault>;

/// Words that may not be used in either version.
const RESERVED: &str = " asm class union enum typedef template this goto inline noinline volatile \
    public static extern external interface long short double half fixed unsigned superp input \
    output hvec2 hvec3 hvec4 dvec2 dvec3 dvec4 fvec2 fvec3 fvec4 sampler1D sampler1DShadow \
    sampler2DRect sampler3DRect sampler2DRectShadow sizeof cast namespace using ";

/// Words that may not be used in version 1.00 besides.
const RESERVED_OLD: &str = " packed switch default flat sampler3D sampler2DShadow ";

/// Words that may not be used in version 3.00 besides.
const RESERVED_NEW: &str = " attribute varying coherent restrict readonly writeonly resource \
    atomic_uint noperspective patch sample subroutine common partition active filter image1D \
    image2D image3D imageCube iimage1D iimage2D iimage3D iimageCube uimage1D uimage2D uimage3D \
    uimageCube image1DArray image2DArray iimage1DArray iimage2DArray uimage1DArray uimage2DArray \
    image1DShadow image2DShadow image1DArrayShadow image2DArrayShadow \
    imageBuffer iimageBuffer uimageBuffer sampler1DArray sampler1DArrayShadow isampler1D \
    isampler1DArray usampler1D usampler1DArray isampler2DRect usampler2DRect samplerBuffer \
    isamplerBuffer usamplerBuffer sampler2DMS isampler2DMS usampler2DMS sampler2DMSArray \
    isampler2DMSArray usampler2DMSArray ";

/// The words of both versions besides types.
const KEYWORDS: &str = " attribute const uniform varying break continue do for while if else in \
    out inout true false lowp mediump highp precision invariant discard return struct ";

/// The words of version 3.00 besides types.
const KEYWORDS_NEW: &str = " layout centroid flat smooth switch case default ";

/// Says whether a word is in one of the lists.
fn is_listed(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|other| other == word)
}

/// Returns the type a keyword stands for.
fn basic_type(name: &str, version: u32) -> Option<Type> {
    let is_modern = version == 300;
    let size = |text: &str| match text.as_bytes() {
        [size @ b'2'..=b'4'] => Some(size - b'0'),
        _ => None,
    };
    let vector = |prefix, base| Some(Type::vector(base, size(name.strip_prefix(prefix)?)?));
    Some(match name {
        "void" => Type::VOID,
        "float" => Type::FLOAT,
        "int" => Type::INT,
        "uint" if is_modern => Type::scalar(Base::Uint),
        "bool" => Type::BOOL,
        _ if name.starts_with("mat") => {
            let rest = &name[3..];
            match rest.split_once('x') {
                Some((columns, rows)) if is_modern => Type::matrix(size(columns)?, size(rows)?),
                Some(_) => return None,
                None => Type::matrix(size(rest)?, size(rest)?),
            }
        }
        _ if name.contains("sampler") => {
            let (_, shape, numbers) = *SAMPLERS.iter().find(|(known, ..)| *known == name)?;
            if !is_modern && !matches!(name, "sampler2D" | "samplerCube") {
                return None;
            }
            Type::scalar(Base::Sampler(shape, numbers))
        }
        _ => vector("vec", Base::Float)
            .or_else(|| vector("ivec", Base::Int))
            .or_else(|| vector("bvec", Base::Bool))
            .or_else(|| vector("uvec", Base::Uint).filter(|_| is_modern))?,
    })
}

/// Reads and checks a shader.
///
/// # Errors
/// The first fault.
pub(super) fn parse(
    lexemes: Vec<Lexeme>,
    allowed: Allowed,
    is_all_invariant: bool,
) -> Result<Tree, Fault> {
    let is_vertex = allowed.stage == Stage::Vertex;
    let low = |shape| (shape, Numbers::Float, Precision::Low);
    let defaults = Defaults {
        float: is_vertex.then_some(Precision::High),
        int: Some(if is_vertex {
            Precision::High
        } else {
            Precision::Medium
        }),
        samplers: vec![low(Shape::Plane), low(Shape::Cube)],
    };
    if is_all_invariant && !is_vertex && allowed.version == 300 {
        let reason = "#pragma STDGL invariant(all) can not be used in fragment shader";
        return Err(Fault::new(lexemes[0].place, "invariant", reason));
    }
    let mut parser = Parser {
        lexemes,
        at: 0,
        allowed,
        tree: Tree::default(),
        scopes: vec![HashMap::new(), HashMap::new()],
        defaults: vec![defaults],
        function: None,
        has_result: false,
        within: Within {
            loops: 0,
            switches: 0,
            switched: Base::Void,
        },
        depth: 0,
        block_layout: Layout::default(),
        own_words: 0,
        is_all_invariant,
    };
    parser.program()?;
    Ok(parser.tree)
}

impl Parser {
    /// Returns the next token.
    pub fn peek(&self) -> &Token {
        &self.lexemes[self.at].token
    }

    /// Returns the token some places after the next.
    fn peek_at(&self, after: usize) -> &Token {
        let last = self.lexemes.len() - 1;
        &self.lexemes[(self.at + after).min(last)].token
    }

    /// Steps over the next token.
    pub fn advance(&mut self) {
        self.at = (self.at + 1).min(self.lexemes.len() - 1);
    }

    /// Takes a symbol if it is next.
    pub fn take(&mut self, symbol: &str) -> bool {
        let is_next = matches!(self.peek(), Token::Symbol(next) if *next == symbol);
        if is_next {
            self.advance();
        }
        is_next
    }

    /// Says whether a symbol is next.
    pub fn is_at(&self, symbol: &str) -> bool {
        matches!(self.peek(), Token::Symbol(next) if *next == symbol)
    }

    /// Takes a symbol that has to be next.
    pub fn expect(&mut self, symbol: &str) -> Parsed<()> {
        if self.take(symbol) {
            Ok(())
        } else {
            Err(self.syntax())
        }
    }

    /// Returns the next token if it is a name or keyword.
    fn peek_word(&self) -> Option<&Rc<str>> {
        match self.peek() {
            Token::Name(name) => Some(name),
            _ => None,
        }
    }

    /// Takes a keyword if it is next.
    fn take_word(&mut self, word: &str) -> bool {
        let is_next = self.peek_word().is_some_and(|next| &**next == word);
        if is_next {
            self.advance();
        }
        is_next
    }

    /// Makes a fault at the token before the next.
    pub fn fault(&self, token: impl Into<String>, reason: impl Into<String>) -> Fault {
        Fault::new(self.lexemes[self.at.saturating_sub(1)].place, token, reason)
    }

    /// Makes a fault for a token that does not fit.
    pub fn syntax(&self) -> Fault {
        let next = &self.lexemes[self.at];
        match &next.token {
            Token::Name(name) if self.is_reserved(name) => {
                Fault::new(next.place, &**name, IS_RESERVED)
            }
            Token::End => Fault::new(next.place, "", "syntax error"),
            token => Fault::new(next.place, token.to_string(), "syntax error"),
        }
    }

    /// Whether the shader is written in version 3.00.
    pub fn is_modern(&self) -> bool {
        self.allowed.version == 300
    }

    /// Notes that something was opened that needs the stack.
    pub fn enter(&mut self) -> Parsed<()> {
        self.depth += 1;
        if self.depth > limits::DEPTH {
            return Err(Fault::whole("Expression too complex."));
        }
        Ok(())
    }

    /// Notes that it was closed.
    pub fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Says whether a word may not be used for anything.
    fn is_reserved(&self, word: &str) -> bool {
        let others = if self.is_modern() {
            RESERVED_NEW
        } else {
            RESERVED_OLD
        };
        is_listed(RESERVED, word) || is_listed(others, word)
    }

    /// Says whether a word belongs to the language.
    fn is_keyword(&self, word: &str) -> bool {
        is_listed(KEYWORDS, word)
            || self.is_modern() && is_listed(KEYWORDS_NEW, word)
            || basic_type(word, self.allowed.version).is_some()
    }

    /// Takes a name that is not a keyword.
    pub fn name(&mut self) -> Parsed<Rc<str>> {
        match self.peek() {
            Token::Name(name) if !self.is_keyword(name) && !self.is_reserved(name) => {
                let name = name.clone();
                self.advance();
                Ok(name)
            }
            _ => Err(self.syntax()),
        }
    }

    /// Takes a name that is given to something new.
    fn new_name(&mut self) -> Parsed<Rc<str>> {
        let name = self.name()?;
        self.check_name(&name)?;
        Ok(name)
    }

    /// Refuses names that shaders may not give.
    fn check_name(&self, name: &str) -> Parsed<()> {
        if name.starts_with("gl_") {
            return Err(self.fault(name, "reserved built-in name"));
        }
        if name.starts_with("webgl_") || name.starts_with("_webgl_") {
            return Err(self.fault(name, "reserved built-in name"));
        }
        if !self.is_modern() && name.contains("__") {
            let reason = "identifiers containing two consecutive underscores (__) are reserved as possible future keywords";
            return Err(self.fault(name, reason));
        }
        Ok(())
    }

    /// Opens a scope.
    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.defaults.push(Defaults::default());
    }

    /// Closes the innermost scope.
    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.defaults.pop();
    }

    /// Whether the scope is that of the whole shader.
    fn is_global(&self) -> bool {
        self.scopes.len() == 2
    }

    /// Finds what a name stands for.
    pub fn find(&mut self, name: &str) -> Option<Meaning> {
        if let Some(found) = self.scopes.iter().rev().find_map(|scope| scope.get(name)) {
            return Some(found.clone());
        }
        if !name.starts_with("gl_") {
            return None;
        }
        let meaning = if let Some(value) = library::find_constant(name, &self.allowed) {
            Meaning::Number(value)
        } else if name == "gl_DepthRange" {
            let structure = self.depth_range();
            let role = Role::BuiltIn(super::tree::BuiltIn::DepthRange);
            let kind = Type::scalar(Base::Struct(structure));
            Meaning::Variable(self.add_variable(name, kind, role, None))
        } else {
            let (built_in, kind, precision) = library::find_variable(name, &self.allowed)?;
            Meaning::Variable(self.add_variable(name, kind, Role::BuiltIn(built_in), precision))
        };
        self.scopes[0].insert(name.into(), meaning.clone());
        Some(meaning)
    }

    /// Makes the structure of `gl_DepthRange`.
    fn depth_range(&mut self) -> Arc<Structure> {
        let member = |name: &str| Member {
            name: name.to_owned(),
            kind: Type::FLOAT,
            precision: Some(Precision::High),
            is_row_major: false,
        };
        Arc::new(Structure {
            name: "gl_DepthRangeParameters".to_owned(),
            members: vec![member("near"), member("far"), member("diff")],
            depth: 1,
        })
    }

    /// Adds a variable without a name in any scope.
    pub fn add_variable(
        &mut self,
        name: &str,
        kind: Type,
        role: Role,
        precision: Option<Precision>,
    ) -> usize {
        self.tree.variables.push(Variable {
            name: name.to_owned(),
            kind,
            role,
            precision,
            is_invariant: false,
            is_flat: false,
            is_centroid: false,
            location: None,
            value: None,
            is_counter: false,
            is_indexed: false,
            is_used: false,
        });
        self.tree.variables.len() - 1
    }

    /// Gives a name a meaning in the innermost scope.
    fn define(&mut self, name: &Rc<str>, meaning: Meaning) -> Parsed<()> {
        let scope = self.scopes.last_mut().expect("there are scopes");
        if scope.insert(name.clone(), meaning).is_some() {
            return Err(self.fault(&**name, "redefinition"));
        }
        Ok(())
    }

    /// Reads all of the shader.
    fn program(&mut self) -> Parsed<()> {
        while *self.peek() != Token::End {
            self.external()?;
        }
        let main = self
            .tree
            .functions
            .iter()
            .position(|function| function.name == "main");
        match main {
            Some(main) if self.tree.functions[main].body.is_some() => self.tree.main = main,
            _ => return Err(Fault::whole("Missing main()")),
        }
        self.check_calls()?;
        self.check_outputs()
    }

    /// Refuses recursion, calls of functions without a body and chains of
    /// calls that are too long.
    fn check_calls(&mut self) -> Parsed<()> {
        let functions = &self.tree.functions;
        let mut calls = vec![Vec::new(); functions.len()];
        for (function, calls) in functions.iter().zip(&mut calls) {
            for statement in function.body.iter().flatten() {
                statement.walk(&mut |part| {
                    if let Form::Call(callee, _) = &part.form
                        && !calls.contains(callee)
                    {
                        calls.push(*callee);
                    }
                });
            }
        }
        let mut depths = vec![None; functions.len()];
        for start in 0..functions.len() {
            let mut chain = vec![(start, 0)];
            while let Some((current, next)) = chain.last().copied() {
                if functions[current].body.is_none() && chain.len() > 1 {
                    let reason = format!(
                        "Undefined function '{}()' used in the following call chain",
                        functions[current].name
                    );
                    return Err(Fault::whole(reason));
                }
                let Some(callee) = calls[current].get(next).copied() else {
                    let deepest = calls[current]
                        .iter()
                        .filter_map(|callee| depths[*callee])
                        .max();
                    depths[current] = Some(deepest.unwrap_or(0) + 1);
                    chain.pop();
                    continue;
                };
                chain.last_mut().expect("the chain has a start").1 += 1;
                if chain.iter().any(|(function, _)| *function == callee) {
                    let names: Vec<&str> = chain
                        .iter()
                        .map(|(function, _)| &*functions[*function].name)
                        .collect();
                    let reason = format!(
                        "Recursive function call in the following call chain: {} <- {}",
                        functions[callee].name,
                        names.into_iter().rev().collect::<Vec<_>>().join(" <- ")
                    );
                    return Err(Fault::whole(reason));
                }
                if depths[callee].is_none() {
                    chain.push((callee, 0));
                }
            }
            if depths[start].is_some_and(|depth| depth > limits::DEPTH) {
                let reason = format!(
                    "Call stack too deep (larger than {}) in function: {}",
                    limits::DEPTH,
                    functions[start].name
                );
                return Err(Fault::whole(reason));
            }
        }
        Ok(())
    }

    /// Checks the colors a shader gives.
    fn check_outputs(&self) -> Parsed<()> {
        let is_used = |wanted| {
            let mut variables = self.tree.variables.iter();
            variables.any(|variable| variable.is_used && variable.role == Role::BuiltIn(wanted))
        };
        if is_used(super::tree::BuiltIn::FragColor) && is_used(super::tree::BuiltIn::FragData) {
            return Err(Fault::whole("cannot use both gl_FragData and gl_FragColor"));
        }
        let colors: Vec<&Variable> = self
            .tree
            .variables
            .iter()
            .filter(|variable| variable.role == Role::Color)
            .collect();
        let mut taken = 0_u32;
        for color in &colors {
            if color.location.is_none() && colors.len() > 1 {
                let reason =
                    "must explicitly specify all locations when using multiple fragment outputs";
                return Err(self.fault(&*color.name, reason));
            }
            let first = color.location.unwrap_or(0);
            let count = color.kind.list.unwrap_or(1);
            if u64::from(first) + u64::from(count) > u64::from(limits::DRAW_BUFFERS) {
                let reason = "output location must be < MAX_DRAW_BUFFERS";
                return Err(self.fault(&*color.name, reason));
            }
            let places = ((1 << count) - 1) << first;
            if taken & places != 0 {
                let reason = "conflicting output locations with previously defined output";
                return Err(self.fault(&*color.name, reason));
            }
            taken |= places;
        }
        Ok(())
    }

    /// Reads a declaration outside of functions.
    fn external(&mut self) -> Parsed<()> {
        if self.is_modern() && self.take(";") {
            return Ok(());
        }
        if self.take_word("precision") {
            return self.precision_statement();
        }
        let start = self.at;
        let qualifiers = self.qualifiers(false)?;
        if qualifiers.is_any && self.is_declaration_of_names() {
            return self.redeclare(&qualifiers);
        }
        if self.is_modern() && qualifiers.storage == Some("uniform") {
            if self.take(";") {
                return self.block_defaults(&qualifiers);
            }
            let is_block = matches!(self.peek(), Token::Name(name)
                if basic_type(name, 300).is_none() && &**name != "struct")
                && matches!(self.peek_at(1), Token::Symbol("{"));
            if is_block {
                return self.block(&qualifiers);
            }
        }
        let kind = self.type_specifier(true)?;
        if self.take(";") {
            return self.empty_declaration(&qualifiers, &kind);
        }
        if matches!(self.peek_at(1), Token::Symbol("(")) {
            return self.function(start, &qualifiers, kind);
        }
        let declared = self.declarators(&qualifiers, &kind)?;
        self.tree.globals.extend(declared);
        Ok(())
    }

    /// Checks a declaration without any name.
    fn empty_declaration(&self, qualifiers: &Qualifiers, kind: &Type) -> Parsed<()> {
        if kind.list == Some(0) {
            return Err(self.fault("", "implicitly sized arrays need to be initialized"));
        }
        if !qualifiers.layout.is_empty() {
            return Err(self.fault(
                "layout",
                "invalid layout qualifier for an empty declaration",
            ));
        }
        if qualifiers.precision.is_some() {
            self.precision_of(kind, qualifiers.precision)?;
        }
        Ok(())
    }

    /// Says whether after qualifiers only names of known variables follow.
    fn is_declaration_of_names(&self) -> bool {
        matches!(self.peek(), Token::Name(name)
            if !self.is_keyword(name) && !self.is_reserved(name))
            && matches!(self.peek_at(1), Token::Symbol(";" | ","))
    }

    /// Reads `invariant` with the names of variables.
    fn redeclare(&mut self, qualifiers: &Qualifiers) -> Parsed<()> {
        let is_plain = qualifiers.is_invariant
            && qualifiers.storage.is_none()
            && qualifiers.precision.is_none()
            && qualifiers.interpolation.is_none();
        if !is_plain {
            return Err(self.syntax());
        }
        loop {
            let name = self.name()?;
            let Some(Meaning::Variable(variable)) = self.find(&name) else {
                let reason = "undeclared identifier declared as invariant or precise";
                return Err(self.fault(&*name, reason));
            };
            if !self.can_be_invariant(variable) {
                return Err(self.fault("invariant", "Cannot be qualified as invariant."));
            }
            self.tree.variables[variable].is_invariant = true;
            if !self.take(",") {
                return self.expect(";");
            }
        }
    }

    /// Says whether a variable may be declared invariant.
    fn can_be_invariant(&self, variable: usize) -> bool {
        use super::tree::BuiltIn;
        match self.tree.variables[variable].role {
            Role::Varying => !self.is_modern() || self.allowed.stage == Stage::Vertex,
            Role::Color => true,
            Role::BuiltIn(BuiltIn::FragCoord | BuiltIn::PointCoord) => !self.is_modern(),
            Role::BuiltIn(
                BuiltIn::Position
                | BuiltIn::PointSize
                | BuiltIn::FragColor
                | BuiltIn::FragData
                | BuiltIn::FragDepth,
            ) => true,
            _ => false,
        }
    }

    /// Reads `precision` with a precision and a type.
    fn precision_statement(&mut self) -> Parsed<()> {
        let Some(precision) = self.take_precision() else {
            return Err(self.syntax());
        };
        let word = self.peek_word().cloned().ok_or_else(|| self.syntax())?;
        let kind = basic_type(&word, self.allowed.version).ok_or_else(|| self.syntax())?;
        self.advance();
        let defaults = self.defaults.last_mut().expect("there are scopes");
        match kind.base {
            Base::Float if kind.is_scalar() => defaults.float = Some(precision),
            Base::Int if kind.is_scalar() => defaults.int = Some(precision),
            Base::Sampler(shape, numbers) => {
                defaults.samplers.insert(0, (shape, numbers, precision));
            }
            _ => {
                let reason = "illegal type argument for default precision qualifier";
                return Err(self.fault(&*word, reason));
            }
        }
        self.expect(";")
    }

    /// Takes the name of a precision.
    fn take_precision(&mut self) -> Option<Precision> {
        let precision = match &**self.peek_word()? {
            "lowp" => Precision::Low,
            "mediump" => Precision::Medium,
            "highp" => Precision::High,
            _ => return None,
        };
        self.advance();
        Some(precision)
    }

    /// Reads the words before a type and checks their order.
    fn qualifiers(&mut self, is_parameter: bool) -> Parsed<Qualifiers> {
        let mut out = Qualifiers::default();
        let mut last = 0;
        while let Some(word) = self.peek_word().cloned() {
            if self.is_reserved(&word) {
                return Err(self.syntax());
            }
            let is_modern = self.is_modern();
            let rank = match &*word {
                "invariant" => 1,
                "smooth" | "flat" if is_modern => 2,
                "layout" if is_modern => 3,
                "centroid" if is_modern => 4,
                "const" if is_parameter => 4,
                "const" | "attribute" | "varying" | "uniform" | "in" | "out" | "inout" => 5,
                "lowp" | "mediump" | "highp" => 6,
                _ => break,
            };
            self.advance();
            if rank < last {
                let reason = match last {
                    6 => "Precision qualifiers have to be after storage qualifiers.",
                    _ if rank == 1 => "The invariant qualifier has to be first in the expression.",
                    _ => "Storage qualifiers have to be after interpolation qualifiers.",
                };
                return Err(self.fault("qualifier sequence", reason));
            }
            let is_twice = rank == last;
            if is_twice && rank != 3 {
                let reason = format!("duplicate qualifier: {word}");
                return Err(self.fault("qualifier sequence", reason));
            }
            last = rank;
            match rank {
                1 => out.is_invariant = true,
                2 => out.interpolation = Some(if &*word == "flat" { "flat" } else { "smooth" }),
                3 => self.layout(&mut out.layout)?,
                4 if &*word == "const" => out.is_constant = true,
                4 => out.is_centroid = true,
                5 => out.storage = Some(self.storage(&word, is_parameter)?),
                _ => {
                    self.at -= 1;
                    out.precision = self.take_precision();
                }
            }
            out.is_any = true;
        }
        if out.is_constant && !out.storage.is_none_or(|storage| storage == "in") {
            return Err(self.fault(
                out.storage.unwrap_or_default(),
                "invalid parameter qualifier",
            ));
        }
        if is_parameter && (out.is_invariant || out.interpolation.is_some() || out.is_centroid) {
            return Err(self.fault("", "invalid parameter qualifier"));
        }
        if is_parameter && !out.layout.is_empty() {
            return Err(self.fault("layout", "only allowed at interface block or global scope"));
        }
        Ok(out)
    }

    /// Checks a word that says what a variable is there for.
    fn storage(&self, word: &str, is_parameter: bool) -> Parsed<&'static str> {
        const WORDS: [&str; 7] = [
            "const",
            "attribute",
            "varying",
            "uniform",
            "in",
            "out",
            "inout",
        ];
        let word = *WORDS
            .iter()
            .find(|known| **known == word)
            .expect("the word was looked at");
        if is_parameter {
            return match word {
                "in" | "out" | "inout" => Ok(word),
                _ => Err(self.fault(word, "invalid parameter qualifier")),
            };
        }
        match word {
            "in" | "out" if !self.is_modern() => Err(self.fault(
                word,
                "storage qualifier supported in GLSL ES 3.00 and above only",
            )),
            "inout" => Err(self.fault(word, "invalid qualifier: can be used only with parameters")),
            "attribute" if self.allowed.stage == Stage::Fragment => {
                Err(self.fault(word, " supported in vertex shaders only"))
            }
            "const" => Ok(word),
            _ if !self.is_global() => Err(self.fault(word, "only allowed at global scope")),
            _ => Ok(word),
        }
    }

    /// Reads what stands in the brackets of `layout`.
    fn layout(&mut self, out: &mut Layout) -> Parsed<()> {
        self.expect("(")?;
        loop {
            let word = self.peek_word().cloned().ok_or_else(|| self.syntax())?;
            self.advance();
            if self.take("=") {
                let value = match *self.peek() {
                    Token::Int(value) | Token::Uint(value) => value,
                    _ => return Err(self.syntax()),
                };
                self.advance();
                if &*word != "location" {
                    let reason = "invalid layout qualifier: '=' is not expected here";
                    return Err(self.fault(&*word, reason));
                }
                if value > i32::MAX.cast_unsigned() {
                    let reason = "out of range: location must be non-negative";
                    return Err(self.fault("location", reason));
                }
                out.location = Some(value);
            } else {
                match &*word {
                    "std140" => out.packing = Some("std140"),
                    "shared" | "packed" => {
                        let reason = "Only std140 layout is allowed in WebGL";
                        return Err(self.fault(&*word, reason));
                    }
                    "row_major" => out.is_row_major = Some(true),
                    "column_major" => out.is_row_major = Some(false),
                    "location" => {
                        let reason = "invalid layout qualifier: location requires an argument";
                        return Err(self.fault(&*word, reason));
                    }
                    _ => return Err(self.fault(&*word, "invalid layout qualifier")),
                }
            }
            if !self.take(",") {
                return self.expect(")");
            }
        }
    }

    /// Reads the type itself, with a size after it in version 3.00.
    fn type_specifier(&mut self, can_define: bool) -> Parsed<Type> {
        let word = self.peek_word().cloned().ok_or_else(|| self.syntax())?;
        let mut kind = if &*word == "struct" {
            self.advance();
            self.structure(can_define)?
        } else if let Some(kind) = basic_type(&word, self.allowed.version) {
            self.advance();
            kind
        } else {
            let found = self.scopes.iter().rev().find_map(|scope| scope.get(&word));
            let Some(Meaning::Structure(structure)) = found else {
                return Err(self.syntax());
            };
            let kind = Type::scalar(Base::Struct(structure.clone()));
            self.advance();
            kind
        };
        if self.is_modern() && self.is_at("[") {
            kind.list = Some(self.list_size()?);
        }
        Ok(kind)
    }

    /// Reads the brackets that make a list. Gives 0 if they are empty.
    pub fn list_size(&mut self) -> Parsed<u32> {
        self.expect("[")?;
        if self.take("]") {
            if self.is_modern() {
                return Ok(0);
            }
            let reason = "implicitly sized array supported in GLSL ES 3.00 and above only";
            return Err(self.fault("[]", reason));
        }
        let size = self.expression()?;
        self.expect("]")?;
        let value = match &size.form {
            Form::Constant(value) if size.kind.is_scalar() && size.kind.is_whole() => value[0],
            _ => return Err(self.fault("", "array size must be a constant integer expression")),
        };
        if size.kind.base == Base::Int && value.cast_signed() < 0 {
            return Err(self.fault("", "array size must be non-negative"));
        }
        if value == 0 {
            return Err(self.fault("", "array size must be greater than zero"));
        }
        if value > limits::VARIABLE_WORDS {
            return Err(self.fault("", "array size too large"));
        }
        if self.is_at("[") {
            let reason = "arrays of arrays supported in GLSL ES 3.10 and above only";
            return Err(self.fault("[]", reason));
        }
        Ok(value)
    }

    /// Reads a structure after its keyword.
    fn structure(&mut self, can_define: bool) -> Parsed<Type> {
        let name = if self.is_at("{") {
            None
        } else {
            Some(self.new_name()?)
        };
        if !can_define {
            return Err(self.fault("struct", "Embedded struct definitions are not allowed"));
        }
        self.expect("{")?;
        let members = self.members(None)?;
        let deepest = members.iter().map(|member| match &member.kind.base {
            Base::Struct(structure) => structure.depth,
            _ => 0,
        });
        let depth = 1 + deepest.max().unwrap_or(0);
        if depth > limits::STRUCTURE_DEPTH {
            let reason = format!(
                "Reference of struct type {} exceeds maximum allowed nesting level of {}",
                name.as_deref().unwrap_or_default(),
                limits::STRUCTURE_DEPTH
            );
            return Err(self.fault(name.as_deref().unwrap_or_default(), reason));
        }
        let structure = Arc::new(Structure {
            name: name.as_deref().unwrap_or_default().to_owned(),
            members,
            depth,
        });
        if let Some(name) = name {
            let scope = self.scopes.last_mut().expect("there are scopes");
            if scope
                .insert(name.clone(), Meaning::Structure(structure.clone()))
                .is_some()
            {
                return Err(self.fault(&*name, "redefinition of a struct"));
            }
        }
        Ok(Type::scalar(Base::Struct(structure)))
    }

    /// Reads the members of a structure, or of a block with its layout.
    fn members(&mut self, block: Option<Layout>) -> Parsed<Vec<Member>> {
        let mut members: Vec<Member> = Vec::new();
        while !self.take("}") {
            let qualifiers = self.qualifiers(false)?;
            let is_storage_fine = match qualifiers.storage {
                None => true,
                Some(storage) => block.is_some() && storage == "uniform",
            };
            let is_plain = is_storage_fine
                && !qualifiers.is_invariant
                && !qualifiers.is_centroid
                && qualifiers.interpolation.is_none();
            if !is_plain {
                let word = qualifiers.storage.unwrap_or("invariant");
                let reason = if block.is_some() {
                    "invalid qualifier on interface block member"
                } else {
                    "invalid qualifier on struct member"
                };
                return Err(self.fault(word, reason));
            }
            let layout = qualifiers.layout;
            if block.is_none() && !layout.is_empty() {
                return Err(self.fault("layout", "invalid qualifier on struct member"));
            }
            if layout.packing.is_some() || layout.location.is_some() {
                let reason = "invalid layout qualifier: cannot be used here";
                return Err(self.fault("layout", reason));
            }
            let kind = self.type_specifier(false)?;
            if kind.base == Base::Void {
                return Err(self.fault("void", "illegal use of type 'void'"));
            }
            if block.is_some() && kind.has_sampler() {
                let reason = "Opaque types are not allowed in interface blocks";
                return Err(self.fault(kind.to_string(), reason));
            }
            let precision = self.precision_of(&kind, qualifiers.precision)?;
            loop {
                let name = self.new_name()?;
                let kind = self.with_list(kind.clone())?;
                if kind.list == Some(0) {
                    let reason = "array members of structs must specify a size";
                    return Err(self.fault(&*name, reason));
                }
                if members.iter().any(|member| member.name == *name) {
                    return Err(self.fault(&*name, "duplicate field name in structure"));
                }
                let is_row_major = layout
                    .is_row_major
                    .or(block.and_then(|block| block.is_row_major))
                    .unwrap_or(false);
                members.push(Member {
                    name: name.to_string(),
                    kind,
                    precision,
                    is_row_major,
                });
                if !self.take(",") {
                    break;
                }
            }
            self.expect(";")?;
        }
        if members.is_empty() {
            return Err(self.syntax());
        }
        let words = members
            .iter()
            .fold(0_u32, |sum, member| sum.saturating_add(member.kind.words()));
        if words > limits::VARIABLE_WORDS {
            return Err(self.fault(
                "",
                "Size of declared variable exceeds implementation-defined limit",
            ));
        }
        Ok(members)
    }

    /// Reads the size after a name, if there is one, and adds it to a type.
    fn with_list(&mut self, mut kind: Type) -> Parsed<Type> {
        if self.is_at("[") {
            if kind.list.is_some() {
                let reason = "arrays of arrays supported in GLSL ES 3.10 and above only";
                return Err(self.fault("[]", reason));
            }
            kind.list = Some(self.list_size()?);
        }
        Ok(kind)
    }

    /// Finds the precision of a new variable.
    fn precision_of(&self, kind: &Type, given: Option<Precision>) -> Parsed<Option<Precision>> {
        let mut scopes = self.defaults.iter().rev();
        let (found, name) = match &kind.base {
            Base::Bool | Base::Void | Base::Struct(_) => {
                if given.is_some() {
                    let name = kind.element().to_string();
                    return Err(self.fault(name, "illegal type for precision qualifier"));
                }
                return Ok(None);
            }
            Base::Float => (scopes.find_map(|scope| scope.float), "float"),
            Base::Int => (scopes.find_map(|scope| scope.int), "int"),
            Base::Uint => (scopes.find_map(|scope| scope.int), "uint"),
            Base::Sampler(shape, numbers) => {
                let found = scopes.find_map(|scope| {
                    scope
                        .samplers
                        .iter()
                        .find(|(other, kind, _)| other == shape && kind == numbers)
                        .map(|(.., precision)| *precision)
                });
                if given.or(found).is_none() {
                    return Err(self.fault(kind.element().to_string(), "No precision specified"));
                }
                (found, "")
            }
        };
        match given.or(found) {
            Some(precision) => Ok(Some(precision)),
            None => Err(self.fault("", format!("No precision specified for ({name})"))),
        }
    }

    /// Takes the layout blocks have if they do not say.
    fn block_defaults(&mut self, qualifiers: &Qualifiers) -> Parsed<()> {
        if qualifiers.is_invariant || qualifiers.precision.is_some() {
            return Err(self.syntax());
        }
        let layout = qualifiers.layout;
        if layout.location.is_some() {
            return Err(self.fault("location", "invalid layout qualifier"));
        }
        self.block_layout.is_row_major = layout.is_row_major.or(self.block_layout.is_row_major);
        self.block_layout.packing = layout.packing.or(self.block_layout.packing);
        Ok(())
    }

    /// Reads a block of uniforms.
    fn block(&mut self, qualifiers: &Qualifiers) -> Parsed<()> {
        if qualifiers.is_invariant || qualifiers.precision.is_some() {
            return Err(self.fault("uniform", "invalid qualifier on interface block"));
        }
        if qualifiers.layout.location.is_some() {
            return Err(self.fault("location", "invalid layout qualifier for interface block"));
        }
        let name = self.new_name()?;
        self.define(&name, Meaning::Block)?;
        self.expect("{")?;
        let layout = Layout {
            location: None,
            is_row_major: qualifiers
                .layout
                .is_row_major
                .or(self.block_layout.is_row_major),
            packing: qualifiers.layout.packing.or(self.block_layout.packing),
        };
        let content = Arc::new(Structure {
            name: name.to_string(),
            members: self.members(Some(layout))?,
            depth: 0,
        });
        let number = u32::try_from(self.tree.blocks.len()).unwrap_or(u32::MAX);
        let instance = if self.is_at(";") {
            None
        } else {
            Some(self.new_name()?)
        };
        let mut kind = Type::scalar(Base::Struct(content.clone()));
        if instance.is_some() {
            kind = self.with_list(kind)?;
            if kind.list == Some(0) {
                return Err(self.fault("[]", "implicitly sized arrays of blocks are not allowed"));
            }
        }
        self.expect(";")?;
        self.tree.blocks.push(Interface {
            name: name.to_string(),
            content: content.clone(),
            list: kind.list,
            has_instance: instance.is_some(),
        });
        if let Some(instance) = instance {
            let variable = self.add_variable(&instance, kind, Role::Block(number), None);
            return self.define(&instance, Meaning::Variable(variable));
        }
        for (at, member) in (0..).zip(&content.members) {
            let role = Role::Member(number, at);
            let variable =
                self.add_variable(&member.name, member.kind.clone(), role, member.precision);
            self.define(&Rc::from(&*member.name), Meaning::Variable(variable))?;
        }
        Ok(())
    }

    /// Reads the names after a type up to the semicolon.
    fn declarators(&mut self, qualifiers: &Qualifiers, kind: &Type) -> Parsed<Vec<Statement>> {
        let mut out = Vec::new();
        if self.take(",") {
            self.empty_declaration(qualifiers, kind)?;
        }
        loop {
            let name = self.new_name()?;
            let kind = self.with_list(kind.clone())?;
            if let Some(statement) = self.declare(qualifiers, &name, kind)? {
                out.push(statement);
            }
            if !self.take(",") {
                self.expect(";")?;
                return Ok(out);
            }
        }
    }

    /// Declares a variable and reads its first value.
    fn declare(
        &mut self,
        qualifiers: &Qualifiers,
        name: &Rc<str>,
        mut kind: Type,
    ) -> Parsed<Option<Statement>> {
        if kind.base == Base::Void {
            return Err(self.fault(&**name, "illegal use of type 'void'"));
        }
        let precision = self.precision_of(&kind, qualifiers.precision)?;
        let role = self.check_role(qualifiers, name, &kind)?;
        if kind.has_sampler() && role != Role::Uniform {
            let (token, reason) = if matches!(kind.base, Base::Struct(_)) {
                (
                    "structure",
                    "structures must be uniform (structure contains a sampler)",
                )
            } else {
                (&**name, "samplers must be uniform")
            };
            return Err(self.fault(token, reason));
        }
        let mut value = None;
        if self.take("=") {
            if !matches!(role, Role::Plain | Role::Constant) {
                let storage = qualifiers.storage.unwrap_or_default();
                return Err(self.fault(storage, " cannot initialize this type of qualifier "));
            }
            let first = self.assignment()?;
            if kind.list == Some(0) && first.kind.list.is_some() {
                kind.list = first.kind.list;
            }
            if !self.is_modern() && kind.list.is_some() {
                return Err(self.fault("=", "Invalid operation for arrays"));
            }
            if first.kind != kind {
                let reason = format!("cannot convert from '{}' to '{kind}'", first.kind);
                return Err(self.fault("=", reason));
            }
            if !self.is_modern() && kind.has_list() {
                return Err(self.fault("=", "undefined operation for structs containing arrays"));
            }
            let is_constant = matches!(first.form, Form::Constant(_));
            if role == Role::Constant && !is_constant {
                let reason = format!("assigning non-constant to 'const {kind}'");
                return Err(self.fault("=", reason));
            }
            if self.is_global() && !is_constant {
                self.check_global_value(&first)?;
            }
            value = Some(first);
        } else if role == Role::Constant {
            let reason = "variables with qualifier 'const' must be initialized";
            return Err(self.fault(&**name, reason));
        }
        if kind.list == Some(0) {
            let reason = "implicitly sized arrays need to be initialized";
            return Err(self.fault(&**name, reason));
        }
        self.check_size(name, &kind, role)?;
        let variable = self.add_variable(name, kind, role, precision);
        let entry = &mut self.tree.variables[variable];
        entry.is_flat = qualifiers.interpolation == Some("flat");
        entry.is_centroid = qualifiers.is_centroid;
        entry.is_invariant = qualifiers.is_invariant;
        entry.location = qualifiers.layout.location;
        if qualifiers.is_invariant && !self.can_be_invariant(variable) {
            return Err(self.fault("invariant", "Cannot be qualified as invariant."));
        }
        let is_output = role == Role::Varying && self.allowed.stage == Stage::Vertex;
        self.tree.variables[variable].is_invariant |= self.is_all_invariant && is_output;
        self.define(name, Meaning::Variable(variable))?;
        if role == Role::Constant {
            if let Some(Expression {
                form: Form::Constant(value),
                ..
            }) = value
            {
                self.tree.variables[variable].value = Some(value);
            }
            return Ok(None);
        }
        Ok((role == Role::Plain).then_some(Statement::Declare(variable, value)))
    }

    /// Refuses variables that are too large.
    fn check_size(&mut self, name: &str, kind: &Type, role: Role) -> Parsed<()> {
        let words = kind.words();
        if role == Role::Plain {
            self.own_words = self.own_words.saturating_add(words);
        }
        if words > limits::VARIABLE_WORDS || self.own_words > limits::OWN_WORDS {
            let reason = "Size of declared variable exceeds implementation-defined limit";
            return Err(self.fault(name, reason));
        }
        Ok(())
    }

    /// Refuses first values of global variables that depend on what shaders
    /// may not use there.
    fn check_global_value(&self, value: &Expression) -> Parsed<()> {
        let mut is_fine = !self.is_modern();
        value.walk(&mut |part| {
            is_fine &= match &part.form {
                Form::Variable(variable) => {
                    let role = self.tree.variables[*variable].role;
                    matches!(role, Role::Plain | Role::Constant | Role::Uniform)
                        || role == Role::BuiltIn(super::tree::BuiltIn::DepthRange)
                }
                Form::Assign(..) | Form::Step(..) | Form::Call(..) => false,
                Form::BuiltIn(entry, _) => !matches!(
                    library::LIBRARY[usize::from(*entry)].duty,
                    library::Duty::Texture(_) | library::Duty::TextureSize
                ),
                _ => true,
            };
        });
        if is_fine {
            return Ok(());
        }
        Err(self.fault(
            "=",
            "global variable initializers must be constant expressions",
        ))
    }

    /// Checks the qualifiers of a variable against its type and says what it
    /// is there for.
    fn check_role(&self, qualifiers: &Qualifiers, name: &str, kind: &Type) -> Parsed<Role> {
        let is_vertex = self.allowed.stage == Stage::Vertex;
        let storage = qualifiers.storage;
        let role = match storage {
            None => Role::Plain,
            Some("const") => Role::Constant,
            Some("uniform") => Role::Uniform,
            Some("attribute") => Role::Attribute,
            Some("in") if is_vertex => Role::Attribute,
            Some("out") if !is_vertex => Role::Color,
            _ => Role::Varying,
        };
        let word = storage.unwrap_or_default();
        let layout = qualifiers.layout;
        if layout.packing.is_some() || layout.is_row_major.is_some() {
            return Err(self.fault(
                "layout",
                "invalid layout qualifier: only valid for interface blocks",
            ));
        }
        if layout.location.is_some() && !matches!(role, Role::Attribute | Role::Color) {
            let reason =
                "invalid layout qualifier: location: only valid on program inputs and outputs";
            return Err(self.fault("location", reason));
        }
        if qualifiers.interpolation.is_some() && role != Role::Varying {
            let word = qualifiers.interpolation.unwrap_or_default();
            return Err(self.fault(word, "interpolation qualifier requires a fragment 'in' or vertex 'out' storage qualifier"));
        }
        if qualifiers.is_centroid && role != Role::Varying {
            let reason = "invalid use of centroid";
            return Err(self.fault("centroid", reason));
        }
        if qualifiers.is_invariant && !matches!(role, Role::Varying | Role::Color) {
            return Err(self.fault("invariant", "Cannot be qualified as invariant."));
        }
        let is_structure = matches!(kind.base, Base::Struct(_));
        match role {
            Role::Attribute => {
                if is_structure {
                    return Err(self.fault(word, "cannot be used with a structure"));
                }
                if kind.list.is_some() {
                    return Err(self.fault(word, "cannot declare arrays of this qualifier"));
                }
                if kind.base == Base::Bool || kind.base != Base::Float && !self.is_modern() {
                    return Err(self.fault(word, "cannot be bool or int"));
                }
                if layout
                    .location
                    .is_some_and(|location| location >= limits::ATTRIBUTES)
                {
                    let reason = "attribute location must be < MAX_VERTEX_ATTRIBS";
                    return Err(self.fault(name, reason));
                }
            }
            Role::Color => {
                let is_fine =
                    matches!(kind.base, Base::Float | Base::Int | Base::Uint) && kind.columns == 1;
                if !is_fine {
                    return Err(self.fault(word, "cannot be used with this type of output"));
                }
            }
            Role::Varying => self.check_varying(qualifiers, word, kind)?,
            _ => {}
        }
        Ok(role)
    }

    /// Checks the type of something that goes from vertices to pixels.
    fn check_varying(&self, qualifiers: &Qualifiers, word: &str, kind: &Type) -> Parsed<()> {
        if !self.is_modern() {
            if matches!(kind.base, Base::Struct(_)) {
                return Err(self.fault(word, "cannot be used with a structure"));
            }
            if kind.base != Base::Float {
                return Err(self.fault(word, "cannot be bool or int"));
            }
            return Ok(());
        }
        if kind.contains(&|kind| kind.base == Base::Bool) {
            return Err(self.fault(word, "cannot be bool"));
        }
        if let Base::Struct(structure) = &kind.base {
            if kind.list.is_some() {
                return Err(self.fault(word, "cannot declare arrays of structs of this qualifier"));
            }
            for member in &structure.members {
                if member.kind.list.is_some() {
                    return Err(
                        self.fault(word, "cannot be used with a structure containing an array")
                    );
                }
                if matches!(member.kind.base, Base::Struct(_)) {
                    return Err(self.fault(
                        word,
                        "cannot be used with a structure containing a structure",
                    ));
                }
            }
        }
        if kind.contains(&Type::is_whole) && qualifiers.interpolation != Some("flat") {
            return Err(self.fault(word, "must use 'flat' interpolation here"));
        }
        Ok(())
    }

    /// Reads a function, or only what it looks like. `start` is its first
    /// token.
    fn function(&mut self, start: usize, qualifiers: &Qualifiers, kind: Type) -> Parsed<()> {
        let is_plain = Qualifiers {
            precision: None,
            is_any: false,
            ..qualifiers.clone()
        };
        if qualifiers.is_any
            && (is_plain.storage.is_some()
                || is_plain.is_invariant
                || is_plain.interpolation.is_some()
                || is_plain.is_centroid
                || !is_plain.layout.is_empty())
        {
            let word = is_plain.storage.unwrap_or("invariant");
            return Err(self.fault(word, "no qualifiers allowed for function return"));
        }
        self.check_result(start, &kind)?;
        if kind.base != Base::Void {
            self.precision_of(&kind, qualifiers.precision)?;
        } else if qualifiers.precision.is_some() {
            return Err(self.fault("void", "illegal type for precision qualifier"));
        }
        let name = self.name()?;
        if name.starts_with("gl_") {
            return Err(self.fault(&*name, "reserved built-in name"));
        }
        self.check_name(&name)?;
        self.expect("(")?;
        let parameters = self.parameters()?;
        let signature: Vec<(Type, Role)> = parameters
            .iter()
            .map(|(_, kind, role, _)| (kind.clone(), *role))
            .collect();
        if &*name == "main" {
            if !parameters.is_empty() {
                return Err(self.fault("main", "function cannot take any parameter(s)"));
            }
            if kind != Type::VOID {
                return Err(self.fault(kind.to_string(), "main function cannot return a value"));
            }
        }
        self.check_library(&name, &signature)?;
        let number = self.find_or_add_function(&name, &kind, signature)?;
        if self.take(";") {
            return Ok(());
        }
        self.expect("{")?;
        if self.tree.functions[number].body.is_some() {
            return Err(self.fault(&*name, "function already has a body"));
        }
        self.push_scope();
        let mut variables = Vec::new();
        for (name, kind, role, precision) in parameters {
            let variable =
                self.add_variable(name.as_deref().unwrap_or_default(), kind, role, precision);
            if let Some(name) = name {
                self.define(&name, Meaning::Variable(variable))?;
            }
            variables.push(variable);
        }
        self.tree.functions[number].parameters = variables;
        self.function = Some(number);
        self.has_result = false;
        let mut body = Vec::new();
        while !self.take("}") {
            self.statement(&mut body, false)?;
        }
        self.function = None;
        self.pop_scope();
        if kind != Type::VOID && !self.has_result {
            return Err(self.fault(&*name, "function does not return a value"));
        }
        self.tree.functions[number].body = Some(body);
        Ok(())
    }

    /// Checks the type of a function's result.
    fn check_result(&self, start: usize, kind: &Type) -> Parsed<()> {
        let is_defined_here = self.lexemes[start..self.at]
            .iter()
            .any(|lexeme| matches!(&lexeme.token, Token::Name(name) if &**name == "struct"));
        if is_defined_here {
            let reason = "Function return type cannot be a structure definition";
            return Err(self.fault("struct", reason));
        }
        if kind.has_sampler() {
            let reason = "samplers can't be function return values";
            return Err(self.fault(kind.to_string(), reason));
        }
        if kind.list == Some(0) {
            return Err(self.fault("[]", "implicitly sized array as function return value"));
        }
        if !self.is_modern() && kind.has_list() {
            let reason = "structures containing arrays can't be function return values";
            return Err(self.fault(kind.to_string(), reason));
        }
        Ok(())
    }

    /// Refuses functions that the language already has.
    fn check_library(&self, name: &str, signature: &[(Type, Role)]) -> Parsed<()> {
        let kinds: Vec<&Type> = signature.iter().map(|(kind, _)| kind).collect();
        let mut known = library::LIBRARY
            .iter()
            .filter(|entry| entry.name == name && entry.is_known(&self.allowed));
        let is_taken = if self.is_modern() {
            known.next().is_some()
        } else {
            known.any(|entry| entry.accept(&kinds).is_some())
        };
        if is_taken {
            let reason = "Name of a built-in function cannot be redeclared as function";
            return Err(self.fault(name, reason));
        }
        Ok(())
    }

    /// Finds a function that was declared before and compares it, or adds it.
    fn find_or_add_function(
        &mut self,
        name: &Rc<str>,
        kind: &Type,
        signature: Vec<(Type, Role)>,
    ) -> Parsed<usize> {
        let mut functions = match self.scopes[1].get(name) {
            None => Vec::new(),
            Some(Meaning::Functions(functions)) => functions.clone(),
            Some(_) => return Err(self.fault(&**name, "redefinition")),
        };
        for number in &functions {
            let known = &self.tree.functions[*number];
            let is_same = known.signature.len() == signature.len()
                && known
                    .signature
                    .iter()
                    .zip(&signature)
                    .all(|((old, _), (new, _))| old == new);
            if !is_same {
                continue;
            }
            if known.result != *kind {
                let reason = "function must have the same return type in all of its declarations";
                return Err(self.fault(kind.to_string(), reason));
            }
            if known
                .signature
                .iter()
                .zip(&signature)
                .any(|((_, old), (_, new))| old != new)
            {
                let reason =
                    "function must have the same parameter qualifiers in all of its declarations";
                return Err(self.fault("in", reason));
            }
            if self.is_at(";") && !self.is_modern() {
                let reason = "duplicate function prototype declarations are not allowed";
                return Err(self.fault("function", reason));
            }
            return Ok(*number);
        }
        let number = self.tree.functions.len();
        functions.push(number);
        self.scopes[1].insert(name.clone(), Meaning::Functions(functions));
        self.tree.functions.push(Function {
            name: name.to_string(),
            result: kind.clone(),
            parameters: Vec::new(),
            signature,
            body: None,
        });
        Ok(number)
    }

    /// Reads the parameters of a function up to the closing bracket.
    #[expect(clippy::type_complexity, reason = "the parts go to different places")]
    fn parameters(&mut self) -> Parsed<Vec<(Option<Rc<str>>, Type, Role, Option<Precision>)>> {
        let mut out = Vec::new();
        if self.take(")") {
            return Ok(out);
        }
        if matches!(self.peek(), Token::Name(name) if &**name == "void")
            && matches!(self.peek_at(1), Token::Symbol(")"))
        {
            self.advance();
            self.advance();
            return Ok(out);
        }
        loop {
            let qualifiers = self.qualifiers(true)?;
            if matches!(self.peek(), Token::Name(name) if &**name == "struct") {
                self.advance();
                let name = self
                    .peek_word()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let reason = "Function parameter type cannot be a structure definition";
                return Err(self.fault(name, reason));
            }
            let kind = self.type_specifier(false)?;
            if kind.base == Base::Void {
                return Err(self.fault("void", "illegal use of type 'void'"));
            }
            let name = if matches!(self.peek(), Token::Symbol("," | ")" | "[")) {
                None
            } else {
                Some(self.new_name()?)
            };
            let kind = self.with_list(kind)?;
            if kind.list == Some(0) {
                let reason = "function parameter array must specify a size";
                return Err(self.fault("[]", reason));
            }
            let role = match qualifiers.storage {
                Some("out") => Role::Returned,
                Some("inout") => Role::Shared,
                _ if qualifiers.is_constant => Role::Constant,
                _ => Role::Given,
            };
            if kind.has_sampler() && matches!(role, Role::Returned | Role::Shared) {
                let reason = "opaque types cannot be output parameters";
                return Err(self.fault(kind.to_string(), reason));
            }
            let precision = self.precision_of(&kind, qualifiers.precision)?;
            self.check_size("", &kind, Role::Plain)?;
            out.push((name, kind, role, precision));
            if !self.take(",") {
                self.expect(")")?;
                return Ok(out);
            }
        }
    }

    /// Reads the statements of a block up to the closing brace.
    fn block_statements(&mut self) -> Parsed<Vec<Statement>> {
        let mut out = Vec::new();
        while !self.take("}") {
            self.statement(&mut out, false)?;
        }
        Ok(out)
    }

    /// Reads a statement that has a scope of its own.
    fn scoped(&mut self) -> Parsed<Statement> {
        self.push_scope();
        let mut out = Vec::new();
        if self.take("{") {
            self.enter()?;
            out = self.block_statements()?;
            self.leave();
        } else {
            self.statement(&mut out, false)?;
        }
        self.pop_scope();
        Ok(Statement::Block(out))
    }

    /// Reads a statement and adds it. `in_switch` says whether it stands
    /// directly in a switch.
    fn statement(&mut self, out: &mut Vec<Statement>, in_switch: bool) -> Parsed<()> {
        self.enter()?;
        self.statement_inside(out, in_switch)?;
        self.leave();
        Ok(())
    }

    /// Reads a statement after its depth was counted.
    fn statement_inside(&mut self, out: &mut Vec<Statement>, in_switch: bool) -> Parsed<()> {
        if self.take(";") {
            out.push(Statement::Block(Vec::new()));
            return Ok(());
        }
        if self.is_at("{") {
            out.push(self.scoped()?);
            return Ok(());
        }
        let word = self.peek_word().cloned();
        let statement = match word.as_deref().unwrap_or_default() {
            "if" => self.if_statement()?,
            "for" => self.for_statement()?,
            "while" => self.while_statement()?,
            "do" => self.do_statement()?,
            "switch" if self.is_modern() => self.switch_statement()?,
            "case" | "default" if self.is_modern() => self.case_statement(in_switch)?,
            "break" => {
                self.advance();
                if self.within.loops + self.within.switches == 0 {
                    let reason = "break statement only allowed in loops and switch statements";
                    return Err(self.fault("", reason));
                }
                self.expect(";")?;
                Statement::Break
            }
            "continue" => {
                self.advance();
                if self.within.loops == 0 {
                    return Err(self.fault("", "continue statement only allowed in loops"));
                }
                self.expect(";")?;
                Statement::Continue
            }
            "discard" => {
                self.advance();
                if self.allowed.stage == Stage::Vertex {
                    let reason = "discard supported in fragment shaders only";
                    return Err(self.fault("discard", reason));
                }
                self.expect(";")?;
                Statement::Discard
            }
            "return" => self.return_statement()?,
            _ if self.is_declaration() => return self.local_declaration(out),
            _ => {
                let expression = self.expression()?;
                let is_block =
                    |block: &Interface| expression.kind.base == Base::Struct(block.content.clone());
                if self.tree.blocks.iter().any(is_block) {
                    let reason = "expression statement is not allowed for interface blocks";
                    return Err(self.fault("", reason));
                }
                self.expect(";")?;
                Statement::Expression(expression)
            }
        };
        out.push(statement);
        Ok(())
    }

    /// Says whether a declaration is next and not an expression.
    fn is_declaration(&mut self) -> bool {
        let Token::Name(word) = self.peek() else {
            return false;
        };
        let word = word.clone();
        match &*word {
            "true" | "false" => return false,
            "struct" | "precision" => return true,
            _ => {}
        }
        if basic_type(&word, self.allowed.version).is_none() {
            if self.is_keyword(&word) {
                return true;
            }
            let found = self.scopes.iter().rev().find_map(|scope| scope.get(&word));
            if !matches!(found, Some(Meaning::Structure(_))) {
                return false;
            }
        }
        !self.is_constructor()
    }

    /// Says whether brackets follow the type that is next.
    pub fn is_constructor(&self) -> bool {
        let mut after = 1;
        if matches!(self.peek_at(after), Token::Symbol("[")) {
            let mut open = 0;
            loop {
                match self.peek_at(after) {
                    Token::Symbol("[") => open += 1,
                    Token::Symbol("]") => open -= 1,
                    Token::End | Token::Symbol(";") => return false,
                    _ => {}
                }
                after += 1;
                if open == 0 {
                    break;
                }
            }
        }
        matches!(self.peek_at(after), Token::Symbol("("))
    }

    /// Reads the type of a constructor, whose brackets follow.
    pub fn constructor_type(&mut self) -> Parsed<Type> {
        self.type_specifier(false)
    }

    /// Says whether a name is the name of a type.
    pub fn is_type(&self, name: &str) -> bool {
        basic_type(name, self.allowed.version).is_some()
            || matches!(
                self.scopes.iter().rev().find_map(|scope| scope.get(name)),
                Some(Meaning::Structure(_))
            )
    }

    /// Reads a declaration in a function.
    fn local_declaration(&mut self, out: &mut Vec<Statement>) -> Parsed<()> {
        if self.take_word("precision") {
            return self.precision_statement();
        }
        let qualifiers = self.qualifiers(false)?;
        if qualifiers.is_invariant {
            return Err(self.fault("invariant", "only allowed at global scope"));
        }
        if !qualifiers.layout.is_empty() {
            return Err(self.fault("layout", "only allowed at interface block or global scope"));
        }
        let kind = self.type_specifier(true)?;
        if self.take(";") {
            out.push(Statement::Block(Vec::new()));
            return self.empty_declaration(&qualifiers, &kind);
        }
        if matches!(self.peek_at(1), Token::Symbol("(")) {
            let reason = "local function prototype declarations are not allowed";
            return Err(self.fault("function", reason));
        }
        out.extend(self.declarators(&qualifiers, &kind)?);
        Ok(())
    }

    /// Reads an expression that is true or false.
    fn boolean(&mut self) -> Parsed<Expression> {
        let expression = self.expression()?;
        if expression.kind != Type::BOOL {
            return Err(self.fault("", "boolean expression expected"));
        }
        Ok(expression)
    }

    /// Reads `if`.
    fn if_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        self.expect("(")?;
        let condition = self.boolean()?;
        self.expect(")")?;
        let then = self.scoped()?;
        let other = if self.take_word("else") {
            Some(Box::new(self.scoped()?))
        } else {
            None
        };
        Ok(Statement::If(condition, Box::new(then), other))
    }

    /// Reads the condition of a loop, which may declare a variable.
    fn condition(&mut self) -> Parsed<(Option<usize>, Expression)> {
        if !self.is_declaration() {
            return Ok((None, self.boolean()?));
        }
        let qualifiers = self.qualifiers(false)?;
        let kind = self.type_specifier(false)?;
        let name = self.new_name()?;
        if !self.is_at("=") {
            return Err(self.syntax());
        }
        if kind != Type::BOOL {
            return Err(self.fault("", "boolean expression expected"));
        }
        match self.declare(&qualifiers, &name, kind)? {
            Some(Statement::Declare(variable, Some(value))) => Ok((Some(variable), value)),
            _ => Err(self.syntax()),
        }
    }

    /// Reads the body of a loop.
    fn loop_body(&mut self) -> Parsed<Statement> {
        self.within.loops += 1;
        let body = if self.take("{") {
            self.enter()?;
            let body = Statement::Block(self.block_statements()?);
            self.leave();
            body
        } else {
            self.scoped()?
        };
        self.within.loops -= 1;
        Ok(body)
    }

    /// Reads `for`.
    fn for_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        self.expect("(")?;
        self.push_scope();
        let mut start = Vec::new();
        if !self.take(";") {
            if self.is_declaration() {
                self.local_declaration(&mut start)?;
            } else {
                start.push(Statement::Expression(self.expression()?));
                self.expect(";")?;
            }
        }
        let (declared, condition) = if self.is_at(";") {
            (None, None)
        } else {
            let (declared, condition) = self.condition()?;
            (declared, Some(condition))
        };
        self.expect(";")?;
        let step = if self.is_at(")") {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect(")")?;
        let mut counter = None;
        if !self.is_modern() {
            let variable = self.check_loop(&start, condition.as_ref(), step.as_ref())?;
            self.tree.variables[variable].is_counter = true;
            counter = Some(variable);
        }
        let body = self.loop_body()?;
        if let Some(variable) = counter {
            self.tree.variables[variable].is_counter = false;
        }
        self.pop_scope();
        Ok(Statement::Loop(Box::new(Loop {
            start,
            declared,
            condition,
            step,
            body,
            is_late: false,
        })))
    }

    /// Refuses loops WebGL 1 does not allow and returns the counter of others.
    fn check_loop(
        &self,
        start: &[Statement],
        condition: Option<&Expression>,
        step: Option<&Expression>,
    ) -> Parsed<usize> {
        let [Statement::Declare(counter, Some(first))] = start else {
            return Err(self.fault("for", "Missing init declaration"));
        };
        let kind = &self.tree.variables[*counter].kind;
        if !kind.is_scalar() || !matches!(kind.base, Base::Int | Base::Float) {
            return Err(self.fault("for", "Invalid type for loop index"));
        }
        let name = &*self.tree.variables[*counter].name;
        let is_constant = |expression: &Expression| matches!(expression.form, Form::Constant(_));
        let is_counter = |expression: &Expression| matches!(expression.form, Form::Variable(other) if other == *counter);
        if !is_constant(first) {
            let reason = "Loop index cannot be initialized with non-constant expression";
            return Err(self.fault(name, reason));
        }
        let Some(condition) = condition else {
            return Err(self.fault("for", "Missing condition"));
        };
        let Form::Binary(
            Binary::Less
            | Binary::LessEqual
            | Binary::Greater
            | Binary::GreaterEqual
            | Binary::Equal
            | Binary::Unequal,
            left,
            right,
        ) = &condition.form
        else {
            return Err(self.fault("for", "Invalid condition"));
        };
        if !is_counter(left) {
            return Err(self.fault("for", "Expected loop index"));
        }
        if !is_constant(right) {
            let reason = "Loop index cannot be compared with non-constant expression";
            return Err(self.fault(name, reason));
        }
        let Some(step) = step else {
            return Err(self.fault("for", "Missing expression"));
        };
        match &step.form {
            Form::Step(target, ..) if is_counter(target) => Ok(*counter),
            Form::Assign(Some(Binary::Add | Binary::Subtract), target, by)
                if is_counter(target) =>
            {
                if is_constant(by) {
                    return Ok(*counter);
                }
                let reason = "Loop index cannot be modified by non-constant expression";
                Err(self.fault(name, reason))
            }
            Form::Step(..) | Form::Assign(..) => Err(self.fault("for", "Expected loop index")),
            _ => Err(self.fault("for", "Invalid expression")),
        }
    }

    /// Reads `while`.
    fn while_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        self.expect("(")?;
        self.push_scope();
        let (declared, condition) = self.condition()?;
        self.expect(")")?;
        if !self.is_modern() {
            return Err(self.fault("while", "This type of loop is not allowed"));
        }
        let body = self.loop_body()?;
        self.pop_scope();
        Ok(Statement::Loop(Box::new(Loop {
            start: Vec::new(),
            declared,
            condition: Some(condition),
            step: None,
            body,
            is_late: false,
        })))
    }

    /// Reads `do`.
    fn do_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        if !self.is_modern() {
            return Err(self.fault("do", "This type of loop is not allowed"));
        }
        let body = self.loop_body()?;
        if !self.take_word("while") {
            return Err(self.syntax());
        }
        self.expect("(")?;
        let condition = self.boolean()?;
        self.expect(")")?;
        self.expect(";")?;
        Ok(Statement::Loop(Box::new(Loop {
            start: Vec::new(),
            declared: None,
            condition: Some(condition),
            step: None,
            body,
            is_late: true,
        })))
    }

    /// Reads `switch`.
    fn switch_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        self.expect("(")?;
        let value = self.expression()?;
        self.expect(")")?;
        if !value.kind.is_scalar() || !value.kind.is_whole() {
            let reason = "init-expression in a switch statement must be a scalar integer";
            return Err(self.fault("switch", reason));
        }
        self.expect("{")?;
        self.push_scope();
        let outer = self.within.clone();
        self.within.switches += 1;
        self.within.switched = value.kind.base.clone();
        let mut body = Vec::new();
        while !self.take("}") {
            let first = body.len();
            self.statement(&mut body, true)?;
            if first == 0 && !matches!(body.first(), Some(Statement::Case(_)) | None) {
                let reason = "statement before the first label";
                return Err(self.fault("switch", reason));
            }
        }
        self.within = outer;
        self.pop_scope();
        if matches!(body.last(), Some(Statement::Case(_))) {
            let reason =
                "last label at the end of switch statement must be followed by a statement";
            return Err(self.fault("switch", reason));
        }
        let mut labels = Vec::new();
        for statement in &body {
            if let Statement::Case(label) = statement {
                if labels.contains(label) {
                    return Err(self.fault("case", "duplicate label"));
                }
                labels.push(*label);
            }
        }
        Ok(Statement::Switch(value, body))
    }

    /// Reads `case` or `default` with the colon.
    fn case_statement(&mut self, in_switch: bool) -> Parsed<Statement> {
        let is_default = self.take_word("default");
        if !is_default {
            self.advance();
        }
        if !in_switch {
            let reason = "case and default labels need to be inside switch statements";
            return Err(self.fault(if is_default { "default" } else { "case" }, reason));
        }
        if is_default {
            self.expect(":")?;
            return Ok(Statement::Case(None));
        }
        let label = self.expression()?;
        self.expect(":")?;
        if !label.kind.is_scalar() || !label.kind.is_whole() {
            return Err(self.fault("case", "case label must be a scalar integer"));
        }
        let Form::Constant(value) = &label.form else {
            return Err(self.fault("case", "case label must be constant"));
        };
        if label.kind.base != self.within.switched {
            let reason = "case label type does not match switch init-expression type";
            return Err(self.fault("case", reason));
        }
        Ok(Statement::Case(Some(value[0])))
    }

    /// Reads `return`.
    fn return_statement(&mut self) -> Parsed<Statement> {
        self.advance();
        let number = self.function.expect("statements are in functions");
        let wanted = self.tree.functions[number].result.clone();
        if self.take(";") {
            if wanted != Type::VOID {
                return Err(self.fault("return", "non-void function must return a value"));
            }
            return Ok(Statement::Return(None));
        }
        let value = self.expression()?;
        self.expect(";")?;
        if wanted == Type::VOID {
            return Err(self.fault("return", "void function cannot return a value"));
        }
        if value.kind != wanted {
            return Err(self.fault("return", "function return is not matching type:"));
        }
        self.has_result = true;
        Ok(Statement::Return(Some(value)))
    }
}
