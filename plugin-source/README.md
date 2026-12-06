# Station plugin sources

These sources build the signed Station package for the Linux x86-64 field
host. They contain the native callback, preset data, maps, prototypes and the
admin panel. Obtain the matching Crucible host and administrator console
through their release channels. The game client is supplied separately.

- [Build and sign the plugin](tools/station-release/PLUGIN.md)
- [Deploy and configure the host and console](docs/operator-guide.md)
- [Architecture and trust boundaries](docs/architecture.md)
- [Package inventory and gameplay baseline](docs/reference.md)
- [Release procedure](docs/release.md)
- [Third-party notices](THIRD_PARTY_NOTICES.md)

Run `sha256sum -c SHA256SUMS` in the extracted source directory before
building. `SOURCE-MANIFEST.json` identifies the reviewed source tree and
lists the public license and SHA-256 for each supplied file. The build
instructions describe the compatible core, schema and trust inputs for a
candidate. Use a disposable Ed25519 key for your own isolated check.
