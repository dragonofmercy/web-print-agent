# Security policy

## Supported versions

Only the [latest release](https://github.com/dragonofmercy/web-print-agent/releases/latest) gets security fixes. Please check that the problem still exists in that version before you report it.

## Reporting a vulnerability

Do not open a public issue. Use the [private report form](https://github.com/dragonofmercy/web-print-agent/security/advisories/new) instead: only you and the maintainer can read the report. You need a GitHub account.

Please include:

- the version of Web Print Agent and of Windows
- what an attacker can do, and from where (a web page, another program on the computer, the network)
- the steps or the code needed to reproduce it

Remove private documents and personal data from logs and sample files first.

The fix and its publication are discussed in the private report. Please wait for the fixed version before you publish the details. You are credited in the advisory unless you prefer not to be.

## Scope

These are examples of problems to report privately:

- a site that lists printers or prints without having been authorized
- an authorization prompt that shows a different site from the one that asked
- a web page that runs a program, or reads or writes files, through the agent
- access to the agent from another computer
- an update installed without a valid signature
- a leak of the private key of the local certificate

A vulnerability in SumatraPDF itself should be reported to the [SumatraPDF project](https://github.com/sumatrapdfreader/sumatrapdf). Report it here too if a web page can trigger it through the agent.

The SmartScreen warning is expected, because the setup has no Authenticode signature. It is not a vulnerability.
