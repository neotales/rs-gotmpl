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
4. Dry-run each core with `cargo publish --dry-run --locked -p <crate>`. The workflow
   dry-runs the bridge only after both exact core versions return HTTP 200 from
   crates.io; a confirmed 404 skips it, and any other response fails. Before they
   exist, use `cargo package --workspace --locked` to verify all three archives
   against Cargo's local staging registry.
5. Commit the manifests and lockfile. Verify the workflow publishes only on a version
   tag push, after matching all three versions and running `cargo deny --locked check`
    and `cargo audit` at that tag. Manual dispatch runs checks and package dry-runs only.
6. For the first bridge release, complete the bootstrap handoff below before
   creating the tag. Push the release commit and create an annotated tag with
   `git tag -a vX.Y.Z -m "vX.Y.Z"`. Push the tag only after the gates pass.

## Publish in dependency order

1. The tagged workflow publishes `neotales-gotmpl`, then `neotales-sprig`, then
   `neotales-gotmpl-sprig`. It skips exact versions already present and retries
   rate limits and crates.io index lag; other registry errors fail the job.

Crates.io trusted publishing cannot create a crate. Before the first release
tag, the release operator must confirm that `neotales-gotmpl-sprig` has been
bootstrapped at `0.0.0-alpha.0` through the manual `publish.sh` procedure and
that its trusted publisher is configured for `release.yml`. Prepare the
bootstrap separately from this lockstep workspace; it cannot require core
versions that have not reached crates.io.

If the release owner approves bootstrapping at the first lockstep version,
record the exception and name the release operator before creating the tag.
Once the tagged checks pass and both cores are indexed, that operator must
publish the bridge manually from the same tag and configure its trusted
publisher. Do not start a lockstep publish without a verified bootstrap or an
approved exception. Do not put a long-lived token in the repository or CI.

## Recovery

Check which exact versions reached the registry before retrying. Skip versions that are
already present. Treat registry errors other than a confirmed missing version as failures.
After a transient failure, retry the same immutable tag for the missing packages. If
recovery needs code or manifest changes, release a new lockstep patch version. Never
yank packages or delete or move a published tag to recover a partial release.
