//! Lists the members of the web platform that are described but not there.

use web::bind::{find_part, is_known};
use web::idl::{COUNT, Interface, MemberKind};

/// Prints a line for each interface with what it lacks.
fn main() {
    for number in 0..COUNT {
        let interface = Interface(number as u16);
        let name = interface.name();
        if !is_known(interface) {
            println!("- {name}");
            continue;
        }
        let missing = interface.members().filter(|member| {
            let flags = member.flags();
            let is_plain =
                flags.reflects() || flags.replaceable() || member.name().starts_with("on");
            let is_code = matches!(
                member.kind(),
                MemberKind::Method
                    | MemberKind::StaticMethod
                    | MemberKind::Getter
                    | MemberKind::StaticGetter
            );
            let part = find_part(interface, member.name())
                .or_else(|| find_part(interface, &format!("static {}", member.name())));
            is_code
                && !is_plain
                && !name.ends_with("Event")
                && part.is_none_or(|part| part.main.is_none())
        });
        let missing: Vec<&str> = missing.map(|member| member.name()).collect();
        if !missing.is_empty() {
            println!("{name}: {}", missing.join(" "));
        }
    }
}
