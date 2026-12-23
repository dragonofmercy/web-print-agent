# Contributing

How to build Web Print Agent from source, test it and prepare a release. The [wiki](https://github.com/dragonofmercy/web-print-agent/wiki) describes the JavaScript client, the protocol and the configuration.

## Repository layout

| Path                | Contents |
|---------------------|----------|
| `src/`              | The agent: a library (`printagent_core`) and a thin binary. The panel, the tray icon and the dialogs are in `src/ui/`. |
| `assets/`           | Icons, SumatraPDF and its notice, test page. |
| `installer/`        | NSIS setup script, and [SMOKE.md](installer/SMOKE.md), the manual test checklist. |
| `client/`           | TypeScript client (no npm publish, copy the files) and its demo page. |
| `Build-Release.ps1` | Builds the setup and the update feed. |

## Build

### Prerequisites

- Windows 10/11 x64
- [Rust](https://rustup.rs), stable, MSVC toolchain, with the C++ build tools of Visual Studio
- [Node.js 20+](https://nodejs.org), only to rebuild the TypeScript client

SumatraPDF 3.6.1 (portable, 64-bit) is in the repository, at `assets/SumatraPDF.exe`. See [assets/README.md](assets/README.md) to update it.

### Build and test the agent

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The first command writes `target/release/PrintAgent.exe`. It needs no DLL beside it: the C runtime is linked statically. To print, it needs `SumatraPDF.exe` in the same folder; the setup installs both. Only an installed copy updates itself.

### Build the TypeScript client

```sh
cd client
npm install
npm run build
```

This writes `client/dist/printagent-client.js` and `printagent-client.d.ts`. Both are committed, so you can copy them without building.

### Build the setup

```powershell
.\Build-Release.ps1
```

The script needs PowerShell 7.3 or later and:

- [NSIS 3](https://nsis.sourceforge.io): `winget install NSIS.NSIS`
- [minisign 2.x](https://jedisct1.github.io/minisign/): `winget install jedisct1.minisign`
- the private key that signs the updates, at `..\keys\updater.key`, outside the repository

It reads the version from `Cargo.toml` and writes three files to `Releases\`:

- `PrintAgent-<version>-setup.exe`, the setup
- `PrintAgent-<version>-setup.exe.sig`, its minisign signature
- `latest.json`, the update feed

It does not tag, push or publish anything. To publish updates of your own fork, create a key with `minisign -G -E -W` (Ed25519, no password), then change `PUBLIC_KEY` and `FEED_URL` in `src/feed.rs` and the download address in `Build-Release.ps1`.

## Demo page

`client/dist/index.html` connects to a running agent, lists the printers, prints a PDF with the options above and shows the events.

```sh
cd client/dist
npx http-server -p 8080
# then open http://localhost:8080/
```

The agent refuses `http://` sites by default. Serve the page over HTTPS, or set `AllowInsecureOrigins` to `true` in `appsettings.json` on a development machine.

## Check a downloaded setup

Each setup is signed with minisign. Use the public key `PUBLIC_KEY` of `src/feed.rs`:

```sh
minisign -V -x PrintAgent-<version>-setup.exe.sig -m PrintAgent-<version>-setup.exe -P <public key>
```

The agent makes the same check before it installs an update. The signed comment must also hold the file name, so an older signed setup cannot be passed off as a new version.

## Test an update without GitHub

Set the environment variable `PRINTAGENT_UPDATE_FEED` to a folder that holds `latest.json` and the setup. The signature is checked as usual. [SMOKE.md](installer/SMOKE.md) has the steps.
