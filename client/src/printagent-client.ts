export interface PrinterInfo {
  name: string;
  isDefault: boolean;
  status: string;
  paperSizes: string[];
  /** Paper trays. Absent before agent 1.0.0. */
  bins?: string[];
}

export interface PrintOptions {
  copies?: number;
  paperSize?: string;
  color?: boolean;
  orientation?: 'portrait' | 'landscape';
  /** `none` is single-sided, `long` and `short` name the edge the pages turn on. Agent 1.0.0 or later, like the options below. */
  duplex?: 'none' | 'long' | 'short';
  /** A tray of `PrinterInfo.bins`, or its number. Like `paperSize`, a name with a comma, a semicolon or more than 64 characters is refused. */
  bin?: string;
  /** For example `1-3,5`. */
  pages?: string;
  /** `noscale` prints at the real size. */
  scale?: 'fit' | 'shrink' | 'noscale';
}

export interface PrintRequest {
  printerName: string;
  pdfBase64: string;
  options?: PrintOptions;
}

export type JobStatus = 'Submitted' | 'Printing' | 'Completed' | 'Failed';

export interface JobEvent {
  jobId: string;
  status: JobStatus;
  error?: string;
}

export interface AgentHelloResult {
  agentVersion: string;
  capabilities: string[];
  jobEventsSupported: boolean;
}

export interface PrintAgentOptions {
  portRange?: number[];
  /** Longest wait for the answer to any request. 75 seconds by default, longer than the 60 seconds of the authorization prompt. */
  handshakeTimeoutMs?: number;
  reconnectInitialDelayMs?: number;
  reconnectMaxDelayMs?: number;
  clientVersion?: string;
}

type EventName = 'job.statusChanged' | 'printers.changed' | 'open' | 'close';
type EventListener = (data: any) => void;

export class PrintAgent {
  private opts: Required<PrintAgentOptions>;
  private ws: WebSocket | null = null;
  private nextId = 1;
  private pending = new Map<number, { resolve: (v: any) => void; reject: (e: any) => void }>();
  private listeners = new Map<EventName, EventListener[]>();
  private reconnectDelay: number;
  private reconnectTimer?: ReturnType<typeof setTimeout>;

  constructor(options: PrintAgentOptions = {}) {
    this.opts = {
      portRange: options.portRange ?? [8443, 8444, 8445, 8446, 8447],
      handshakeTimeoutMs: options.handshakeTimeoutMs ?? 75_000,
      reconnectInitialDelayMs: options.reconnectInitialDelayMs ?? 1_000,
      reconnectMaxDelayMs: options.reconnectMaxDelayMs ?? 30_000,
      clientVersion: options.clientVersion ?? '1.0.0',
    };
    this.reconnectDelay = this.opts.reconnectInitialDelayMs;
  }

  async connect(): Promise<AgentHelloResult> {
    const retrying = this.reconnectTimer !== undefined;
    this.cancelReconnect();
    let ws: WebSocket;
    try {
      ws = await this.openSocket();
    } catch (err) {
      // The page may call connect() while the agent restarts: go on trying after it.
      if (retrying) this.scheduleReconnect();
      throw err;
    }
    return this.start(ws);
  }

  private async start(ws: WebSocket): Promise<AgentHelloResult> {
    if (this.ws) {
      // connect() called while connected: the old socket would keep its place in the agent and send every event twice.
      this.ws.onmessage = null;
      this.ws.close();
      this.rejectPending();
    }
    this.ws = ws;
    ws.onmessage = (ev) => this.handleMessage(ev.data);
    ws.onclose = () => {
      // Replaced by a newer connection.
      if (this.ws !== ws) return;
      this.ws = null;
      this.rejectPending();
      this.emit('close', null);
      this.scheduleReconnect();
    };
    ws.onerror = () => { /* close handler will follow */ };
    const result = await this.request<AgentHelloResult>('agent.hello', { clientVersion: this.opts.clientVersion });
    this.reconnectDelay = this.opts.reconnectInitialDelayMs;
    this.emit('open', result);
    return result;
  }

  private rejectPending(): void {
    for (const request of this.pending.values()) request.reject(new Error('Connection to PrintAgent closed'));
    this.pending.clear();
  }

  async getLocalPrinters(): Promise<PrinterInfo[]> {
    return this.request<PrinterInfo[]>('getLocalPrinters', {});
  }

  async print(req: PrintRequest): Promise<{ jobId: string }> {
    return this.request<{ jobId: string }>('print', req);
  }

  async getJobStatus(jobId: string): Promise<{ status: JobStatus; error?: string }> {
    return this.request<{ status: JobStatus; error?: string }>('getJobStatus', { jobId });
  }

  on(event: EventName, listener: EventListener): void {
    if (!this.listeners.has(event)) this.listeners.set(event, []);
    this.listeners.get(event)!.push(listener);
  }

  private emit(event: EventName, data: any): void {
    for (const l of this.listeners.get(event) ?? []) l(data);
  }

  private async openSocket(): Promise<WebSocket> {
    let lastError: unknown = null;
    for (const port of this.opts.portRange) {
      try {
        return await this.tryOpen(`wss://127.0.0.1:${port}/ws`);
      } catch (err) { lastError = err; }
    }
    throw new Error(`Unable to reach PrintAgent on any port: ${String(lastError)}`);
  }

  private tryOpen(url: string): Promise<WebSocket> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url);
      const timer = setTimeout(() => { ws.close(); reject(new Error('timeout')); }, 3_000);
      ws.onopen = () => { clearTimeout(timer); resolve(ws); };
      ws.onerror = (e) => { clearTimeout(timer); reject(e); };
    });
  }

  private request<T>(method: string, params: object): Promise<T> {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) {
      return Promise.reject(new Error('Not connected'));
    }
    const id = this.nextId++;
    const message = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this.pending.delete(id)) reject(new Error(`Request '${method}' timed out`));
      }, this.opts.handshakeTimeoutMs);
      this.pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
      });
      this.ws!.send(message);
    });
  }

  private handleMessage(raw: any): void {
    let msg: any;
    try { msg = JSON.parse(raw); } catch { return; }

    if (msg.id !== undefined && (msg.result !== undefined || msg.error !== undefined)) {
      const handler = this.pending.get(msg.id);
      if (!handler) return;
      this.pending.delete(msg.id);
      if (msg.error) handler.reject(new RpcError(msg.error.code, msg.error.message));
      else handler.resolve(msg.result);
      return;
    }

    if (msg.method === 'job.statusChanged' || msg.method === 'printers.changed') {
      this.emit(msg.method, msg.params ?? null);
    }
  }

  private scheduleReconnect(): void {
    const delay = this.reconnectDelay;
    this.reconnectDelay = Math.min(this.reconnectDelay * 2, this.opts.reconnectMaxDelayMs);
    this.cancelReconnect();
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = undefined;
      this.reconnect();
    }, delay);
  }

  private cancelReconnect(): void {
    clearTimeout(this.reconnectTimer);
    this.reconnectTimer = undefined;
  }

  private async reconnect(): Promise<void> {
    // The page can call connect() between two attempts, or during one.
    if (this.ws) return;
    let ws: WebSocket;
    try {
      ws = await this.openSocket();
    } catch {
      this.scheduleReconnect();
      return;
    }
    if (this.ws) {
      ws.close();
      return;
    }
    // Not retried: a lost socket is handled on close, and a refused site must not ask again.
    this.start(ws).catch(() => {});
  }
}

export class RpcError extends Error {
  constructor(public code: number, message: string) { super(message); this.name = 'RpcError'; }
}
