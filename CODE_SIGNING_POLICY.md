# Code signing policy

> **Status:** Sendwright releases are not signed yet. This policy describes how they will be signed if the project is accepted by
> SignPath Foundation. Until then, Windows shows their publisher as unknown.

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

## What is signed

Only `sendwright.exe`, as published on the [releases page](https://github.com/lasyan3/sendwright/releases). It is built from the source code of
this repository by [GitHub Actions](.github/workflows/release.yml), from a version tag (`v*`). Binaries built anywhere else are not signed, nor are the Linux packages.

The open source libraries built into the executable are listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).

## Team roles

- Committers and reviewers: [lasyan3](https://github.com/lasyan3)
- Approvers: [lasyan3](https://github.com/lasyan3)

Changes proposed by anyone else are reviewed by a committer before being merged. Each release is approved for signing by hand.

## Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person
installing or operating it.

- Sendwright only contacts the servers of the requests you send. The scripts of a collection run when you send one of its requests and can
  send others (`sendRequest`): only open collections you trust.
- To check HTTPS certificates, Windows may contact the servers of their certificate authorities.
- Preferences, collections created in the application and the history stay on your computer, in `%APPDATA%\sendwright`. The history is not
  encrypted and can contain tokens or received data.

## Uninstalling

Sendwright has no installer. Delete the executable, then `%APPDATA%\sendwright` to remove its data as well, **including the collections created
in the application**.

## Reporting a problem

Open an [issue](https://github.com/lasyan3/sendwright/issues). If a signed file seems to break the rules of SignPath Foundation, you can also write to
support@signpath.io.
