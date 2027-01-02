# winget

`scripts/release/winget.py` writes the three winget manifests (version, installer, defaultLocale; schema 1.28) for one
release, pointing at the GitHub release's `.msi` and its SHA-256 from `SHA256SUMS`:

```bash
python3 scripts/release/winget.py --version 1.0.2 --tag v1.0.2 --sha256 <sha256 of the .msi> --product-code <ProductCode of the .msi>
```

The workflow `winget-publish.yml` does this for every published release and opens the pull request to
`microsoft/winget-pkgs`. Never submit CI previews. Users install with `winget install adramelech.MyXterm`.

**Always the `.msi`, never the `.zip`**: the zip is the portable copy, with sessions and settings in `data`
beside the program. WinGet deletes the folder it unpacked a zip into at every upgrade and uninstall, `data` included. The first
manifest of 1.0.1 installed the zip (BUG-342): whoever has that copy should copy its `data` folder before an upgrade or uninstall.
