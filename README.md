# Web Print Agent

[![License](https://badgen.net/github/license/dragonofmercy/web-print-agent)](https://github.com/dragonofmercy/web-print-agent/blob/main/LICENSE)
[![Latest release](https://badgen.net/github/release/dragonofmercy/web-print-agent/stable?icon=github)](https://github.com/dragonofmercy/web-print-agent/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2024%20edition-b7410e?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078d4?logo=windows&logoColor=white)](https://www.microsoft.com/windows)
[![Stars](https://badgen.net/github/stars/dragonofmercy/web-print-agent?icon=github)](https://github.com/dragonofmercy/web-print-agent/stargazers)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Donate-ff5e5b?logo=ko-fi&logoColor=white)](https://ko-fi.com/dragonofmercy)

Web Print Agent lets the websites you choose print PDFs directly on your printers, without the print dialog of the browser. It runs on Windows, next to the clock.

It only works with websites that support it. If you develop one, see [For developers](#for-developers).

## Install

You need Windows 10 or 11 (64-bit). Administrator rights are not required.

1. Download `PrintAgent-<version>-setup.exe` from the [releases page](https://github.com/dragonofmercy/web-print-agent/releases/latest) and run it.
2. Launch the agent. Windows asks whether to trust a certificate: answer **Yes**, or your browser cannot connect to the agent.
3. The agent's icon appears next to the clock, sometimes among the hidden icons.

Windows or your antivirus can show a warning, because the setup does not have a paid signing certificate. Download it only from the releases page above.

## Use

The first time a website wants to print, the agent asks for your permission. Click **Allow** only if you know the site. It can then see the list of your printers and print without asking again.

Click the icon next to the clock to open the panel. There you can see the latest prints, print a test page and remove a website you no longer want. The settings let you start the agent with Windows, which is off by default. Closing the panel does not stop the agent: to stop it, right-click the icon and choose **Quit**.

The agent is in English or French, like your Windows.

## Updates

The agent looks for new versions by itself and tells you when one is ready. Click the notification to install it, or it will be installed the next time the agent starts. You can turn this off in the settings.

## Uninstall

In Windows, open **Settings > Apps > Installed apps**, find **Web Print Agent** and click **Uninstall**. Your settings and the certificate are removed too. Windows asks you to confirm the removal of the certificate.

## Help

The wiki has a [user manual](https://github.com/dragonofmercy/web-print-agent/wiki/Using-the-Agent) and a [troubleshooting](https://github.com/dragonofmercy/web-print-agent/wiki/Troubleshooting) page. If the problem remains, [open an issue](https://github.com/dragonofmercy/web-print-agent/issues).

## Privacy

Your documents stay on your computer. Each one is written to a temporary file, printed, then deleted. The list of the latest prints does not contain the documents, and it is lost when the agent quits.

The agent sends no statistics and no personal data. It only contacts GitHub, to look for updates and download them, and GitHub sees your IP address as for any download. If you turn off automatic updates, this happens only when you click **Check for updates**.

Other computers cannot connect to the agent.

## For developers

- [JavaScript client](https://github.com/dragonofmercy/web-print-agent/wiki/JavaScript-Client), to print from your web application
- [JSON-RPC protocol](https://github.com/dragonofmercy/web-print-agent/wiki/JSON-RPC-Protocol), to write a client in another language
- [Configuration](https://github.com/dragonofmercy/web-print-agent/wiki/Configuration), to change the ports, the limits or the language

### Build from source

With [Rust](https://rustup.rs) (MSVC toolchain) and the C++ build tools of Visual Studio, run this in a copy of the repository:

```sh
cargo build --release
```

This writes `target/release/PrintAgent.exe`. To print, it needs `assets/SumatraPDF.exe` copied into the same folder. [CONTRIBUTING.md](CONTRIBUTING.md) has the tests, the TypeScript client and the setup.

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
