# Contributing

How to build Web Print Agent from source, test it and prepare a release. The [wiki](https://github.com/dragonofmercy/web-print-agent/wiki) describes the JavaScript client, the protocol and the configuration.

## Repository layout

| Path                | Contents |
|---------------------|----------|
| `src/`              | The agent: a library (`printagent_core`) and a thin binary. The panel, the tray icon and the dialogs are in `src/ui/`. |
| `assets/`           | Icons, SumatraPDF and its notice, test page. |
| `installer/`        | NSIS setup script. |
| `client/`           | TypeScript client (no npm publish, copy the files) and its demo page. |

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

The setup needs [NSIS 3](https://nsis.sourceforge.io): `winget install NSIS.NSIS`. After `cargo build --release`, put the files to install in one folder, then run `makensis`:

```powershell
New-Item -ItemType Directory -Force publish | Out-Null
Copy-Item target\release\PrintAgent.exe, assets\SumatraPDF.exe, assets\SUMATRAPDF-NOTICE.txt, THIRD-PARTY-NOTICES.md publish
& "${env:ProgramFiles(x86)}\NSIS\makensis.exe" /WX /INPUTCHARSET UTF8 /DVERSION=<version> "/DSRCDIR=$PWD\publish" "/DOUTFILE=$PWD\publish\PrintAgent-<version>-setup.exe" installer\PrintAgent.nsi
```

The official releases are built and signed by the maintainer, with a script and a private key that are not in the repository. To publish updates of your own fork, create a key with `minisign -G -E -W` (Ed25519, no password), then change `PUBLIC_KEY` in `src/feed.rs` and `repository` in `Cargo.toml`. The release must hold the setup, its signature made with `-t "file:PrintAgent-<version>-setup.exe"`, and a `latest.json` like the one of the [latest release](https://github.com/dragonofmercy/web-print-agent/releases/latest).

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

Set the environment variable `PRINTAGENT_UPDATE_FEED` to a folder that holds `latest.json` and the setup. Start the installed agent from a window that has this variable. The version in the folder must be newer than the installed one, and the signature is checked as usual.
