# Code signing policy

Releases of Web Print Agent are **not Authenticode-signed today**. Windows shows an unknown publisher for the setup and for `PrintAgent.exe`, SmartScreen can warn about them, and an antivirus can flag them by mistake.

Signing is planned with the free service of [SignPath.io](https://about.signpath.io/) and a certificate of the [SignPath Foundation](https://signpath.org/). This page describes what is in place now and what is planned.

## What is signed now

- **The updates**, with [minisign](https://jedisct1.github.io/minisign/). Every setup on the [releases page](https://github.com/dragonofmercy/web-print-agent/releases) since 0.2.0 comes with a `.sig` file. The agent checks this signature before it installs an update, with the public key `PUBLIC_KEY` of `src/feed.rs`. Windows does not know this signature, so it does not change the warnings above. The private key is not in the repository.
- **`SumatraPDF.exe`**, which the setup installs, keeps the Authenticode signature of its author.

To check a downloaded setup by hand, use the public key of `src/feed.rs`:

```sh
minisign -V -x PrintAgent-<version>-setup.exe.sig -m PrintAgent-<version>-setup.exe -P <public key>
```

The trusted comment must be `file:PrintAgent-<version>-setup.exe`.

## What is planned

These files will be Authenticode-signed in each release:

- `PrintAgent-<version>-setup.exe`, the setup
- `PrintAgent.exe`, the agent it installs
- `Uninstall.exe`, the uninstaller it creates

Today the maintainer builds the releases on their own machine with `Build-Release.ps1`. For signed releases, a build system (GitHub Actions) will build the files from the source of this repository and submit them to SignPath.io, where each signing request needs the manual approval of a team member.

## Project roles

| Role | Members | Responsibility |
|------|---------|----------------|
| Authors | [DragonOfMercy](https://github.com/dragonofmercy) | Write and commit source code |
| Reviewers | [DragonOfMercy](https://github.com/dragonofmercy) | Review code changes before release |
| Approvers | [DragonOfMercy](https://github.com/dragonofmercy) | Approve each signing request, once signing is in place |

Web Print Agent has a single maintainer, who holds all the roles.

## Privacy policy

Web Print Agent sends no telemetry, no statistics and no personal data. It connects to one remote service, GitHub, to look for updates:

- An installed copy reads `latest.json` from the releases of this repository 30 seconds after it starts, then every 6 hours, and downloads the setup of a newer version. GitHub sees the IP address of the computer, as for any download.
- Turning off **Automatic updates** in the settings of the panel stops these requests. The agent then contacts GitHub only when the user clicks **Check for updates**.

The agent listens on `127.0.0.1` only, so other computers cannot reach it. It talks to the web pages that the user has authorized in a prompt. An authorized page can read the list of the installed printers and print.

The documents to print stay on the computer: each one is written to the temporary folder of the user, printed, then deleted. The panel lists the last prints (time, site, printer, result) without the document, and this list is lost when the agent quits.
