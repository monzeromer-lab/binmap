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

`single` is the same program as one file that needs .NET installed, from
`-r linux-x64 -p:PublishSingleFile=true --no-self-contained`.

`busy` does six kinds of work in turn and times each by its own clock, which is
what Binmap's profile is held against. In `busy/recorded` is what .NET said it
compiled in a short run, from `dotnet publish -c Release "-p:PathMap=$PWD=/busy"`
in `busy/App`, then `DOTNET_EnableEventPipe=1` with the other settings that
`trace::environment` lists. The folders in it were given other names of the same
length.

`fall` crashes in the way it is told to, which is its only argument: `null`,
`wrapped`, `later`, `task`, `generic`, `thread`, `deep` or `quit`. A dump is tens
of megabytes, so none is kept here, and the tests let it crash again:

```bash
dotnet publish fall/App -c Release
DOTNET_DbgEnableMiniDump=1 DOTNET_DbgMiniDumpName=fall.core fall/App/bin/Release/net10.0/publish/Fall null
cargo run -p binmap-eval -- crash fall.core fall/App
```

`fall/compiled` is that program compiled before it runs, from
`-r linux-x64 -p:PublishReadyToRun=true --no-self-contained "-p:PathMap=$PWD=/fall"`
in `fall/App`.

## Compiled to a native program

These need packages that the SDK does not come with. With nuget.org added to
`nuget.config`:

```bash
dotnet publish shop/App -c Release -r linux-x64 -p:PublishAot=true -p:IlcGenerateMstatFile=true -p:IlcGenerateDgmlFile=true
```

In `native`:

- `Shop.mstat.gz` is what the compiler says it made, and
  `reference/native.tsv` is what .NET's own reader finds in it.
- `Shop.codegen.dgml.xml` is cut from the graph, which is 12 MB: the shortest
  way to everything from `Prices` and `Phrases`, as it was written.
- What `fall/App` and `fall/Far` crash on as native programs is tested where they are
  published, and not kept. `Far` stops in ways that one has trouble writing down.
- `each-place.log` and `one-for-a-package.log` are what publishing `odd` prints,
  with `-p:TrimmerSingleWarn=false` and without. `odd` looks types up by name, and
  so does the package it uses. It works on .NET, and stops when it is trimmed or
  compiled.

```bash
cargo run -p binmap-eval -- dgml corpus/dotnet/native/Shop.codegen.dgml.xml --why Shop.Prices.Table.At
cargo run -p binmap-eval -- trim-warnings corpus/dotnet/native/each-place.log
```
