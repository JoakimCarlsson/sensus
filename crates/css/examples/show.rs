//! Shows how values are kept. Arguments: properties and values by turns.

/// Prints the values.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for pair in args.chunks(2) {
        let property = css::Property::find(&pair[0]).expect("the property is known");
        let value = css::parse::parse_longhand(property, &pair[1]);
        println!("{} {} => {value:?}", pair[0], pair[1]);
    }
}
