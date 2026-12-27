//! Lists the members of known interfaces that do nothing yet, and the
//! interfaces no one knows.

use web::bind::{find_part, is_known};
use web::idl::{COUNT, Interface, MemberKind};

/// Prints the list.
fn main() {
    for number in 0..COUNT {
        let interface = Interface(number as u16);
        if !is_known(interface) {
            println!("- {}", interface.name());
            continue;
        }
        let missing: Vec<&str> = interface
            .members()
            .filter(|member| {
                let kind = member.kind();
                let is_function = matches!(
                    kind,
                    MemberKind::Getter
                        | MemberKind::Method
                        | MemberKind::StaticMethod
                        | MemberKind::StaticGetter
                );
                is_function
                    && !member.flags().reflects()
                    && !member.name().starts_with("on")
                    && find_part(interface, member.name()).is_none()
            })
            .map(|member| member.name())
            .collect();
        if !missing.is_empty() {
            println!("{}: {}", interface.name(), missing.join(" "));
        }
    }
}
