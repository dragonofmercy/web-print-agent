# Web Print Agent

[![License](https://badgen.net/github/license/dragonofmercy/web-print-agent)](https://github.com/dragonofmercy/web-print-agent/blob/main/LICENSE)
[![Latest release](https://badgen.net/github/release/dragonofmercy/web-print-agent/stable?icon=github)](https://github.com/dragonofmercy/web-print-agent/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2024%20edition-b7410e?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078d4?logo=windows&logoColor=white)](https://www.microsoft.com/windows)
[![Stars](https://badgen.net/github/stars/dragonofmercy/web-print-agent?icon=github)](https://github.com/dragonofmercy/web-print-agent/stargazers)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Donate-ff5e5b?logo=ko-fi&logoColor=white)](https://ko-fi.com/dragonofmercy)

Windows tray agent, written in Rust, that exposes a `wss://` JSON-RPC API on `localhost` so that authorized web pages can list the local printers and print PDFs without the browser dialog.

Inspired by tools such as QZ Tray and Dymo Web Service, but limited to PDF printing.

## How it works

```
+------------------------------------+         +-----------------------------------+
|  Web page (https://app.example.com)|         |  Windows desktop                  |
|                                    |         |                                   |
|  await pa.getLocalPrinters()       | <-----> |  PrintAgent.exe (system tray)     |
|  await pa.print({ pdfBase64, ... })|  wss:// |    TLS WebSocket server           |
|                                    |  127.   |    Authorization prompt           |
|  printagent-client.js              |  0.0.1: |    SumatraPDF (silent printing)   |
+------------------------------------+  8443+  +-----------------------------------+
```

1. The user installs the agent. At its first start it creates a certificate for `localhost` and asks Windows to trust it, so that browsers accept `wss://127.0.0.1`.
2. A web page imports the TypeScript client and calls `connect()`. The first time a site connects, the agent asks the user to allow or refuse it.
3. An allowed site can list the printers, print PDFs and receive events (`job.statusChanged`, `printers.changed`).

## Features

The agent starts without a window. A click on its tray icon, or a second launch, opens the panel; closing the panel leaves the agent running. The panel has four pages:

- **Status**: listening address, version, updates, and the last 50 prints since the agent started, with their time, site, printer and result. This list stays in memory.
- **Printers**: the installed printers, their state, and a test page.
- **Authorized sites**: the sites that can print, which can be removed one by one or all at once. A removal takes effect at once.
- **Settings**: start with Windows (off by default), automatic updates (on by default), logs.

A Windows notification appears when a print fails. The interface is in English or French and follows the language and the light or dark theme of Windows.

Web pages can choose the number of copies, paper size, orientation and colour, and since 0.2.0:

| Option   | Values                         | Effect |
|----------|--------------------------------|--------|
| `duplex` | `none`, `long`, `short`        | Single-sided, or double-sided with the pages turning on the long or short edge. |
| `bin`    | A tray name or number          | Paper source. `getLocalPrinters()` lists the names of each printer in `bins`. |
| `pages`  | For example `1-3,5`            | Prints these pages only. |
| `scale`  | `fit`, `shrink`, `noscale`     | Fits the page to the paper, only shrinks a page that is too large, or prints at the real size. |

A paper size or tray name can have 64 characters at most. It is refused if it holds a comma or a control character, or starts with `-`.

The [wiki](https://github.com/dragonofmercy/web-print-agent/wiki) has the user manual and the description of the protocol.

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

## Installation

Run the setup from the [releases page](https://github.com/dragonofmercy/web-print-agent/releases/latest). It installs for the current user, without administrator rights, in `%LOCALAPPDATA%\Programs\PrintAgent`. `/S` installs silently, and starts the agent again if it was running.

**Uninstall 0.1.x before installing 0.2.0.** Versions 0.1.x were a .NET application with another installer. They use the same data folder, and their uninstaller deletes it, so uninstalling 0.1.x afterwards would remove the authorized sites of the new version.

Uninstalling removes the program, its data, its certificate and the start with Windows. Windows asks for a confirmation before it removes the certificate, even in silent mode.

### SmartScreen and antivirus warnings

The setup and `PrintAgent.exe` are not signed with an Authenticode certificate. SmartScreen can warn about an unknown publisher, and Microsoft Defender or another antivirus can flag the files by mistake. Download the setup only from the releases page of this repository. A false positive can be reported to Microsoft at <https://www.microsoft.com/en-us/wdsi/filesubmission>.

## Updates

An installed copy reads `latest.json` from the latest GitHub release 30 seconds after it starts, then every 6 hours. When there is a newer version, it downloads the setup, checks it and shows a notification. A click on the notification installs the update. Without a click, the update is installed silently the next time the agent starts; if that fails, the agent starts normally and does not try this version by itself again. While a document prints, a click only answers that the update will be applied later.

Each setup is signed with minisign. The agent checks the signature of the whole file with the public key built into it, and the signed comment must hold the file name, so an older signed setup cannot be passed off as a new version. A file that fails the check is deleted.

To check a downloaded setup by hand, use the public key `PUBLIC_KEY` of `src/feed.rs`:

```sh
minisign -V -x PrintAgent-<version>-setup.exe.sig -m PrintAgent-<version>-setup.exe -P <public key>
```

Turning off **Automatic updates** in the panel (`AutoUpdate` in `config.json`) stops the background checks and the silent installation. **Check for updates** still works.

To test an update without GitHub, set the environment variable `PRINTAGENT_UPDATE_FEED` to a folder that holds `latest.json` and the setup. The signature is checked as usual. [SMOKE.md](installer/SMOKE.md) has the steps.

## Configuration

The agent works without a configuration file. To change a default, create `appsettings.json` beside `PrintAgent.exe` with the keys you need, then restart the agent. This example holds every key with its default value:

```json
{
  "PrintAgent": {
    "PortRange": [8443, 8444, 8445, 8446, 8447],
    "MaxMessageBytes": 20971520,
    "MaxJobsPerConnection": 5,
    "MaxQueuedJobs": 100,
    "MaxActiveConnections": 32,
    "MaxRunSeconds": 60,
    "PairingPromptTimeoutSeconds": 60,
    "PairingRefusalCooldownMinutes": 5,
    "AllowInsecureOrigins": false,
    "LogLevel": "Information",
    "Language": "auto",
    "UpdateCheckIntervalHours": 6,
    "UpdateInitialDelaySeconds": 30
  }
}
```

The [Configuration](https://github.com/dragonofmercy/web-print-agent/wiki/Configuration) page of the wiki explains each key. An invalid file is ignored as a whole, with a warning in the logs. Updates keep the file, uninstalling deletes it.

### Data and logs

| Location | Contents |
|----------|----------|
| `%APPDATA%\PrintAgent\config.json` | Authorized sites, `AutoUpdate`, certificate thumbprints. |
| `%APPDATA%\PrintAgent\cert.der`, `key.dpapi` | The certificate, and its private key encrypted for the Windows user. |
| `%APPDATA%\PrintAgent\logs\` | One log file per day, 14 kept. |
| `%LOCALAPPDATA%\PrintAgent\` | Downloaded updates and working files. |

## Demo page

`client/dist/index.html` connects to a running agent, lists the printers, prints a PDF with the options above and shows the events.

```sh
cd client/dist
npx http-server -p 8080
# then open http://localhost:8080/
```

The agent refuses `http://` sites by default. Serve the page over HTTPS, or set `AllowInsecureOrigins` to `true` in `appsettings.json` on a development machine.

## Using the client in a web page

Copy `client/dist/printagent-client.js` and `printagent-client.d.ts` into your project (for example under `src/lib/`).

```ts
import { PrintAgent } from './lib/printagent-client'

const pa = new PrintAgent()
await pa.connect() // user sees the pairing prompt the first time

const printers = await pa.getLocalPrinters()
const { jobId } = await pa.print({
    printerName: 'HP LaserJet',
    pdfBase64,
    options: { copies: 1, paperSize: 'A4', duplex: 'long' }
})

pa.on('job.statusChanged', (event) => {
    if (event.jobId === jobId) console.log(event.status)
})
```

## Privacy

Web Print Agent sends no telemetry, no statistics and no personal data. It connects to one remote service, GitHub, to look for updates:

- An installed copy reads `latest.json` from the releases of this repository 30 seconds after it starts, then every 6 hours, and downloads the setup of a newer version. GitHub sees the IP address of the computer, as for any download.
- Turning off **Automatic updates** in the settings of the panel stops these requests. The agent then contacts GitHub only when the user clicks **Check for updates**.

The agent listens on `127.0.0.1` only, so other computers cannot reach it. It talks to the web pages that the user has authorized in a prompt. An authorized page can read the list of the installed printers and print.

The documents to print stay on the computer: each one is written to the temporary folder of the user, printed, then deleted. The panel lists the last prints (time, site, printer, result) without the document, and this list is lost when the agent quits.

## AI disclaimer

This application is developed with the help of [Claude Code](https://claude.com/claude-code), an AI coding assistant. I decide what gets built and review the changes, and every feature is tested by hand by me before it is released.

## Credits

- Maintained by [DragonOfMercy](https://github.com/dragonofmercy)

## License

This package is open-sourced software licensed under the [MIT](LICENSE) license.

### Third-party software

PrintAgent ships with a copy of [SumatraPDF](https://www.sumatrapdfreader.org/) (3.6.1), which prints the PDFs. SumatraPDF is under the GNU GPL v3.0 or later. PrintAgent runs it as a separate program, so the two form an aggregate under section 5 of the GPL and PrintAgent stays under the MIT license. See [assets/SUMATRAPDF-NOTICE.txt](assets/SUMATRAPDF-NOTICE.txt).

The panel uses [FastFrame](https://github.com/crmne/fastframe), [egui](https://github.com/emilk/egui) and [Lucide](https://lucide.dev) icons. See [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md), which the setup installs too.

## Support

If this project helps to increase your productivity, you can give me a cup of coffee :)

<a href="https://ko-fi.com/dragonofmercy" target="_blank"><img src="https://cdn.ko-fi.com/cdn/kofi2.png?v=3" alt="Donate" width="160px" /></a>
