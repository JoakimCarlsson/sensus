//! The interfaces of the web platform as tables, made by `tools/idl.mjs`.

/// The tables.
static DATA: &[u8] = include_bytes!("idl.bin");

/// Bytes of an interface.
const INTERFACE_SIZE: usize = 32;
/// Bytes of a member.
const MEMBER_SIZE: usize = 16;
/// No place.
const NOWHERE: u32 = u32::MAX;

/// Reads a number of some bytes.
const fn read(at: usize, size: usize) -> u32 {
    let mut sum = 0;
    let mut byte = 0;
    while byte < size {
        sum |= (DATA[at + byte] as u32) << (8 * byte);
        byte += 1;
    }
    sum
}

/// Where the interfaces start.
const INTERFACES: usize = read(0, 4) as usize;
/// Where the members start.
const MEMBERS: usize = read(4, 4) as usize;
/// Where the places of dictionaries start.
const DICTIONARIES: usize = read(8, 4) as usize;
/// Where the places of enumerations start.
const ENUMS: usize = read(12, 4) as usize;
/// Where the signatures start.
const SIGNATURES: usize = read(16, 4) as usize;
/// Where the texts start.
const TEXTS: usize = read(20, 4) as usize;
/// How many interfaces there are.
pub const COUNT: usize = read(24, 4) as usize;

/// Returns a text by its place.
pub fn text(place: u32) -> &'static str {
    let at = TEXTS + place as usize;
    let length = DATA[at] as usize;
    unsafe { std::str::from_utf8_unchecked(&DATA[at + 1..at + 1 + length]) }
}

/// The number of an interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Interface(pub u16);

impl Interface {
    /// Returns the interface with a name.
    ///
    /// # Panics
    ///
    /// Panics if there is none, which is found out when a constant is compiled.
    pub const fn named(name: &str) -> Interface {
        match Interface::find(name.as_bytes()) {
            Some(interface) => interface,
            None => panic!("there is no such interface"),
        }
    }

    /// Looks for the interface with a name.
    pub const fn find(name: &[u8]) -> Option<Interface> {
        let (mut low, mut high) = (0, COUNT);
        while low < high {
            let middle = (low + high) / 2;
            let place = TEXTS + read(INTERFACES + middle * INTERFACE_SIZE, 4) as usize;
            let length = DATA[place] as usize;
            let mut at = 0;
            let mut order = 0i32;
            while order == 0 && at < length && at < name.len() {
                order = DATA[place + 1 + at] as i32 - name[at] as i32;
                at += 1;
            }
            if order == 0 {
                order = length as i32 - name.len() as i32;
            }
            if order == 0 {
                return Some(Interface(middle as u16));
            }
            if order < 0 {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        None
    }

    /// Returns where its record starts.
    fn place(self) -> usize {
        INTERFACES + self.0 as usize * INTERFACE_SIZE
    }

    /// Returns its name.
    pub fn name(self) -> &'static str {
        text(read(self.place(), 4))
    }

    /// Returns the interface it inherits from.
    pub fn parent(self) -> Option<Interface> {
        let number = read(self.place() + 4, 2) as u16;
        (number != u16::MAX).then_some(Interface(number))
    }

    /// Reports whether it is another interface or inherits from it.
    pub fn is(self, other: Interface) -> bool {
        let mut next = Some(self);
        while let Some(interface) = next {
            if interface == other {
                return true;
            }
            next = interface.parent();
        }
        false
    }

    /// Reports whether one of its switches is on.
    fn flag(self, bit: u32) -> bool {
        read(self.place() + 6, 2) & bit != 0
    }

    /// Reports whether it is a namespace.
    pub fn is_namespace(self) -> bool {
        self.flag(1)
    }

    /// Reports whether programs cannot name it.
    pub fn is_nameless(self) -> bool {
        self.flag(2)
    }

    /// Reports whether it belongs to the namespace `WebAssembly` instead of the
    /// global object.
    pub fn is_nested(self) -> bool {
        self.flag(256)
    }

    /// Reports whether it is that of a global object.
    pub fn is_global(self) -> bool {
        self.flag(4)
    }

    /// Reports whether named properties hide those of the interface.
    pub fn overrides(self) -> bool {
        self.flag(8)
    }

    /// Reports whether only safe origins see it.
    pub fn is_secure(self) -> bool {
        self.flag(16) && self != Interface::named("AudioPlaybackStats")
    }

    /// Reports whether loops do not see its named properties.
    pub fn hides_names(self) -> bool {
        self.flag(32)
    }

    /// Reports whether custom elements extend it.
    pub fn is_element_class(self) -> bool {
        self.flag(128)
    }

    /// Returns the globals that see it, as bits.
    pub fn exposure(self) -> u8 {
        read(self.place() + 14, 2) as u8
    }

    /// Returns the parameters of its constructor.
    pub fn constructor(self) -> Option<Signature> {
        let place = read(self.place() + 16, 4);
        (place != NOWHERE).then_some(Signature(place))
    }

    /// Returns other names the window has for it.
    pub fn aliases(self) -> impl Iterator<Item = &'static str> {
        let place = read(self.place() + 20, 4);
        let names = if place == NOWHERE { "" } else { text(place) };
        names.split_ascii_whitespace()
    }

    /// Returns the name and parameters of its factory function.
    pub fn factory(self) -> Option<(&'static str, Signature)> {
        let place = read(self.place() + 24, 4);
        (place != NOWHERE).then(|| (text(place), Signature(read(self.place() + 28, 4))))
    }

    /// Returns its members.
    pub fn members(self) -> impl Iterator<Item = Member> {
        let start = read(self.place() + 8, 4);
        let count = read(self.place() + 12, 2);
        (start..start + count).map(|number| Member(number as u16))
    }

    /// Returns the members with a name: a method or attribute, and one of the
    /// interface object.
    pub fn members_named(self, name: &[u8]) -> impl Iterator<Item = Member> {
        let wanted = hash(name);
        self.members().filter(move |member| {
            DATA[member.place() + 3] == wanted && member.name().as_bytes() == name
        })
    }

    /// Returns the first member of a kind.
    pub fn member_of(self, kind: MemberKind) -> Option<Member> {
        self.members().find(|member| member.kind() == kind)
    }
}

/// Returns the small hash of a name that members store.
fn hash(name: &[u8]) -> u8 {
    let sum = name
        .iter()
        .fold(0u32, |sum, byte| (sum * 31 + u32::from(*byte)) & 0xffff);
    (sum ^ (sum >> 8)) as u8
}

/// What a member is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum MemberKind {
    /// An attribute.
    Getter,
    /// A method.
    Method,
    /// A method of the interface object.
    StaticMethod,
    /// An attribute of the interface object.
    StaticGetter,
    /// A constant.
    Constant,
    /// Loops go over the values, or pairs of keys and values.
    Iterable,
    /// It behaves like a map.
    Maplike,
    /// It behaves like a set.
    Setlike,
    /// Loops that wait go over the values.
    AsyncIterable,
    /// What turns the object into text.
    Stringifier,
    /// Properties whose names are indexes.
    Indexed,
    /// Properties whose names come from the page.
    Named,
}

impl MemberKind {
    /// All kinds by number.
    const ALL: [MemberKind; 12] = [
        MemberKind::Getter,
        MemberKind::Method,
        MemberKind::StaticMethod,
        MemberKind::StaticGetter,
        MemberKind::Constant,
        MemberKind::Iterable,
        MemberKind::Maplike,
        MemberKind::Setlike,
        MemberKind::AsyncIterable,
        MemberKind::Stringifier,
        MemberKind::Indexed,
        MemberKind::Named,
    ];
}

/// The number of a member of an interface.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Member(pub u16);

/// The switches of a member.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Flags(u16);

/// Declares functions that ask for a switch.
macro_rules! flags {
    ($($name:ident $bit:literal $what:literal,)*) => {
        impl Flags {
            $(#[doc = concat!("Reports whether ", $what, ".")]
            pub fn $name(self) -> bool {
                self.0 & $bit != 0
            })*
        }
    };
}

flags! {
    readonly 1 "the attribute cannot be changed",
    replaceable 2 "changing the attribute replaces the property",
    unforgeable 4 "the member belongs to each object and cannot be changed",
    reactions 8 "custom elements react to it",
    secure 16 "only safe origins see it",
    forwards 32 "changing it changes an attribute of its value",
    reflects 64 "it reflects a content attribute",
    unscopable 128 "`with` does not see it",
    promise 256 "it returns a promise",
    lenient_this 512 "the getter works on any object",
    lenient_setter 1024 "the setter does nothing",
    reflects_setter 2048 "only its setter reflects a content attribute",
}

impl Member {
    /// Returns where its record starts.
    fn place(self) -> usize {
        MEMBERS + self.0 as usize * MEMBER_SIZE
    }

    /// Returns its name.
    pub fn name(self) -> &'static str {
        text(read(self.place(), 3))
    }

    /// Returns what it is.
    pub fn kind(self) -> MemberKind {
        MemberKind::ALL[DATA[self.place() + 4] as usize]
    }

    /// Returns the globals that see it, as bits.
    pub fn exposure(self) -> u8 {
        DATA[self.place() + 5]
    }

    /// Returns its switches.
    pub fn flags(self) -> Flags {
        Flags(read(self.place() + 6, 2) as u16)
    }

    /// Reports whether only safe origins see it. All see how sound was played,
    /// though the standard says otherwise.
    pub fn is_secure(self) -> bool {
        let mut open = Interface::named("AudioPlaybackStats").members();
        self.flags().secure() && !open.any(|own| own == self)
    }

    /// Returns the parameters of a method.
    pub fn signature(self) -> Signature {
        Signature(read(self.place() + 8, 4))
    }

    /// Returns the type of an attribute.
    pub fn attribute_type(self) -> Reader {
        Reader(SIGNATURES + read(self.place() + 8, 4) as usize)
    }

    /// Returns the value of a constant.
    pub fn constant(self) -> u32 {
        read(self.place() + 12, 4)
    }

    /// Returns the attribute of its value that is changed instead, or the
    /// attribute that is the text of the object.
    pub fn target(self) -> &'static str {
        text(self.constant())
    }

    /// Returns which operation of an indexed or named property it is.
    pub fn special(self) -> u32 {
        self.constant()
    }

    /// Returns how the attribute reflects a content attribute.
    pub fn reflection(self) -> Reflection {
        let mut reader = Reader(SIGNATURES + self.constant() as usize);
        Reflection {
            name: text(reader.number(3)),
            kind: reader.byte(),
            default: Some(reader.double()).filter(|number| !number.is_nan()),
            range: (reader.double(), reader.double()),
            value: reader,
        }
    }
}

/// How an attribute reflects a content attribute.
#[derive(Clone, Copy, Debug)]
pub struct Reflection {
    /// The name of the content attribute.
    pub name: &'static str,
    /// 0 plain, 1 only the setter, 2 an address, 3 a number that is not
    /// negative, 4 a positive one, 5 a positive one or the default.
    pub kind: u8,
    /// The value without a content attribute.
    pub default: Option<f64>,
    /// The range numbers are moved to, or NaN.
    pub range: (f64, f64),
    /// The type.
    pub value: Reader,
}

/// The place of parameters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Signature(u32);

impl Signature {
    /// Returns a reader at its start.
    pub fn reader(self) -> Reader {
        Reader(SIGNATURES + self.0 as usize)
    }

    /// Returns the number of arguments that must be given.
    pub fn required(self) -> u8 {
        DATA[SIGNATURES + self.0 as usize + 1]
    }
}

/// The tags of types.
pub mod tag {
    #![allow(missing_docs)]
    pub const ANY: u8 = 0;
    pub const UNDEFINED: u8 = 1;
    pub const BOOLEAN: u8 = 2;
    pub const BYTE: u8 = 3;
    pub const UNSIGNED_LONG_LONG: u8 = 10;
    pub const FLOAT: u8 = 11;
    pub const UNRESTRICTED_FLOAT: u8 = 12;
    pub const DOUBLE: u8 = 13;
    pub const UNRESTRICTED_DOUBLE: u8 = 14;
    pub const STRING: u8 = 15;
    pub const BYTE_STRING: u8 = 16;
    pub const USV_STRING: u8 = 17;
    pub const OBJECT: u8 = 18;
    pub const SYMBOL: u8 = 19;
    pub const BIGINT: u8 = 20;
    pub const NULLABLE: u8 = 32;
    pub const SEQUENCE: u8 = 33;
    pub const FROZEN: u8 = 34;
    pub const RECORD: u8 = 35;
    pub const PROMISE: u8 = 36;
    pub const UNION: u8 = 37;
    pub const INTERFACE: u8 = 38;
    pub const DICTIONARY: u8 = 39;
    pub const ENUM: u8 = 40;
    pub const CALLBACK: u8 = 41;
    pub const CALLBACK_OBJECT: u8 = 42;
    pub const BUFFER_VIEW: u8 = 43;
    pub const BUFFER: u8 = 44;
    pub const TYPED: u8 = 45;
    pub const UNKNOWN: u8 = 46;
    pub const CLAMP: u8 = 47;
    pub const ENFORCE: u8 = 48;
    pub const NULL_TO_EMPTY: u8 = 49;
    pub const SHARED: u8 = 50;
    pub const ASYNC_SEQUENCE: u8 = 51;
}

/// The value of something that is not given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Default {
    /// There is none.
    Missing,
    /// `null`
    Null,
    /// A truth value.
    Bool(bool),
    /// A number.
    Number(f64),
    /// A text.
    Text(&'static str),
    /// An empty list.
    List,
    /// A dictionary whose members have their defaults.
    Dictionary,
}

/// A place in the signatures that moves on as parts are read.
#[derive(Clone, Copy, Debug)]
pub struct Reader(usize);

impl Reader {
    /// Reads a byte.
    pub fn byte(&mut self) -> u8 {
        self.0 += 1;
        DATA[self.0 - 1]
    }

    /// Returns the next byte.
    pub fn peek(self) -> u8 {
        DATA[self.0]
    }

    /// Reads a number of some bytes.
    pub fn number(&mut self, size: usize) -> u32 {
        self.0 += size;
        read(self.0 - size, size)
    }

    /// Moves on by some bytes.
    pub fn skip(&mut self, size: usize) {
        self.0 += size;
    }

    /// Reads a floating point number.
    pub fn double(&mut self) -> f64 {
        let low = u64::from(self.number(4));
        f64::from_bits(low | u64::from(self.number(4)) << 32)
    }

    /// Goes behind a type.
    pub fn skip_type(&mut self) {
        match self.byte() {
            tag::NULLABLE..=tag::FROZEN
            | tag::PROMISE
            | tag::ASYNC_SEQUENCE
            | tag::CLAMP..=tag::SHARED => self.skip_type(),
            tag::RECORD => {
                self.skip_type();
                self.skip_type();
            }
            tag::UNION => {
                for _ in 0..self.byte() {
                    self.skip_type();
                }
            }
            tag::INTERFACE | tag::DICTIONARY | tag::ENUM => self.0 += 2,
            tag::CALLBACK | tag::CALLBACK_OBJECT | tag::BUFFER | tag::TYPED => self.0 += 1,
            _ => {}
        }
    }

    /// Reads a default value.
    pub fn default(&mut self) -> Default {
        match self.byte() {
            1 => Default::Null,
            2 => Default::Bool(false),
            3 => Default::Bool(true),
            4 => Default::Number(self.double()),
            5 => Default::Text(text(self.number(3))),
            6 => Default::List,
            7 => Default::Dictionary,
            _ => Default::Missing,
        }
    }
}

/// A member of a dictionary.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// The name.
    pub name: &'static str,
    /// Whether it must be there.
    pub is_required: bool,
    /// The type.
    pub value: Reader,
    /// The default.
    pub default: Default,
}

/// Calls a function with the members of a dictionary, those it inherits first.
/// Stops at the first error.
pub fn each_field<E>(
    dictionary: u16,
    visit: &mut dyn FnMut(Field) -> Result<(), E>,
) -> Result<(), E> {
    let place = read(DICTIONARIES + dictionary as usize * 8, 4) as usize;
    let mut reader = Reader(SIGNATURES + place);
    let parent = reader.number(2) as u16;
    if parent != u16::MAX {
        each_field(parent, visit)?;
    }
    for _ in 0..reader.byte() {
        let name = text(reader.number(3));
        let is_required = reader.byte() != 0;
        let value = reader;
        reader.skip_type();
        let default = reader.default();
        visit(Field {
            name,
            is_required,
            value,
            default,
        })?;
    }
    Ok(())
}

/// Returns the number of the dictionary with a name.
pub fn dictionary_named(name: &str) -> Option<u16> {
    let count = ((ENUMS - DICTIONARIES) / 8) as u16;
    (0..count).find(|number| dictionary_name(*number) == name)
}

/// Returns the name of a dictionary.
pub fn dictionary_name(dictionary: u16) -> &'static str {
    text(read(DICTIONARIES + dictionary as usize * 8 + 4, 4))
}

/// Returns the name of an enumeration.
pub fn enum_name(number: u16) -> &'static str {
    text(read(ENUMS + number as usize * 8 + 4, 4))
}

/// Returns the values of an enumeration.
pub fn enum_values(number: u16) -> impl Iterator<Item = &'static str> {
    let place = read(ENUMS + number as usize * 8, 4) as usize;
    let mut reader = Reader(SIGNATURES + place);
    let count = reader.byte();
    (0..count).map(move |_| text(reader.number(3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_interfaces_and_members() {
        const DIV: Interface = Interface::named("HTMLDivElement");
        assert_eq!(DIV.name(), "HTMLDivElement");
        assert!(DIV.is(Interface::named("EventTarget")));
        let element = Interface::named("Element");
        let member = element.members_named(b"setAttribute").next().unwrap();
        assert_eq!(member.kind(), MemberKind::Method);
        assert_eq!(member.signature().required(), 2);
        assert!(member.flags().reactions());
        let align = DIV.members_named(b"align").next().unwrap();
        assert_eq!(align.reflection().name, "align");
        for number in 0..COUNT {
            let interface = Interface(number as u16);
            assert_eq!(
                Interface::find(interface.name().as_bytes()),
                Some(interface)
            );
        }
    }
}
