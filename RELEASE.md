# Release

All three packages ship at the same version: `neotales-gotmpl`, `neotales-sprig`, and
`neotales-gotmpl-sprig`. The core crates have no dependency on each other. Publish both cores
before the bridge, which depends on them.

## Prepare a release

1. Set `gotmpl/Cargo.toml`, `sprig/Cargo.toml`, and `gotmpl-sprig/Cargo.toml` to the
   release version. Update both exact sibling requirements in the bridge and refresh
   `Cargo.lock`.
2. Run the locked gates in `AGENTS.md`, including security checks and unpacked `.crate` doctests.
3. Review `cargo package --list --locked` for each crate. Confirm its README and `LICENSE.md` are present.
4. Dry-run each core with `cargo publish --dry-run --locked -p <crate>`. The bridge
   dry run needs both exact core versions in the crates.io index. Before they
   exist, use `cargo package --workspace --locked` to verify all three archives
   against Cargo's local staging registry.
5. Commit the manifests and lockfile. Verify the workflow publishes only on a version
   tag push, after matching all three versions and running `cargo deny --locked check`
   and `cargo audit --file Cargo.lock` at that tag. Do not use a manual dispatch to publish.
6. Push the release commit and create an annotated tag with
   `git tag -a vX.Y.Z -m "vX.Y.Z"`. Push the tag only after the gates pass.

## Publish in dependency order

1. Publish `neotales-gotmpl` and `neotales-sprig` from the tag. Either core can go first.
2. Wait for crates.io to index both exact versions. Check each with
   `cargo info --registry crates-io neotales-gotmpl@X.Y.Z` and
   `cargo info --registry crates-io neotales-sprig@X.Y.Z`.
3. Publish `neotales-gotmpl-sprig` from the same tag once both commands resolve.

For the first bridge publication, coordinate this order with the release operator.
Crates.io trusted publishing cannot create the new crate. After the tagged checks pass
and both cores are indexed, the operator checks out the same tag and runs
`cargo publish --locked -p neotales-gotmpl-sprig` with the approved manual publishing
procedure. Then configure the crate's trusted publisher for `release.yml` and rerun
the tagged job if needed. Do not put a long-lived token in the repository or CI.

## Recovery

Check which exact versions reached the registry before retrying. Skip versions that are
already present. Treat registry errors other than a confirmed missing version as failures.
After a transient failure, retry the same immutable tag for the missing packages. If
recovery needs code or manifest changes, release a new lockstep patch version. Never
yank packages or delete or move a published tag to recover a partial release.
