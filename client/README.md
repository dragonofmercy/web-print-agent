# PrintAgent client

Standalone TypeScript client for the [PrintAgent](https://github.com/dragonofmercy/web-print-agent) Windows tray agent.

## Build

```sh
npm install
npm run build
```

This produces `dist/printagent-client.js` (ESM bundle) and `dist/printagent-client.d.ts`. Both are committed to the repo so consumers can copy them directly without running the build.

## Usage (Vue 3 example)

```ts
import { PrintAgent } from '@/lib/printagent-client'

const pa = new PrintAgent()
await pa.connect() // user sees the pairing prompt the first time

const printers = await pa.getLocalPrinters()
const { jobId } = await pa.print({
    printerName: 'HP LaserJet',
    pdfBase64: base64String,
    options: { copies: 1, paperSize: 'A4' }
})

pa.on('job.statusChanged', (e) => {
    if (e.jobId === jobId) console.log(e.status)
})
```

## Print options

All of them are optional.

| Option        | Values |
|---------------|--------|
| `copies`      | A whole number, 1 by default. |
| `paperSize`   | A name of `PrinterInfo.paperSizes`. |
| `color`       | `true` by default, `false` prints in monochrome. |
| `orientation` | `portrait`, `landscape`. |
| `duplex`      | `none`, `long`, `short`. |
| `bin`         | A name of `PrinterInfo.bins`, or the number of the tray. |
| `pages`       | Pages and ranges, for example `1-3,5`. |
| `scale`       | `fit`, `shrink`, `noscale` (real size, for labels). |

A `paperSize` or `bin` of more than 64 characters, with a comma, a semicolon or a control character, or that starts with `-`, is refused.

`duplex`, `bin`, `pages`, `scale` and `PrinterInfo.bins` need agent 0.2.0 or later. An older agent ignores the four options, so check `agentVersion`, which `connect()` returns, when they matter. An invalid value is refused with code -32602.

## Behavior

- The client tries `wss://127.0.0.1:8443..8447` until one accepts.
- It calls `agent.hello` first; the agent may show an authorization prompt to the user. If the user allows the site, `connect()` resolves; if not, it rejects with an `RpcError` of code -32000 (`OriginNotAuthorized`).
- A request that gets no answer within `handshakeTimeoutMs` (75 seconds by default) rejects. Keep it above the 60 seconds during which the prompt stays open.
- When the connection closes, the waiting requests reject at once and the client connects again after 1 second. While it cannot reach the agent, it tries again, with a delay that doubles up to 30 seconds. It does not try again after a refusal.
- If the first `connect()` finds no agent, it rejects and nothing is retried: call it again.
