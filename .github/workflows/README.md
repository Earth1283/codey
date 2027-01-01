# Codey nightly builds

`nightly-release.yml` runs on pushes to `main` and can be started manually from the Actions tab. It builds and packages Codey for macOS (Intel and Apple Silicon), Windows (x86-64), and Linux (x86-64 musl).

After all four builds succeed, the workflow updates the `nightly` GitHub prerelease with the archives and `SHA256SUMS.txt`.
