//! What each type in some assemblies takes, in the form the reference in
//! `corpus/dotnet/reference` prints it, so that the two can be compared.

fn main() {
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).expect("it can be read");
        match binmap_dotnet::assembly::read(&data) {
            Ok(None) => println!("F\t{path}\tnative"),
            Err(reason) => println!("F\t{path}\terror: {reason}"),
            Ok(Some(mut found)) => {
                found.types.sort();
                println!(
                    "F\t{path}\t{}\t{}\t{}\t{}\t{}",
                    found.bytes(),
                    found.metadata,
                    found.resources,
                    found.constants,
                    found.name
                );
                for (name, bytes) in &found.types {
                    println!("T\t{name}\t{bytes}");
                }
            }
        }
    }
}
