# Raspberry Pi aarch64 Release Package

## Install on a Raspberry Pi

For a first installation on 64-bit Raspberry Pi OS, follow the [Raspberry Pi installation guide](https://rustclaw.matrixai.one/raspberry-pi-install/). On the Pi, run [install-latest-release.sh](../install-latest-release.sh) with `--check-only` and confirm the release tag starts with `pi-aarch64-`. The guide walks you through installing the signed package and checking that the service is running. For manual signature verification, see the [release installation instructions](release_installation.md).

For the [December 1, 2026 Pi release](https://github.com/MatrixCoreX/RustClaw/releases/tag/pi-aarch64-2dcbe83a82e8), the compressed full installation package was 843,932,674 bytes (about 805 MiB). The update package for an existing installation was 212,187,512 bytes (about 202 MiB). Allow extra disk space for extraction. To measure memory use during a task, see the [runtime memory guide](architecture/runtime_memory_profile.md).

## Build And Publish

Maintainers build and publish the prebuilt package with GitHub Actions.

Preferred release command:

```bash
./release-latest.sh --platform pi
```

It creates and pushes the next `pi-aarch64-YYYYMMDD[-N]` tag. The tag triggers
`Build Pi aarch64 Release` and publishes a normal GitHub Release. The workflow
can also be started manually; set `prerelease=true` only for a package that
must not become the normal update source.

For a signed acceptance candidate without creating or updating a GitHub Release:

```bash
gh workflow run pi-aarch64-release.yml -f publish_release=false
```

Record the returned run's source SHA and download its `agent-runtime-pi-aarch64`
Actions artifact after the complete run succeeds. All cross-build, dependency,
receipt, signing, SBOM and provenance checks still run. Candidate mode does not
deploy, create tags, publish or clean up Releases. `prerelease=true` alone still
publishes a Release. Manual runs default to publishing; explicit tag pushes
also publish as usual.

The workflow builds:

- Rust workspace binaries for `aarch64-unknown-linux-gnu`
- `UI/dist`
- a runtime archive whose name uses the selected product identity's
  `release_artifact_id`, platform and tag
- matching `.sha256`, `.spdx.json`, `.manifest.json` and `.manifest.json.sig` files

The archive is uploaded as a workflow artifact and, when publishing is enabled,
as a GitHub Release asset.

Old Releases are retained unless a maintainer explicitly runs the separate
cleanup workflow. Verify a replacement before removing any platform's older
Release; artifact-only candidate builds never invoke that cleanup.

## Pi Update Notes

On the Pi, keep runtime state from the existing install:

- `configs/`
- `data/`
- `logs/`
- `.pids/`

`data/` includes the main runtime database and every private skill database
under `data/skills/`; preserve the whole directory rather than selecting only
`agent-runtime.db`.

Use the package as a source of updated binaries, scripts, prompts, migrations,
and `UI/dist`. Do not overwrite live secrets or channel settings with packaged
defaults.

After replacing files, restart the needed services. For a backend-only update,
restart `clawd`; for a full runtime update, restart the selected channel
adapters too.

The admin Release update path verifies the checksum, preserves runtime
directories, atomically replaces each prebuilt binary so the running `clawd`
executable can be upgraded, and then restarts `clawd`. A systemd-managed Linux
installation schedules that restart in a separate transient unit so stopping
the old service cannot kill its own restart process. If an existing Agent Runtime
nginx site is configured, packaged `UI/dist` is copied without a local UI
build. A local Pi install without nginx is not configured for nginx.
