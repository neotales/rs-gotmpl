# Release

All three packages ship at the same version: `neotales-gotmpl`, `neotales-sprig`, and
`neotales-gotmpl-sprig`. The core crates have no dependency on each other. Publish both cores
before the bridge, which depends on them.

## Prepare a release

1. Set `gotmpl/Cargo.toml`, `sprig/Cargo.toml`, and `gotmpl-sprig/Cargo.toml` to the
   release version. Update both exact sibling requirements in the bridge and refresh
   `Cargo.lock`.
2. Run the locked gates in `AGENTS.md`, including security checks and unpacked `.crate` doctests.
3. Review `cargo package --list` for each crate. Confirm its README and `LICENSE.md` are present.
4. Dry-run each core with `cargo publish --dry-run --locked -p <crate>`. The bridge
   dry run needs both exact core versions in the crates.io index. Before they
   exist, use `cargo package --workspace --locked` to verify all three archives
   against Cargo's local staging registry.
5. Commit the manifests and lockfile. Verify the tag workflow enforces a tag push,
   matching versions, and security checks against the tagged `Cargo.lock` before
   publish. Do not use a manual dispatch to publish.
6. Push the release commit and create an annotated tag with
   `git tag -a vX.Y.Z -m "vX.Y.Z"`. Push the tag only after the gates pass.

For the first bridge release, coordinate manual bootstrap after the two core uploads.
The tag workflow must skip versions already present. Publish attempts must stop on registry
errors rather than treating them as missing versions.

## First publication

Crates.io trusted publishing cannot create a crate that has never been published. Bootstrap a
new package with the repository's approved manual publishing procedure, then configure trusted
publishing for `release.yml`. Publish the core crates before the bridge. Do not use or store a
long-lived token in this repository.

## Recovery

If a package is already on crates.io, leave it alone. After a transient failure, retry
from the same immutable tag for the missing packages only. If recovery needs code or
manifest changes, release a new lockstep patch version. Never delete or move a published tag.
