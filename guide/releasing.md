# Making a release

For maintainers.

1. Set `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and change the version in `guide/github-actions.md` and `guide/baselines.md`. Merge this.
2. Push a tag with the same version, such as `v0.1.0`. The workflow `release` builds the programs and packages, installs them on Linux, macOS and Windows, and prepares a **draft** release. Nothing is public yet.
3. Look at the draft on GitHub and publish it. The action downloads from there.
4. Download the files of the release into an empty folder and publish the packages. The small npm packages must come first, because the main one needs them:

```
sha256sum --check SHA256SUMS
for f in npm-schemagap-*-*-*.tgz; do npm publish "$f" --access public; done
npm publish npm-schemagap-0.1.0.tgz --access public
twine upload *.whl
```

A published version can never be replaced on npm or PyPI. If something is wrong, raise the version and release again.
