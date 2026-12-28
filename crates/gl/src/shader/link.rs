//! Joins a vertex and a fragment shader: compares what they share, gives
//! everything its place and lists what programs outside ask for.

use super::emit::{self, Emitted};
use super::layout::Layout;
use super::lower::{self, Wiring};
use super::run::Code;
use super::tree::{
    Base, BuiltIn, Interface, Member, Precision, Role, Statement, Tree, Type, Variable,
};
use super::{
    Attribute, Blend, Block, Captured, Kind, Output, Program, Shader, Stage, Uniform, limits,
};

/// The two stages with what errors call them.
const STAGES: [(Stage, &str); 2] = [(Stage::Vertex, "VERTEX"), (Stage::Fragment, "FRAGMENT")];

/// A stage of a program that is ready to run.
#[derive(Clone, Debug, Default)]
pub(super) struct Half {
    /// Its steps.
    pub code: Code,
    /// The registers of what goes to the other stage or is captured.
    pub varyings: Vec<u16>,
    /// The registers of `gl_Position`, if it is written.
    pub position: Option<[u16; 4]>,
    /// The register of `gl_PointSize` or `gl_FragDepth`, if it is written.
    pub extra: Option<u16>,
    /// Draw buffers, components and registers of colors.
    pub colors: Vec<(usize, usize, u16)>,
}

/// A shader with the variables it uses.
struct Side<'a> {
    /// The shader.
    tree: &'a Tree,
    /// Whether variables are used.
    is_used: Vec<bool>,
}

impl<'a> Side<'a> {
    /// Finds the variables a shader uses.
    fn new(shader: &'a Shader) -> Self {
        Self {
            tree: &shader.tree,
            is_used: shader.tree.used(),
        }
    }

    /// Goes through the variables of a role with their numbers.
    fn with_role(&self, role: Role) -> impl Iterator<Item = (usize, &'a Variable)> + '_ {
        let variables = self.tree.variables.iter().enumerate();
        variables.filter(move |(_, variable)| variable.role == role)
    }

    /// Goes through the variables of a role that are used.
    fn used(&self, role: Role) -> impl Iterator<Item = (usize, &'a Variable)> + '_ {
        self.with_role(role)
            .filter(|(number, _)| self.is_used[*number])
    }

    /// Finds a used built-in variable.
    fn built_in(&self, wanted: BuiltIn) -> Option<usize> {
        self.used(Role::BuiltIn(wanted))
            .next()
            .map(|(number, _)| number)
    }

    /// Says whether a block is used.
    fn uses_block(&self, block: usize) -> bool {
        self.tree
            .variables
            .iter()
            .zip(&self.is_used)
            .any(|(variable, is_used)| {
                *is_used
                    && match variable.role {
                        Role::Block(other) | Role::Member(other, _) => other as usize == block,
                        _ => false,
                    }
            })
    }

    /// Says whether the shader has a statement that gives pixels up.
    fn discards(&self) -> bool {
        self.tree.functions.iter().any(|function| {
            function
                .body
                .iter()
                .flatten()
                .any(|statement| statement.any(&|part| matches!(part, Statement::Discard)))
        })
    }
}

/// How two types that should be the same differ.
enum Difference {
    /// The types of a member, or of the whole.
    Types(Option<String>),
    /// The precisions of a member, or of the whole.
    Precisions(Option<String>),
    /// How many members there are.
    Counts,
    /// The names of members.
    Fields,
    /// The names of structures.
    Structures,
    /// The layout of matrices in a member.
    Matrices(String),
}

impl Difference {
    /// Says what differs for something of a name.
    fn describe(&self, what: &str, name: &str) -> String {
        let (subject, member) = match self {
            Self::Types(member) => ("Types", member.as_ref()),
            Self::Precisions(member) => ("Precisions", member.as_ref()),
            Self::Counts => ("Field numbers", None),
            Self::Fields => ("Field names", None),
            Self::Structures => ("Structure names", None),
            Self::Matrices(member) => ("Matrix Packings", Some(member)),
        };
        let member = member
            .map(|member| format!(" member '{name}.{member}'"))
            .unwrap_or_default();
        format!(
            "{subject} of {what} '{name}'{member} differ between VERTEX and FRAGMENT shaders.\n"
        )
    }
}

/// Finds a difference between two types of the two shaders.
fn compare(a: &Type, b: &Type) -> Option<Difference> {
    let is_same_size = a.columns == b.columns && a.rows == b.rows && a.list == b.list;
    match (&a.base, &b.base) {
        (Base::Struct(a), Base::Struct(b)) if is_same_size => {
            if a.name != b.name {
                return Some(Difference::Structures);
            }
            compare_members(&a.members, &b.members, false)
        }
        (a, b) if is_same_size && a == b => None,
        _ => Some(Difference::Types(None)),
    }
}

/// Finds a difference between the members of structures or blocks.
fn compare_members(a: &[Member], b: &[Member], is_block: bool) -> Option<Difference> {
    if a.len() != b.len() {
        return Some(Difference::Counts);
    }
    for (a, b) in a.iter().zip(b) {
        if a.name != b.name {
            return Some(Difference::Fields);
        }
        let join = |inner: Option<String>| match inner {
            Some(inner) => format!("{}.{inner}", a.name),
            None => a.name.clone(),
        };
        match compare(&a.kind, &b.kind) {
            Some(Difference::Types(inner)) => return Some(Difference::Types(Some(join(inner)))),
            Some(Difference::Precisions(inner)) => {
                return Some(Difference::Precisions(Some(join(inner))));
            }
            Some(other) => return Some(other),
            None => {}
        }
        if a.precision != b.precision {
            return Some(Difference::Precisions(Some(a.name.clone())));
        }
        if is_block && a.is_row_major != b.is_row_major {
            return Some(Difference::Matrices(a.name.clone()));
        }
    }
    None
}

/// Links two shaders.
///
/// # Errors
/// The information log.
pub(super) fn link(
    vertex: &Shader,
    fragment: &Shader,
    places: &[(String, u32)],
    captured: &[String],
) -> Result<Program, String> {
    if vertex.version != fragment.version {
        return Err("Fragment shader version does not match other shader versions.\n".to_owned());
    }
    let sides = [Side::new(vertex), Side::new(fragment)];
    let is_modern = vertex.version == 300;
    let (attributes, attribute_words) = link_attributes(&sides[0], places, is_modern)?;
    check_uniforms(&sides)?;
    let blocks = link_blocks(&sides)?;
    let varyings = link_varyings(&sides, is_modern)?;
    let captures = link_captures(&sides[0], captured)?;
    let uniforms = link_uniforms(&sides, &blocks)?;
    let mut wirings = [Wiring::default(), Wiring::default()];
    for (wiring, (uniforms, blocks)) in wirings
        .iter_mut()
        .zip(uniforms.places.into_iter().zip(blocks.places))
    {
        wiring.uniforms = uniforms;
        wiring.blocks = blocks;
    }
    wirings[0].inputs = attribute_words;
    wirings[1].inputs.clone_from(&varyings.inputs);
    let vertex_half = make_vertex(&sides[0], &mut wirings[0], &varyings, &captures)?;
    let (fragment_half, outputs) = make_fragment(&sides[1], &mut wirings[1])?;
    let mut place = u32::try_from(varyings.blends.len()).unwrap_or(u32::MAX);
    let captured = captures
        .into_iter()
        .map(|capture| {
            let first = place;
            let words = capture.kind.words();
            place += words;
            Captured {
                name: capture.name,
                kind: capture.kind.outside(),
                count: 1,
                first,
            }
        })
        .collect();
    Ok(Program {
        attributes,
        uniforms: uniforms.list,
        blocks: blocks.list,
        words: uniforms.words,
        units: uniforms.units,
        varyings: varyings.blends,
        captured,
        outputs,
        is_spread: sides[1].built_in(BuiltIn::FragColor).is_some(),
        uses_depth: fragment_half.extra.is_some(),
        uses_discard: sides[1].discards(),
        uses_corner: sides[1].built_in(BuiltIn::FragCoord).is_some(),
        uses_point: sides[1].built_in(BuiltIn::PointCoord).is_some(),
        uses_size: vertex_half.extra.is_some(),
        halves: [vertex_half, fragment_half],
    })
}

/// Gives attributes their places. Returns them for programs outside and with
/// the first input word of each.
#[expect(clippy::type_complexity, reason = "both parts go to different places")]
fn link_attributes(
    side: &Side,
    asked: &[(String, u32)],
    is_modern: bool,
) -> Result<(Vec<Attribute>, Vec<(usize, u32)>), String> {
    let all: Vec<(usize, &Variable)> = if is_modern {
        side.with_role(Role::Attribute).collect()
    } else {
        side.used(Role::Attribute).collect()
    };
    let mut owners: Vec<Option<&str>> = vec![None; limits::ATTRIBUTES as usize];
    let mut found: Vec<Option<u32>> = vec![None; all.len()];
    for ((_, variable), found) in all.iter().zip(&mut found) {
        let bound = asked.iter().rev().find(|(name, _)| *name == variable.name);
        let Some(location) = variable.location.or(bound.map(|(_, location)| *location)) else {
            continue;
        };
        let end = location.saturating_add(u32::from(variable.kind.columns));
        if end > limits::ATTRIBUTES {
            return Err(format!(
                "Attribute ({}) at location {location} is too big to fit\n",
                variable.name
            ));
        }
        for place in location..end {
            let owner = &mut owners[place as usize];
            if let Some(owner) = owner {
                return Err(format!(
                    "Attribute '{}' aliases attribute '{owner}' at location {place}\n",
                    variable.name
                ));
            }
            *owner = Some(&variable.name);
        }
        *found = Some(location);
    }
    for ((_, variable), found) in all.iter().zip(&mut found) {
        if found.is_some() {
            continue;
        }
        let count = usize::from(variable.kind.columns);
        let Some(first) = owners
            .windows(count)
            .position(|run| run.iter().all(Option::is_none))
        else {
            return Err(format!("Too many attributes ({})\n", variable.name));
        };
        owners[first..first + count].fill(Some(&variable.name));
        *found = u32::try_from(first).ok();
    }
    let mut list = Vec::new();
    let mut words = Vec::new();
    for ((number, variable), location) in all.iter().zip(found) {
        let location = location.unwrap_or(0);
        if side.is_used[*number] {
            words.push((*number, location * 4));
            list.push((
                *number,
                Attribute {
                    name: variable.name.clone(),
                    kind: variable.kind.outside(),
                    location,
                },
            ));
        }
    }
    for built_in in [BuiltIn::VertexId, BuiltIn::InstanceId] {
        if let Some(number) = side.built_in(built_in) {
            let variable = &side.tree.variables[number];
            list.push((
                number,
                Attribute {
                    name: variable.name.clone(),
                    kind: variable.kind.outside(),
                    location: u32::MAX,
                },
            ));
        }
    }
    Ok((
        list.into_iter().map(|(_, attribute)| attribute).collect(),
        words,
    ))
}

/// Compares the uniforms both shaders have.
fn check_uniforms(sides: &[Side; 2]) -> Result<(), String> {
    for (number, uniform) in sides[0].with_role(Role::Uniform) {
        let other = sides[1]
            .with_role(Role::Uniform)
            .find(|(_, other)| other.name == uniform.name);
        let Some((other_number, other)) = other else {
            continue;
        };
        if !sides[0].is_used[number] || !sides[1].is_used[other_number] {
            continue;
        }
        let difference = compare(&uniform.kind, &other.kind).or_else(|| {
            (uniform.precision != other.precision).then_some(Difference::Precisions(None))
        });
        if let Some(difference) = difference {
            return Err(difference.describe("uniform", &uniform.name));
        }
    }
    Ok(())
}

/// The blocks of a program.
struct Blocks {
    /// For programs outside.
    list: Vec<Block>,
    /// The number of each block of each shader.
    places: [Vec<u32>; 2],
}

/// Compares the blocks of both shaders and numbers them.
fn link_blocks(sides: &[Side; 2]) -> Result<Blocks, String> {
    let mut list: Vec<Block> = Vec::new();
    let mut places = [Vec::new(), Vec::new()];
    let mut origins: Vec<&Interface> = Vec::new();
    let mut firsts: Vec<u32> = Vec::new();
    for (stage, side) in sides.iter().enumerate() {
        let mut used = 0;
        places[stage] = vec![0; side.tree.blocks.len()];
        let mut blocks: Vec<(usize, &Interface)> = side.tree.blocks.iter().enumerate().collect();
        blocks.sort_by_key(|(_, block)| block.list.is_some());
        for (number, block) in blocks {
            let is_used = side.uses_block(number);
            let count = block.list.unwrap_or(1);
            used = count.saturating_add(used);
            if let Some(at) = origins.iter().position(|other| other.name == block.name) {
                compare_blocks(origins[at], block)?;
                places[stage][number] = firsts[at];
                for entry in list
                    .iter_mut()
                    .skip(firsts[at] as usize)
                    .take(count as usize)
                {
                    entry.users[stage] = is_used;
                }
                continue;
            }
            let layout = Layout {
                is_block: true,
                is_row_major: false,
            };
            let members = layout.members(&block.content, true);
            let ends = members
                .iter()
                .zip(&block.content.members)
                .map(|((start, layout), member)| start.saturating_add(layout.size(&member.kind)));
            let size = ends.max().unwrap_or(0).saturating_mul(4);
            if size > limits::BLOCK_SIZE {
                return Err(format!(
                    "Uniform block '{}' size ({size}) exceeds MAX_UNIFORM_BLOCK_SIZE({})\n",
                    block.name,
                    limits::BLOCK_SIZE
                ));
            }
            if used > limits::BLOCKS {
                break;
            }
            let first = u32::try_from(list.len()).unwrap_or(u32::MAX);
            for element in 0..count {
                let name = match block.list {
                    Some(_) => format!("{}[{element}]", block.name),
                    None => block.name.clone(),
                };
                let mut users = [false; 2];
                users[stage] = is_used;
                list.push(Block { name, size, users });
            }
            origins.push(block);
            firsts.push(first);
            places[stage][number] = first;
        }
        if used > limits::BLOCKS {
            let name = STAGES[stage].1;
            return Err(format!(
                "{name} shader uniform block count exceeds MAX_{name}_UNIFORM_BLOCKS ({})\n",
                limits::BLOCKS
            ));
        }
    }
    Ok(Blocks { list, places })
}

/// Compares two blocks of the same name.
fn compare_blocks(a: &Interface, b: &Interface) -> Result<(), String> {
    let differ = |subject: &str| {
        Err(format!(
            "{subject} of uniform block '{}' differ between VERTEX and FRAGMENT shaders.\n",
            a.name
        ))
    };
    if a.list != b.list {
        return differ("Array sizes");
    }
    if a.has_instance != b.has_instance {
        return differ("Instance names");
    }
    match compare_members(&a.content.members, &b.content.members, true) {
        Some(difference) => Err(difference.describe("uniform block", &a.name)),
        None => Ok(()),
    }
}

/// What goes from vertices to pixels.
struct Varyings {
    /// How each word is mixed.
    blends: Vec<Blend>,
    /// The variables of the fragment shader with their first words.
    inputs: Vec<(usize, u32)>,
    /// The variables of the vertex shader.
    outputs: Vec<usize>,
}

/// Compares and numbers what goes from vertices to pixels.
fn link_varyings(sides: &[Side; 2], is_modern: bool) -> Result<Varyings, String> {
    let mut out = Varyings {
        blends: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
    };
    let mut packed: Vec<(&str, &Type)> = Vec::new();
    for (number, input) in sides[1].with_role(Role::Varying) {
        let (name, is_used) = (&input.name, sides[1].is_used[number]);
        let missing = format!("FRAGMENT varying {name} does not match any VERTEX varying\n");
        let output = sides[0]
            .with_role(Role::Varying)
            .find(|(_, output)| output.name == *name);
        let Some((output_number, output)) = output else {
            if is_used {
                return Err(missing);
            }
            continue;
        };
        let differ = |subject: &str| {
            Err(format!(
                "{subject} of varying '{name}' differ between VERTEX and FRAGMENT shaders.\n{missing}"
            ))
        };
        match compare(&output.kind, &input.kind) {
            None | Some(Difference::Precisions(_)) => {}
            Some(difference) => return Err(difference.describe("varying", name) + &missing),
        }
        if output.is_flat != input.is_flat {
            return differ("Interpolation types");
        }
        if !is_modern && output.is_invariant != input.is_invariant {
            return differ("Invariances");
        }
        if !is_used {
            continue;
        }
        let first = u32::try_from(out.blends.len()).unwrap_or(u32::MAX);
        let blend = if input.is_flat {
            Blend::Flat
        } else {
            Blend::Smooth
        };
        out.blends
            .resize(out.blends.len() + input.kind.words() as usize, blend);
        out.inputs.push((number, first));
        out.outputs.push(output_number);
        packed.push((name, &input.kind));
    }
    if !is_modern {
        check_invariance(sides)?;
    }
    check_packing(&packed)?;
    Ok(out)
}

/// Checks that what the language derives from outputs is as invariant as
/// those.
fn check_invariance(sides: &[Side; 2]) -> Result<(), String> {
    let pairs = [
        (
            BuiltIn::Position,
            "gl_Position",
            BuiltIn::FragCoord,
            "gl_FragCoord",
        ),
        (
            BuiltIn::PointSize,
            "gl_PointSize",
            BuiltIn::PointCoord,
            "gl_PointCoord",
        ),
    ];
    let is_invariant = |side: &Side, built_in| {
        side.with_role(Role::BuiltIn(built_in))
            .any(|(_, variable)| variable.is_invariant)
    };
    for (output, output_name, input, input_name) in pairs {
        if is_invariant(&sides[1], input) && !is_invariant(&sides[0], output) {
            return Err(format!(
                "{input_name} can only be declared invariant if and only if {output_name} is declared invariant.\n"
            ));
        }
    }
    Ok(())
}

/// Puts varyings into rows of four words as the specification says.
fn check_packing(varyings: &[(&str, &Type)]) -> Result<(), String> {
    let mut parts: Vec<(&str, u32, u32, u32)> = Vec::new();
    for (name, kind) in varyings {
        let kinds: Vec<&Type> = match &kind.base {
            Base::Struct(structure) => structure
                .members
                .iter()
                .map(|member| &member.kind)
                .collect(),
            _ => vec![kind],
        };
        for kind in kinds {
            let (order, width) = match (kind.columns, kind.rows) {
                (1, 4) => (2, 4),
                (1, rows) => (6 - u32::from(rows), u32::from(rows)),
                (_, 4) => (0, 4),
                (2, 2) => (1, 4),
                (_, rows) => (
                    3,
                    u32::from(rows).max(if kind.columns == 2 { 4 } else { 1 }),
                ),
            };
            let height = u32::from(kind.columns).saturating_mul(kind.list.unwrap_or(1));
            parts.push((name, order, width, height));
        }
    }
    parts.sort_by_key(|(_, order, _, height)| (*order, u32::MAX - height));
    let rows = limits::VARYING_VECTORS as usize;
    let mut grid = vec![0_u32; rows];
    for (name, _, width, height) in parts {
        let height = height as usize;
        let mask = |column: u32| ((1 << width) - 1) << column;
        let is_free = |grid: &[u32], first: usize, column: u32| {
            first + height <= rows
                && grid[first..first + height]
                    .iter()
                    .all(|row| row & mask(column) == 0)
        };
        let columns: Vec<u32> = if width == 1 {
            let mut columns: Vec<(usize, u32)> = (0..4)
                .filter_map(|column| {
                    let free = grid.iter().filter(|row| **row & mask(column) == 0).count();
                    (0..rows)
                        .any(|first| is_free(&grid, first, column))
                        .then_some((free, column))
                })
                .collect();
            columns.sort_unstable();
            columns.into_iter().map(|(_, column)| column).collect()
        } else {
            vec![0]
        };
        let first_fit = columns.into_iter().find_map(|column| {
            (0..rows)
                .find(|first| is_free(&grid, *first, column))
                .map(|first| (first, column))
        });
        let last_fit = || {
            (width == 2)
                .then(|| (0..rows).rev().find(|first| is_free(&grid, *first, 2)))
                .flatten()
                .map(|first| (first, 2))
        };
        let Some((first, column)) = first_fit.or_else(last_fit) else {
            return Err(format!("Could not pack varying {name}\n"));
        };
        for row in &mut grid[first..first + height] {
            *row |= mask(column);
        }
    }
    Ok(())
}

/// An output of the vertex shader that is captured.
struct Capture {
    /// Its name.
    name: String,
    /// The variable it is a part of.
    variable: usize,
    /// Its first word in the variable.
    first: u32,
    /// Its type.
    kind: Type,
}

/// Finds the outputs of the vertex shader to capture.
fn link_captures(side: &Side, names: &[String]) -> Result<Vec<Capture>, String> {
    let mut out: Vec<Capture> = Vec::new();
    let mut words = 0;
    for name in names {
        if out.iter().any(|other| other.name == *name) {
            return Err(format!(
                "Two transform feedback varyings specify the same output variable ({name}).\n"
            ));
        }
        let (path, index) = match name.split_once('[') {
            Some((path, index)) => (path, Some(index)),
            None => (&**name, None),
        };
        let mut parts = path.split('.');
        let first_name = parts.next().unwrap_or_default();
        let found = side
            .tree
            .variables
            .iter()
            .enumerate()
            .find(|(_, variable)| {
                let is_output = matches!(
                    variable.role,
                    Role::Varying | Role::BuiltIn(BuiltIn::Position | BuiltIn::PointSize)
                );
                is_output && variable.name == first_name
            });
        let missing =
            || format!("Transform feedback varying {name} does not exist in the vertex shader.\n");
        let (variable, mut kind) = match (found, first_name) {
            (Some((number, variable)), _) => (number, variable.kind.clone()),
            (None, "gl_Position") => (usize::MAX, Type::vector(Base::Float, 4)),
            (None, "gl_PointSize") => (usize::MAX, Type::FLOAT),
            (None, _) => return Err(missing()),
        };
        let mut first = 0;
        for part in parts {
            let Base::Struct(structure) = kind.base.clone() else {
                return Err(missing());
            };
            let Some(at) = structure
                .members
                .iter()
                .position(|member| member.name == part)
            else {
                return Err(missing());
            };
            first += Layout::DENSE.members(&structure, false)[at].0;
            kind = structure.members[at].kind.clone();
        }
        if index.is_some() {
            return Err("Capture of array elements is undefined and not supported.\n".to_owned());
        }
        if kind.list.is_some() {
            return Err("Capture of arrays is undefined and not supported.\n".to_owned());
        }
        if matches!(kind.base, Base::Struct(_)) {
            return Err(format!("Struct cannot be captured directly ({name}).\n"));
        }
        words += kind.words();
        if words > limits::CAPTURED_WORDS {
            return Err(format!(
                "Transform feedback varying total components ({words}) exceed the maximum interleaved components ({}).\n",
                limits::CAPTURED_WORDS
            ));
        }
        out.push(Capture {
            name: name.clone(),
            variable,
            first,
            kind,
        });
    }
    Ok(out)
}

/// The uniforms of a program.
struct Uniforms {
    /// For programs outside.
    list: Vec<Uniform>,
    /// For each shader the variables with their first words and textures.
    places: [Vec<(usize, u32, u32)>; 2],
    /// How many words there are.
    words: u32,
    /// How many textures there are.
    units: u32,
}

/// Counts the rows of four words a type takes, without textures.
fn count_rows(kind: &Type) -> u32 {
    let one = match &kind.base {
        Base::Struct(structure) => structure.members.iter().fold(0, |sum: u32, member| {
            sum.saturating_add(count_rows(&member.kind))
        }),
        Base::Sampler(..) | Base::Void => 0,
        _ => u32::from(kind.columns),
    };
    one.saturating_mul(kind.list.unwrap_or(1))
}

/// Gives uniforms their places and lists them.
fn link_uniforms(sides: &[Side; 2], blocks: &Blocks) -> Result<Uniforms, String> {
    let mut out = Uniforms {
        list: Vec::new(),
        places: [Vec::new(), Vec::new()],
        words: 0,
        units: 0,
    };
    let mut known: Vec<(&str, u32, u32)> = Vec::new();
    let mut samplers = Vec::new();
    for (side, (places, (_, stage))) in sides.iter().zip(out.places.iter_mut().zip(STAGES)) {
        let (mut rows, mut units) = (0_u32, 0_u32);
        let mut used: Vec<(usize, &Variable)> = side.used(Role::Uniform).collect();
        used.sort_by_key(|(_, uniform)| {
            let is_high = uniform.precision == Some(Precision::High);
            match uniform.kind.base {
                _ if is_high => (true, false, 0, 0),
                Base::Struct(_) => (false, true, u8::MAX, 0),
                _ => (
                    false,
                    uniform.kind.list.is_some(),
                    uniform.kind.columns,
                    uniform.kind.rows,
                ),
            }
        });
        for (number, uniform) in used {
            rows = rows.saturating_add(count_rows(&uniform.kind));
            units = units.saturating_add(uniform.kind.samplers());
            if let Some((_, word, unit)) = known.iter().find(|(name, ..)| *name == uniform.name) {
                places.push((number, *word, *unit));
                continue;
            }
            let (word, unit) = (out.words, out.units);
            known.push((&uniform.name, word, unit));
            places.push((number, word, unit));
            out.words = out.words.saturating_add(uniform.kind.words());
            out.units = out.units.saturating_add(uniform.kind.samplers());
            if rows > limits::UNIFORM_VECTORS || units > limits::UNITS {
                continue;
            }
            let mut lister = Lister {
                list: Vec::new(),
                block: None,
            };
            lister.add(&uniform.name, &uniform.kind, Layout::DENSE, word, unit);
            for entry in lister.list {
                let is_sampler = matches!(entry.kind, Kind::Sampler(..));
                (if is_sampler {
                    &mut samplers
                } else {
                    &mut out.list
                })
                .push(entry);
            }
        }
        if rows > limits::UNIFORM_VECTORS {
            return Err(format!(
                "{stage} shader uniforms count exceeds MAX_{stage}_UNIFORM_VECTORS({})\n",
                limits::UNIFORM_VECTORS
            ));
        }
        if units > limits::UNITS {
            let prefix = if stage == "VERTEX" { "VERTEX_" } else { "" };
            return Err(format!(
                "{stage} shader sampler count exceeds MAX_{prefix}TEXTURE_IMAGE_UNITS({})\n",
                limits::UNITS
            ));
        }
    }
    out.list.extend(samplers);
    let depth_range = sides
        .iter()
        .find_map(|side| side.used(Role::BuiltIn(BuiltIn::DepthRange)).next());
    if let Some((_, variable)) = depth_range {
        let mut lister = Lister {
            list: Vec::new(),
            block: None,
        };
        lister.add(&variable.name, &variable.kind, Layout::DENSE, out.words, 0);
        out.words += variable.kind.words();
        out.list.append(&mut lister.list);
    }
    let mut found: Vec<(u32, &Interface)> = Vec::new();
    for (side, places) in sides.iter().zip(&blocks.places) {
        found.extend(places.iter().copied().zip(&side.tree.blocks));
    }
    found.sort_by_key(|(place, _)| *place);
    found.dedup_by_key(|(place, _)| *place);
    for (place, block) in found {
        let mut lister = Lister {
            list: Vec::new(),
            block: Some(place),
        };
        let layout = Layout {
            is_block: true,
            is_row_major: false,
        };
        let members = layout.members(&block.content, true);
        for (member, (start, layout)) in block.content.members.iter().zip(members) {
            let name = if block.has_instance {
                format!("{}.{}", block.name, member.name)
            } else {
                member.name.clone()
            };
            lister.add(&name, &member.kind, layout, start, 0);
        }
        out.list.append(&mut lister.list);
    }
    Ok(out)
}

/// Lists the parts of uniforms.
struct Lister {
    /// The parts.
    list: Vec<Uniform>,
    /// The block they are in.
    block: Option<u32>,
}

impl Lister {
    /// Adds the parts of a value that starts at a word and a texture.
    fn add(&mut self, name: &str, kind: &Type, layout: Layout, word: u32, unit: u32) {
        if let Base::Struct(structure) = &kind.base {
            let element = kind.element();
            let stride = layout.list_stride(&element);
            for number in 0..kind.list.unwrap_or(1) {
                let name = match kind.list {
                    Some(_) => format!("{name}[{number}]"),
                    None => name.to_owned(),
                };
                let mut unit = unit + number * element.samplers();
                let start = word + number * stride;
                for (member, (offset, layout)) in structure
                    .members
                    .iter()
                    .zip(layout.members(structure, false))
                {
                    let name = format!("{name}.{}", member.name);
                    self.add(&name, &member.kind, layout, start + offset, unit);
                    unit += member.kind.samplers();
                }
            }
            return;
        }
        let is_sampler = matches!(kind.base, Base::Sampler(..));
        let is_matrix = kind.columns > 1;
        self.list.push(Uniform {
            name: if kind.list.is_some() {
                format!("{name}[0]")
            } else {
                name.to_owned()
            },
            kind: kind.outside(),
            count: kind.list.unwrap_or(1),
            is_list: kind.list.is_some(),
            offset: match self.block {
                Some(_) => word * 4,
                None if is_sampler => unit,
                None => word,
            },
            block: self.block,
            list_stride: match self.block {
                Some(_) if kind.list.is_some() => layout.list_stride(&kind.element()) * 4,
                _ => 0,
            },
            matrix_stride: if self.block.is_some() && is_matrix {
                16
            } else {
                0
            },
            is_row_major: is_matrix && layout.is_row_major,
        });
    }
}

/// Turns a shader into steps.
fn build(side: &Side, stage: Stage, wiring: &Wiring) -> Result<Emitted, String> {
    let too_large = || "The shader is too large.\n".to_owned();
    let lowered = lower::lower(side.tree, stage, wiring).ok_or_else(too_large)?;
    emit::emit(&lowered.graph, &lowered.items, &lowered.results).ok_or_else(too_large)
}

/// Turns the vertex shader into steps.
fn make_vertex(
    side: &Side,
    wiring: &mut Wiring,
    varyings: &Varyings,
    captures: &[Capture],
) -> Result<Half, String> {
    wiring.wanted.clone_from(&varyings.outputs);
    let count = wiring.wanted.len();
    let known = |capture: &&Capture| capture.variable != usize::MAX;
    wiring.wanted.extend(
        captures
            .iter()
            .filter(known)
            .map(|capture| capture.variable),
    );
    let built_ins = [
        side.built_in(BuiltIn::Position),
        side.built_in(BuiltIn::PointSize),
    ];
    wiring.wanted.extend(built_ins.iter().flatten());
    let Emitted { code, results } = build(side, Stage::Vertex, wiring)?;
    let mut results = results.into_iter();
    let mut half = Half {
        code,
        ..Half::default()
    };
    half.varyings = results.by_ref().take(count).flatten().collect();
    for capture in captures {
        let words = capture.kind.words() as usize;
        if capture.variable == usize::MAX {
            half.varyings
                .extend(std::iter::repeat_n(super::run::NONE, words));
        } else if let Some(all) = results.next() {
            let first = capture.first as usize;
            half.varyings.extend(&all[first..first + words]);
        }
    }
    if built_ins[0].is_some() {
        half.position = results
            .next()
            .and_then(|registers| registers.try_into().ok());
    }
    if built_ins[1].is_some() {
        half.extra = results.next().map(|registers| registers[0]);
    }
    Ok(half)
}

/// Turns the fragment shader into steps and lists the colors.
fn make_fragment(side: &Side, wiring: &mut Wiring) -> Result<(Half, Vec<Output>), String> {
    let mut outputs = Vec::new();
    let mut colors: Vec<(usize, &Variable)> = side.used(Role::Color).collect();
    for built_in in [BuiltIn::FragColor, BuiltIn::FragData] {
        let number = side.built_in(built_in);
        colors.extend(number.map(|number| (number, &side.tree.variables[number])));
    }
    let depth = side.built_in(BuiltIn::FragDepth);
    wiring.wanted = colors
        .iter()
        .map(|(number, _)| *number)
        .chain(depth)
        .collect();
    let Emitted { code, results } = build(side, Stage::Fragment, wiring)?;
    let mut half = Half {
        code,
        ..Half::default()
    };
    for ((_, variable), registers) in colors.iter().zip(&results) {
        let location = variable.location.unwrap_or(0);
        for (element, registers) in registers
            .chunks(usize::from(variable.kind.rows))
            .enumerate()
        {
            for (component, register) in registers.iter().enumerate() {
                half.colors
                    .push((location as usize + element, component, *register));
            }
        }
        let is_list = variable.kind.list.is_some();
        outputs.push(Output {
            name: format!("{}{}", variable.name, if is_list { "[0]" } else { "" }),
            location,
            kind: variable.kind.outside(),
            count: variable.kind.list.unwrap_or(1),
        });
    }
    if depth.is_some() {
        half.extra = results.last().map(|registers| registers[0]);
    }
    Ok((half, outputs))
}
