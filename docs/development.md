# CI, Testing & Release Process

Back to [README](../README.md).

## Linux validation

Linux is the only supported server platform. Run the full Rust workspace, frontend build and tests, integration checks, and release smoke tests in an isolated Linux environment. Record the source revision, architecture, build profile and results together. When measuring PP or ranking changes, compare both revisions on the same Linux host with the same fixtures and profile.

## Continuous Integration

The `.github/workflows/ci.yml` workflow is configured to run on pushes to `main`, pull requests targeting `main`, and manual dispatches. It uses GitHub-hosted Ubuntu runners and `contents: read` permissions only.

- **Frontend job:** installs with `npm ci`, runs `npm test`, type-checks with `npx tsc --noEmit -p tsconfig.json`, builds `frontend/dist`, and uploads the result for `rust-embed`.
- **Rust job:** downloads the frontend artifact, verifies version consistency, runs `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, and `cargo build --release --locked --bin osu-aio-server`.
- The Rust job then runs the frontend integration suite with `scripts/ci-integration.sh` and a real-binary backup/restore drill against a temporary loopback server.
- **Docker job (`ubuntu-24.04`):** runs the workflow mock suite (`python3 -B scripts/test-docker-workflow.py`) and `scripts/docker-runtime-gate.sh` (builds the image once, tests health/commit, non-root user, registration, avatar/banner/replay persistence across restart and container recreation, graceful shutdown, and offline SQLite/migration-ledger verification; never pushes).
- **Supply chain (`audit` / `msrv` / Dependabot):** runs `cargo audit`, checks MSRV (`1.90.0`) against `frontend-dist`, and keeps Cargo, npm, and GitHub Actions updated weekly via `.github/dependabot.yml`.

CI does not use production secrets, the production VPS, or the production database. The workflow results should be checked in the GitHub Actions run; a local pass does not by itself prove the hosted workflow passed.

### Local Development Checks

Run the same high-level checks locally before opening a pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked --bin osu-aio-server

cd frontend
npm ci
npm test
npx tsc --noEmit -p tsconfig.json
npm run build
```

Build the frontend before a Rust release build because `rust-embed` reads `frontend/dist` during compilation. If the Cargo cache contains an older server build, `cargo clean -p osu-aio-server` forces the embedded assets to be refreshed.

## Integration Testing

`frontend/tests/integration/api.integration.ts` covers dashboard loading, legacy HTML fallback handling, profiles in all four modes, Vanilla/RX leaderboard isolation, registration/login/logout, session errors, staff authorization, privacy keys, API 404 handling, and SPA fallback.

The production endpoint is **not** used by the automated test. The compatibility test runs against an in-process legacy fixture, and the main API test runs against `SANDBOX_API_BASE`.

```bash
SERVER_BIN=target/release/osu-aio-server scripts/ci-integration.sh
```

`scripts/ci-integration.sh` creates its own temporary directory, SQLite database, and `config.toml`, waits for `/api/health` instead of sleeping, and fails if any test is skipped or fails. It can also be run manually against a sandbox server:

```bash
cd frontend
SANDBOX_API_BASE=http://127.0.0.1:18080 npm run test:integration
```

## Release Process

Release tags must use `vX.Y.Z` or a prerelease form such as `vX.Y.Z-rc.1`. Before a tag is pushed, the workspace version in `Cargo.toml`, the locked workspace versions in `Cargo.lock`, `frontend/package.json`, and `frontend/package-lock.json` must all match:

```bash
bash scripts/check-version-consistency.sh v0.4.6
```

The `.github/workflows/release.yml` workflow:

1. Resolves the requested tag, validates its format, and supports both annotated and lightweight tags.
2. Checks out the tag itself, verifies `HEAD` is the tag's commit, and checks version consistency before building.
3. Builds on **Ubuntu 22.04** with the resolved commit SHA embedded through `OSU_GIT_COMMIT`.
4. Verifies `--version`, the embedded commit, `file`, `readelf --version-info`, the maximum required GLIBC symbol, a temporary migration, `/api/health`, SPA assets, API 404 fallback, SPA fallback, and the public community endpoints (player/beatmap search, unknown-beatmap 404, avatar `nosniff`, and unauthenticated avatar-upload 401) — all offline against the temporary loopback server.
5. Verifies the packaged archive on **Ubuntu 24.04** before publishing.
6. Rechecks that the tag still points to the verified commit, verifies checksums again, and only then publishes the GitHub Release.
7. Refuses to overwrite an existing release unless a manual dispatch explicitly sets `overwrite=true`.
8. Builds the Docker image on **Ubuntu 24.04** through `scripts/docker-runtime-gate.sh` and, only if the gate passes, logs in to GHCR and publishes that exact verified image ID via `scripts/docker-publish-tested.sh` (skipping `:latest` for prereleases).

### Manual Release Dispatch

Use an existing tag; the workflow does not create tags. Manual dispatch requires a tag that includes the release verification scripts (`v0.1.2` onward; earlier tags `v0.1.0` and `v0.1.1` predate them):

```bash
gh workflow run release.yml -f tag=v0.4.6
```

To intentionally replace an existing release, add `-f overwrite=true`. Leave it unset for a normal release. The workflow re-checks the tag and commit immediately before publishing.

## Supported Linux / GLIBC Compatibility

Release binaries are built on Ubuntu 22.04 and are expected to require GLIBC 2.35 at most, which covers Ubuntu 22.04, Ubuntu 24.04 (GLIBC 2.39), and Debian 12. The release workflow fails if the maximum required `GLIBC_*` symbol exceeds 2.35 and then verifies the packaged binary again on Ubuntu 24.04.

Do not switch release builds back to `ubuntu-latest` without new compatibility evidence, because older releases built there required GLIBC 2.43 and could not run on Ubuntu 24.04.

## Artifact Checksum Verification

Each release archive contains a `SHA256SUMS` file for its files, and the `.tar.gz` has its own outer `SHA256SUMS` in the release assets:

Download both the `.tar.gz` and the release `SHA256SUMS` asset, then verify the archive before extracting it:

```bash
sha256sum -c SHA256SUMS
tar -xzf osu-rustmambo-v0.4.6-linux-x86_64.tar.gz
cd osu-rustmambo-v0.4.6-linux-x86_64
sha256sum -c SHA256SUMS
./osu-aio-server --version
```

Also compare the archive digest shown in the release notes with the downloaded file.

## Release Package Contents

The Linux release archive contains:

- `osu-aio-server`
- `config.example.toml`
- `README.md`, `SECURITY.md` and the three guides in `docs/`
- `scripts/rollback-preflight.py`, `scripts/recovery_schema.py` and `crates/core/migrations/*.sql`
- `LICENSE`
- `SHA256SUMS`
- `scripts/backup.sh`
- `scripts/restore.sh`
- `scripts/snapshot.py`
- `scripts/healthcheck.sh`
- `deploy/osu-rustmambo.service`
- `deploy/cloudflared-osu-rustmambo.service`

Keep the extracted layout intact. The preflight tool uses the bundled SQL files
and requires Python 3.11 or later. See [recovery instructions](operations.md#moderation-preflight).
Only separately reviewed binary digests pass the gate. Publishing a new build
does not grant it rollback approval.

Production-only files such as `config.toml`, `.env`, tokens, databases, `data/`, `backups/`, `rollback/`, logs, `node_modules/`, and `.git/` are deliberately excluded.

The bundled systemd templates assume the extracted package is installed at `/opt/osu-rustmambo` with the binary at `/opt/osu-rustmambo/osu-aio-server`. Adjust `WorkingDirectory`, `ExecStart`, and `User` if you install it elsewhere; the release package does not include a real `config.toml`. Store the tunnel token at `/home/YOUR_USER/.config/cloudflared/tunnel.token` with mode `600` (or change the path in the unit and in `start.sh`). The units use `--token-file`; never use `--token`, because process arguments are visible to other local users and may be captured by logs.


## Next Milestones

- (none currently)
