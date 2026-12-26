# Manganese

A Rust browser for Laputa, Shadowdriver and the owner's extensions. Its
[native engine](https://github.com/laputa-systems/vanadium) runs in a
separate page process. The first [headless executable](docs/development.md#native-browser)
can serialize and paint simple static HTML documents. Hydrogen supplies
the reference behavior and remains in the appliance. Run
`manganese -h` for examples and `manganese -v` for the build revision.

Start with [the roadmap](docs/roadmap.md). Set up a host with [the development guide](docs/development.md); agents read [AGENTS.md](AGENTS.md).
