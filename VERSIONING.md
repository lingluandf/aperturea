# Versioning

Aperturea uses a small preview sequence while the product is being formed.

## Default sequence

Every user-visible change advances one patch-like preview version:

```text
0.0.1 -> 0.0.2 -> 0.0.3 -> 0.0.4
```

The project uses canonical SemVer notation. The shorthand “0.01, 0.02, 0.03” means `0.0.1`, `0.0.2`, and `0.0.3`.

## Release checklist

1. Update `[workspace.package] version` in `Cargo.toml`.
2. Update the installer default version in `installer/lumaview.iss`.
3. Add a dated entry to `CHANGELOG.md`.
4. Run the layer check, workspace tests, Clippy, and `git diff --check`.
5. Build the Windows artifacts and write `SHA256SUMS.txt`.
6. Commit, tag `v<version>`, push, and create the GitHub Release.

When the user names a specific version, that explicit version overrides the default sequence.
