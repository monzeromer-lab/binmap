# corpus/dotnet

`shop` is a C# program with a library of its own and a package that has
translations and files for two platforms. `published` is what SDK 10.0.405 made
of it. `reference` prints what .NET's own reader says is in an assembly, and
`reference/published.tsv` is what it said of those. To make them again, with
`corpus/dotnet` copied somewhere else and that as the current folder:

```bash
mkdir packages
dotnet pack shop/Phrases -c Release -o packages "-p:PathMap=$PWD=/shop"
dotnet publish shop/App -c Release "-p:PathMap=$PWD=/shop"
```

## Not from a real SDK

`example.dgml` and `publish.log` are in the shapes `TOOLING-DOTNET` documents.
**They were not produced by a real .NET SDK**: the native compiler and the
trimmer are packages of their own, and were not there. `§3` marks several property names as changing across
SDK versions, and `binmap_dotnet::configuration::UNVERIFIED` lists them.

```bash
cargo run -p binmap-eval -- dgml corpus/dotnet/example.dgml --why App.Models.Widget
cargo run -p binmap-eval -- trim-warnings corpus/dotnet/publish.log
```

The graph exists to demonstrate the one question DWARF cannot answer: nobody
asked for `Widget` to be in the binary, and the chain from `Main` through
`Serialize` to a reflection edge is why trimming could not remove it.
