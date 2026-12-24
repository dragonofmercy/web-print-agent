**Uninstall 0.1.x before installing 1.0.0.** Its uninstaller deletes `%APPDATA%\PrintAgent`, which 1.0.0 also uses, and both versions have the same entry (`Uninstall\PrintAgent`) in the installed apps of Windows. In the other order, uninstalling 0.1.x would delete the authorized sites and the certificate of 1.0.0.

# Manual test checklist

To follow by hand before a release. The commands are for PowerShell 7, from the root of the repository. The build scripts are one folder above, outside the repository. Do not use `..\release.ps1` here: it publishes. Use the same window for the whole list, or run this block again in a new one:

```powershell
$app   = "$env:LOCALAPPDATA\Programs\PrintAgent"
$cache = "$env:LOCALAPPDATA\PrintAgent\updates"
$data  = "$env:APPDATA\PrintAgent"
$smoke = 'C:\Temp\PrintAgent\smoke'
$feed  = "$smoke\feed"
```

For a later release, replace 1.0.0 and 1.0.1 by the version to test and the next one. The names of buttons and messages below are the English ones.

## Preparation

- [ ] 0.1.x is uninstalled, and `%APPDATA%\PrintAgent` and `%LOCALAPPDATA%\PrintAgent` are gone.
- [ ] `..\build.ps1`, then `..\installer.ps1`, end without an error. `target\release\setup\` holds the setup, its `.sig` and `latest.json`.
- [ ] Keep the 1.0.0 setup for the update tests:

  ```powershell
  New-Item -ItemType Directory -Force $feed | Out-Null
  Copy-Item target\release\setup\PrintAgent-1.0.0-setup.exe $smoke
  ```

- [ ] `client\dist\index.html` (the demo page) is served over HTTPS, for example by a local vhost.

## Installation

- [ ] Run the setup. No administrator prompt. SmartScreen can warn about an unknown publisher: the setup is not signed.
- [ ] Leave **Launch Web Print Agent** ticked on the last page. The tray icon appears, no panel opens.
- [ ] Windows asks whether to trust a certificate for `localhost`. Answer Yes.
- [ ] `$app` holds `PrintAgent.exe`, `SumatraPDF.exe`, `SUMATRAPDF-NOTICE.txt`, `THIRD-PARTY-NOTICES.md` and `Uninstall.exe`, and no `.new` file.
- [ ] Web Print Agent 1.0.0 is in the installed apps of Windows and in the Start menu.
- [ ] `$data` holds `config.json`, `cert.der`, `key.dpapi` and `logs\`.
- [ ] `https://127.0.0.1:8443/` in a browser shows `PrintAgent` without a certificate warning.

## Panel and tray

- [ ] A click on the tray icon opens the panel. Closing it leaves the icon.
- [ ] With the panel closed, then minimized, a launch from the Start menu brings the panel to the front. Task Manager shows one `PrintAgent.exe`.
- [ ] The four pages show the right content: address and version, printers, authorized sites, settings. **About** in the settings, or a click on the name at the top left, shows the version, and the copyright line of `LICENSE` under it. Its two links open the GitHub repository and the releases in the browser.
- [ ] Set Windows to its dark theme with the panel open: the panel and its title bar stay light. Close it and open it again: still light.
- [ ] The tray menu has Open, Check for updates, Open logs and Quit, and each one works.
- [ ] Two monitors with different scales (for example 100% and 150%): move the panel from one to the other. Text and icons stay sharp and the layout stays right. Close it and open it again on each monitor.
- [ ] Remote Desktop: connect to this computer and open the panel. If it cannot be displayed, a Windows message says so and the agent still prints. Disconnect, then open the panel on the computer itself.

## Authorization

- [ ] Open the demo page and click Connect. The prompt shows the right site, and Refuse is the default button.
- [ ] Click Refuse. The page gets error -32000. Another connection within 5 minutes is refused without a prompt.
- [ ] Quit and launch the agent again (this clears the refusal). The page connects again by itself within a minute, and the prompt comes back: click Allow. The page connects and lists the printers. The site is on the Authorized sites page.
- [ ] Reload the page and connect: no prompt.
- [ ] Remove the site in the panel while the page is connected. The next request of the page fails with -32000.
- [ ] Reload the page, connect and leave the prompt open. It closes after 60 seconds and counts as a refusal: the page gets error -32000. Restart the agent and allow the site for the next tests.
- [ ] Quit the agent, wait one minute and launch it. The page connects again by itself within a minute, without a prompt.
- [ ] Open the demo page from four sites that are not authorized (another name or another port is another site) and click Connect in each one, without answering. Three prompts open, and the fourth page gets error -32000 at once. Answer one prompt, then connect again from the fourth page: its prompt opens.

## Printing

- [ ] **Test page** on the Printers page prints, and appears in the latest prints.
- [ ] Print a real PDF of several pages from the demo page. The page gets Submitted, Printing and Completed, in that order. The panel shows the time, site, printer and result.
- [ ] `duplex`: `long`, `short`, then `none` on a printer that can print both sides.
- [ ] `bin`: print from each of two trays, by their names in the list of the demo page.
- [ ] `bin` with a no-break space: French drivers often name their trays this way (`Bac 1`). Do not copy the name from the page, the browser can turn the no-break space into a plain one. Type the line below in the console of the browser, with the name of a tray that is not the default one and holds a different paper. The job ends in Completed and the paper comes from that tray.

  ```js
  document.getElementById('input-bin').value = 'Bac\u00a01'
  ```

- [ ] `pages`: `1-2,4` prints pages 1, 2 and 4 only.
- [ ] Print a label at `noscale` on the label printer. Measure it: its size is the one of the PDF. Compare with `fit`.
- [ ] Print without any new option: the result is the same as with 0.1.x.
- [ ] Make a print fail: rename the print engine, then print from the demo page. The job ends in Failed, a notification shows the printer and `PDF engine not found`, and a click on it opens the panel.

  ```powershell
  Rename-Item "$app\SumatraPDF.exe" SumatraPDF.off
  ```

- [ ] Put it back, then print again: the job ends in Completed.

  ```powershell
  Rename-Item "$app\SumatraPDF.off" SumatraPDF.exe
  ```

- [ ] Add or remove a printer in Windows: the demo page logs `printers.changed` within a few seconds.
- [ ] Quit then relaunch during a print: print a PDF large enough to stay in Printing for a few seconds, choose Quit in the tray menu meanwhile, then launch the agent from the Start menu at once. The document comes out complete. The agent waits for the print for 20 seconds at most, then the new copy starts. Only one `PrintAgent.exe` is left.

## Certificate

- [ ] Force a new certificate. Quit the agent from the tray menu, then:

  ```powershell
  Remove-Item "$data\cert.der"
  & "$app\PrintAgent.exe"
  ```

- [ ] Windows asks whether to delete the old certificate. Answer **No**. It then asks whether to trust the new one. Answer Yes. The demo page connects.
- [ ] `StaleCertThumbprints` in `$data\config.json` holds one thumbprint.
- [ ] Quit and launch the agent: Windows asks to delete the old certificate again. Answer Yes. `StaleCertThumbprints` is empty, and `certmgr.msc` shows one `localhost` certificate of the agent in the trusted roots.
- [ ] Quit and launch once more: no question.

## Start with Windows

- [ ] The setting is off after the installation.
- [ ] Turn it on, sign out and sign in. The tray icon appears, no panel opens.
- [ ] Turn it off, sign out and sign in. The agent does not start.

## Updates

### Build a test update

The temporary version is 1.0.1. **Do not commit it and do not publish the files**: they are signed with the real key.

- [ ] `git status --short` lists neither `Cargo.toml` nor `Cargo.lock`. Then:

  ```powershell
  (Get-Content -Raw Cargo.toml) -replace '(?m)^version = "1\.0\.0"', 'version = "1.0.1"' | Set-Content -NoNewline Cargo.toml
  ..\build.ps1
  ..\installer.ps1
  Copy-Item target\release\setup\latest.json, target\release\setup\PrintAgent-1.0.1-setup.exe $feed
  git restore Cargo.toml Cargo.lock
  git status --short
  ```

- [ ] `$feed` holds `latest.json` and `PrintAgent-1.0.1-setup.exe`, and `Cargo.toml` is back to 1.0.0.

Run these commands before each of the tests below. They bring back 1.0.0 without a downloaded update, forget the last automatic attempt, and start the agent on the local feed:

```powershell
function Reset-Agent {
    Start-Process -Wait "$app\PrintAgent.exe" -ArgumentList '--quit'
    # Written in full: with an empty variable, this would delete the files of the drive.
    Remove-Item "$env:LOCALAPPDATA\PrintAgent\updates\*" -ErrorAction Ignore
    $config = Get-Content -Raw "$data\config.json" | ConvertFrom-Json
    $config.LastUpdateAttempt = $null
    $config.AutoUpdate = $true
    $config | ConvertTo-Json | Set-Content "$data\config.json"
    Start-Process -Wait "$smoke\PrintAgent-1.0.0-setup.exe" -ArgumentList '/S'
}
$env:PRINTAGENT_UPDATE_FEED = $feed
Reset-Agent
& "$app\PrintAgent.exe"
```

The agent must be started from this window: the variable exists only there. The version is on the Status page.

### Update by click

- [ ] Leave the panel closed. About 30 seconds after the start, a notification says that 1.0.1 is ready.
- [ ] Print a large PDF and click the notification during the print. The agent answers that the update will be applied later, and the print ends normally.
- [ ] Open the panel and click Install on the Status page. The agent closes, then its icon comes back by itself. The version is 1.0.1. The authorized sites are still there.
- [ ] Check for updates: PrintAgent is up to date.
- [ ] Reset, then update by a click on the notification itself.

### Silent update at startup

- [ ] Reset. Wait for the notification and do not click it. Quit the agent.
- [ ] `& "$app\PrintAgent.exe"`. The icon appears after a few seconds, without a window. The version is 1.0.1.

### Automatic updates off

- [ ] Reset. Turn off Automatic updates in the settings within 30 seconds. After one minute there is no notification and `$cache` is empty or missing.
- [ ] Check for updates finds 1.0.1. Do not install it. Quit and launch the agent again: it is still 1.0.0.
- [ ] Check again and click Install: the version is 1.0.1.

### Failed update

A damaged download:

- [ ] Quit the agent and add one byte to the setup of the feed. Only then reset, which launches the agent:

  ```powershell
  [IO.File]::AppendAllText("$feed\PrintAgent-1.0.1-setup.exe", 'x')
  ```

- [ ] Check for updates answers `Could not check for updates.` The logs say `invalid update signature`, and `$cache` is empty.
- [ ] Put the good file back:

  ```powershell
  Copy-Item target\release\setup\PrintAgent-1.0.1-setup.exe $feed
  ```

A setup that cannot replace the files:

- [ ] Reset. Wait for the notification and do not click it. Quit the agent, then hold one of its files open and launch it:

  ```powershell
  $lock = [IO.File]::Open("$app\SumatraPDF.exe", 'Open', 'Read', 'Read')
  & "$app\PrintAgent.exe"
  ```

- [ ] After 10 to 30 seconds the icon appears. The version is still 1.0.0, there is no `.new` file in `$app`, and `LastUpdateAttempt` in `config.json` is `1.0.1`.
- [ ] Release the file with `$lock.Dispose()`. Quit and launch the agent: it starts at once, still 1.0.0, without another attempt.
- [ ] Check for updates, then Install: the version is 1.0.1.

### After the update tests

- [ ] Go back to 1.0.0, then delete the test files. A copy left on the test version 1.0.1 would never get the real 1.0.1.

  ```powershell
  Reset-Agent
  Remove-Item Env:PRINTAGENT_UPDATE_FEED
  Remove-Item -Recurse $feed
  ..\build.ps1
  ..\installer.ps1
  ```

- [ ] `target\release\setup\` holds the 1.0.0 files only.

## Silent setup

- [ ] With the agent running, run `Start-Process target\release\setup\PrintAgent-1.0.0-setup.exe -ArgumentList '/S'`. No window opens, and the icon goes away then comes back by itself.
- [ ] Quit the agent and run the same command: the agent stays closed.

## Uninstallation

- [ ] Launch the agent, turn on Start with Windows and leave it running. Uninstall Web Print Agent from the installed apps of Windows. The agent closes. Windows asks whether to delete the certificate: answer Yes.
- [ ] These are gone: the tray icon, the Start menu shortcut, the entry in the installed apps, `$app`, `$data`, `%LOCALAPPDATA%\PrintAgent`, and the `localhost` certificate of the agent in `certmgr.msc`.
- [ ] The value `PrintAgent` is gone from the `Run` key. This command returns an error:

  ```powershell
  Get-ItemPropertyValue HKCU:\Software\Microsoft\Windows\CurrentVersion\Run PrintAgent
  ```

- [ ] Silent uninstall: install again, start the agent, then run the command below. No window opens, except the Windows question about the certificate. The result is the same as above.

  ```powershell
  & "$app\Uninstall.exe" /S
  ```

- [ ] Delete the last test file: `Remove-Item -Recurse $smoke`.
