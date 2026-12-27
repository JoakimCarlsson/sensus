//! Reads the grammar and the initial value of every property.

/// Prints what is not valid.
fn main() {
    for property in css::Property::all() {
        let grammar = std::panic::catch_unwind(|| property.grammar());
        let initial = std::panic::catch_unwind(|| {
            if !property.is_shorthand() {
                property.initial();
            }
        });
        if grammar.is_err() || initial.is_err() {
            println!("{}", property.name());
        }
    }
}
